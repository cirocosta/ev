@testable import ev
import EvKit
import Foundation
import Observation
import Testing

/// Holds each answer the session sends until the test lets it go.
@MainActor
private final class Answers {
    private(set) var sent: [String] = []
    /// What each answer said, as it went out.
    private(set) var payloads: [[Reply]] = []
    private var waiting: [CheckedContinuation<Void, Error>] = []

    func submit(_ command: Command) async throws {
        guard case let .answer(question, replies, _, _) = command else { return }
        sent.append(question)
        payloads.append(replies)
        try await withCheckedThrowingContinuation { waiting.append($0) }
    }

    func accept() {
        waiting.removeFirst().resume()
    }

    func refuse() {
        waiting.removeFirst().resume(throwing: EvError(status: 409, code: "conflict", message: "refused"))
    }

    func cancel(http: Bool = true) {
        let error: any Error = http ? URLError(.cancelled) : CancellationError()
        waiting.removeFirst().resume(throwing: error)
    }
}

private func event(_ line: String) throws -> EvClient.StreamElement {
    try .event(JSONDecoder().decode(Event.self, from: Data(line.utf8)))
}

private func asked(_ id: String, seq: UInt64) throws -> EvClient.StreamElement {
    try event(
        #"{"seq":\#(seq),"time":"2026-11-26T10:00:00Z","type":"question","question":{"id":"\#(id)","#
            + #""questions":[{"question":"Red or blue?","options":[{"title":"Red"},{"title":"Blue"}]}]}}"#
    )
}

private func answered(_ id: String, seq: UInt64) throws -> EvClient.StreamElement {
    try event(
        #"{"seq":\#(seq),"time":"2026-11-26T10:00:01Z","type":"answer","#
            + #""answer":{"question":"\#(id)","answers":[{"options":[1]}]}}"#
    )
}

@MainActor
private func idle() async {
    for _ in 0 ..< 200 {
        await Task.yield()
    }
}

@MainActor
private func waiting(_ answers: Answers, named lineage: String? = nil) throws -> SessionModel {
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let model = SessionModel(client: client, id: "s", info: nil, submit: answers.submit)
    if let lineage {
        model.receive(.connected)
        model.receive(.named(lineage))
    }
    try model.receive(event(#"{"seq":1,"time":"2026-11-26T10:00:00Z","type":"turn.start","turn_start":{"id":"t"}}"#))
    try model.receive(asked("q1", seq: 2))
    model.receive(liveFrame())
    return model
}

/// The journal starts over in the life `lineage` names and replays
/// the turn that asked `question`.
@MainActor
private func replay(_ model: SessionModel, named lineage: String?, question: EvClient.StreamElement? = nil) throws {
    model.receive(.reset)
    model.receive(.connected)
    model.receive(.named(lineage))
    try model.receive(event(#"{"seq":1,"time":"2026-11-26T10:00:00Z","type":"turn.start","turn_start":{"id":"t"}}"#))
    try model.receive(question ?? asked("q1", seq: 2))
    model.receive(liveFrame())
}

/// What a person chose and wrote for a question stays with it while it
/// waits: the sheet closed and opened again finds it, a reconnect keeps
/// it, and an answer recorded clears it (#1547).
@MainActor
@Test
func anUnfinishedAnswerStaysWithItsQuestion() throws {
    let answers = Answers()
    let model = try waiting(answers)
    let draft = try #require(model.questionDraft)
    #expect(draft.question == "q1")
    draft.chosen[0] = [1]
    draft.notes[0] = "the path is /tmp/x"

    // the stream drops and replays: the same question still waits.
    model.receive(.disconnected)
    model.receive(.connected)
    try model.receive(asked("q1", seq: 2))
    model.receive(liveFrame())
    #expect(model.questionDraft === draft)
    #expect(model.questionDraft?.notes == ["the path is /tmp/x"])

    // answered, from here or anywhere: nothing of it is kept.
    try model.receive(answered("q1", seq: 3))
    #expect(model.questionDraft == nil)

    // a new question starts blank.
    try model.receive(asked("q2", seq: 4))
    #expect(model.questionDraft?.question == "q2")
    #expect(model.questionDraft?.chosen == [[]])
    #expect(model.questionDraft?.notes == [""])
}

/// A send survives the sheet: one outstanding answer is sent once, its
/// refusal stays with the edits for a retry, and the acceptance of one
/// question's answer does not touch the next question's draft.
@MainActor
@Test
func anAnswerOnItsWayBelongsToItsQuestion() async throws {
    let answers = Answers()
    let model = try waiting(answers)
    let draft = try #require(model.questionDraft)
    draft.chosen[0] = [0]
    model.answer(draft)
    model.answer(draft) // a second tap, or the sheet reopened: no second send.
    await idle()
    #expect(answers.sent == ["q1"])
    #expect(draft.sending)

    answers.refuse()
    await idle()
    #expect(!draft.sending && draft.failure != nil)
    #expect(draft.chosen == [[0]] && !draft.taken)

    model.answer(draft)
    await idle()
    #expect(answers.sent == ["q1", "q1"])
    #expect(draft.failure == nil)
    // the answer is recorded and the next question asked before the
    // receipt arrives: the receipt is the first draft's alone.
    try model.receive(answered("q1", seq: 3))
    try model.receive(asked("q2", seq: 4))
    let next = try #require(model.questionDraft)
    next.notes[0] = "half written"
    answers.accept()
    await idle()
    #expect(draft.taken)
    #expect(!next.taken && !next.sending && next.notes == ["half written"])
}

@MainActor
@Test(arguments: [false, true])
func aCancelledAnswerKeepsTheDraftForDeliberateRetry(http: Bool) async throws {
    let answers = Answers()
    let model = try waiting(answers, named: "same-life")
    let draft = try #require(model.questionDraft)
    draft.chosen[0] = [0]
    draft.notes[0] = "first thought"
    model.answer(draft)
    await idle()
    #expect(answers.sent == ["q1"])

    answers.cancel(http: http)
    await idle()
    #expect(model.questionDraft === draft)
    #expect(!draft.taken && !draft.sending && draft.failure == nil)
    #expect(draft.chosen == [[0]] && draft.notes == ["first thought"])
    #expect(answers.sent == ["q1"])
    guard !draft.taken, !draft.sending else { return }

    draft.notes[0] = "updated thought"
    model.answer(draft)
    await idle()
    #expect(answers.sent == ["q1", "q1"])
    #expect(answers.payloads.last == [Reply(options: [0], text: "updated thought")])
    if answers.sent.count == 2 {
        answers.accept()
        await idle()
        #expect(draft.taken)
    }
}

@MainActor
@Test(arguments: [false, true])
func theJournalSettlesAnAnswerWithALostReceipt(journalFirst: Bool) async throws {
    let answers = Answers()
    let model = try waiting(answers, named: "same-life")
    let draft = try #require(model.questionDraft)
    draft.chosen[0] = [1]
    model.answer(draft)
    await idle()
    #expect(answers.sent == ["q1"])

    if !journalFirst {
        answers.cancel()
        await idle()
        #expect(model.questionDraft === draft)
    }
    try model.receive(answered("q1", seq: 3))
    #expect(model.questionDraft == nil)
    #expect(model.waitingQuestion == nil)
    try model.receive(asked("q2", seq: 4))
    let next = try #require(model.questionDraft)
    next.notes[0] = "still writing"
    if journalFirst {
        answers.cancel()
    }
    await idle()
    #expect(!draft.taken && !draft.sending && draft.failure == nil)
    #expect(model.questionDraft === next && next.notes == ["still writing"])
    #expect(!next.taken && !next.sending && next.failure == nil)
    #expect(answers.sent == ["q1"])
}

/// The journal starts over and its replay asks the same question again:
/// the draft of the old history is not the new one. Held across the
/// reset, its send can neither start again nor close the new draft's
/// sheet, and the new draft sends on its own.
@MainActor
@Test
func aDraftOfAnOldHistoryCannotSendIntoTheNewOne() async throws {
    let answers = Answers()
    let model = try waiting(answers)
    let old = try #require(model.questionDraft)
    old.chosen[0] = [0]
    model.answer(old)
    await idle()
    #expect(answers.sent == ["q1"])

    model.receive(.reset)
    #expect(model.questionDraft == nil)
    try model.receive(event(#"{"seq":1,"time":"2026-11-26T10:00:00Z","type":"turn.start","turn_start":{"id":"t"}}"#))
    try model.receive(asked("q1", seq: 2))
    model.receive(liveFrame())
    let current = try #require(model.questionDraft)
    #expect(current !== old && current.question == "q1")

    // the old send is refused: its edits stay, but cannot go again.
    answers.refuse()
    await idle()
    #expect(!old.sending)
    model.answer(old)
    model.decline(old)
    await idle()
    #expect(answers.sent == ["q1"])
    #expect(old.failure == "This question is no longer waiting.")
    #expect(!current.sending && current.failure == nil)

    // the current draft sends, once.
    current.chosen[0] = [1]
    model.answer(current)
    await idle()
    #expect(answers.sent == ["q1", "q1"])
    answers.accept()
    await idle()
    #expect(current.taken)
}

/// An old send that the server accepts after the reset marks only its
/// own draft: the new draft's sheet stays open with its edits.
@MainActor
@Test
func anOldReceiptDoesNotCloseTheNewSheet() async throws {
    let answers = Answers()
    let model = try waiting(answers)
    let old = try #require(model.questionDraft)
    old.chosen[0] = [0]
    model.answer(old)
    await idle()
    model.receive(.reset)
    try model.receive(event(#"{"seq":1,"time":"2026-11-26T10:00:00Z","type":"turn.start","turn_start":{"id":"t"}}"#))
    try model.receive(asked("q1", seq: 2))
    model.receive(liveFrame())
    let current = try #require(model.questionDraft)
    current.notes[0] = "half written"
    answers.accept()
    await idle()
    #expect(old.taken)
    #expect(!current.taken && !current.sending && current.notes == ["half written"])
}

/// What Send freezes is what goes out, exactly; while it is out the
/// draft sends nothing more, and a refusal hands back the same choices
/// and words to edit and send again.
@MainActor
@Test
func anAnswerOnItsWayIsTheOneSent() async throws {
    let answers = Answers()
    let model = try waiting(answers)
    let draft = try #require(model.questionDraft)
    draft.chosen[0] = [1]
    draft.notes[0] = "see /tmp/b2/log"
    model.answer(draft)
    await idle()
    #expect(answers.payloads == [[Reply(options: [1], text: "see /tmp/b2/log")]])
    #expect(draft.sending)
    // a reopened sheet binds the same draft, still out: nothing goes.
    #expect(model.questionDraft === draft)
    model.answer(draft)
    model.decline(draft)
    await idle()
    #expect(answers.payloads.count == 1)

    answers.refuse()
    await idle()
    #expect(!draft.sending)
    #expect(draft.chosen == [[1]] && draft.notes == ["see /tmp/b2/log"])
    model.answer(draft)
    await idle()
    #expect(answers.payloads.last == [Reply(options: [1], text: "see /tmp/b2/log")])
}

/// Send is tapped, and before its task runs the journal starts over and
/// the replay asks the same question again: the old answer is not sent
/// as the new question's. The new draft sends on its own.
@MainActor
@Test
func aSendThatStartsAfterAResetSendsNothing() async throws {
    let answers = Answers()
    let model = try waiting(answers)
    let old = try #require(model.questionDraft)
    old.chosen[0] = [0]
    model.answer(old)
    // no suspension yet: the send's task has not run.
    model.receive(.reset)
    try model.receive(event(#"{"seq":1,"time":"2026-11-26T10:00:00Z","type":"turn.start","turn_start":{"id":"t"}}"#))
    try model.receive(asked("q1", seq: 2))
    model.receive(liveFrame())
    await idle()
    #expect(answers.sent.isEmpty)
    #expect(!old.sending && !old.taken && old.failure == "This question is no longer waiting.")

    let current = try #require(model.questionDraft)
    #expect(current !== old)
    current.chosen[0] = [1]
    model.answer(current)
    await idle()
    #expect(answers.payloads == [[Reply(options: [1])]])
    answers.accept()
    await idle()
    #expect(current.taken)
}

/// The journal starts over and its replay, of the same life, asks the
/// same question again: it is the question the person was answering, so
/// the draft stays, choices and words, and the sheet keeps it through the
/// replay and finds it when it opens again (#1681).
@MainActor
@Test
func theSameQuestionReplayedInItsLifeKeepsItsDraft() async throws {
    let answers = Answers()
    let model = try waiting(answers, named: "L1")
    let draft = try #require(model.questionDraft)
    draft.chosen[0] = [1]
    draft.notes[0] = "the path is /tmp/x"

    model.receive(.reset)
    // an open sheet stays the person's form while the replay comes in.
    #expect(model.questionDraft === draft)
    model.receive(.connected)
    model.receive(.named("L1"))
    try model.receive(event(#"{"seq":1,"time":"2026-11-26T10:00:00Z","type":"turn.start","turn_start":{"id":"t"}}"#))
    try model.receive(asked("q1", seq: 2))
    model.receive(liveFrame())
    // what a sheet opened now binds.
    #expect(model.questionDraft === draft)
    #expect(draft.chosen == [[1]] && draft.notes == ["the path is /tmp/x"])

    model.answer(draft)
    await idle()
    #expect(answers.payloads == [[Reply(options: [1], text: "the path is /tmp/x")]])
    answers.accept()
    await idle()
    #expect(draft.taken)
}

/// The same question id in another life of the journal, or the same life
/// asking something else under the id, is another question: the draft
/// goes, and the old one can no longer send.
@MainActor
@Test
func anotherLifeOrQuestionDropsTheDraft() async throws {
    let answers = Answers()
    let model = try waiting(answers, named: "L1")
    let old = try #require(model.questionDraft)
    old.chosen[0] = [1]
    old.notes[0] = "kept?"
    try replay(model, named: "L2")
    let current = try #require(model.questionDraft)
    #expect(current !== old && current.question == "q1")
    #expect(current.chosen == [[]] && current.notes == [""])
    model.answer(old)
    await idle()
    #expect(answers.sent.isEmpty && old.failure == "This question is no longer waiting.")

    // a journal that names no life cannot show it is the same one.
    let unnamed = try waiting(answers)
    let first = try #require(unnamed.questionDraft)
    first.chosen[0] = [0]
    try replay(unnamed, named: nil)
    #expect(unnamed.questionDraft !== first)

    let same = try waiting(answers, named: "L1")
    let before = try #require(same.questionDraft)
    before.chosen[0] = [0]
    let other = try event(
        #"{"seq":2,"time":"2026-11-26T10:00:00Z","type":"question","question":{"id":"q1","#
            + #""questions":[{"question":"Green or gold?","options":[{"title":"Green"},{"title":"Gold"}]}]}}"#
    )
    try replay(same, named: "L1", question: other)
    #expect(same.questionDraft !== before && same.questionDraft?.chosen == [[]])
}

/// A send out when the journal starts over, replayed in the same life,
/// stays the one send: the draft kept is still sending, so neither a tap
/// nor a sheet opened again sends it twice, and its receipt closes it.
/// One tapped just before the reset, whose send had not begun, is not
/// sent on its own, even when the replay is in before its task runs: the
/// person sends it again, once.
@MainActor
@Test
func aSendOutAcrossAReplayOfItsLifeGoesOnce() async throws {
    let answers = Answers()
    let model = try waiting(answers, named: "L1")
    let draft = try #require(model.questionDraft)
    draft.chosen[0] = [0]
    model.answer(draft)
    await idle()
    #expect(answers.sent == ["q1"])
    try replay(model, named: "L1")
    #expect(model.questionDraft === draft && draft.sending)
    model.answer(draft)
    model.decline(draft)
    await idle()
    #expect(answers.sent == ["q1"])
    answers.accept()
    await idle()
    #expect(draft.taken && answers.sent == ["q1"])

    let early = try waiting(answers, named: "L1")
    let tapped = try #require(early.questionDraft)
    tapped.chosen[0] = [1]
    early.answer(tapped)
    // no suspension yet: the send's task runs after the replay is in.
    try replay(early, named: "L1")
    await idle()
    #expect(answers.sent.count == 1)
    #expect(!tapped.sending && tapped.failure == "Not sent: the session reconnected. Send it again.")
    early.answer(tapped)
    await idle()
    #expect(answers.payloads.suffix(1) == [[Reply(options: [1])]] && answers.sent.count == 2)
    answers.accept()
    await idle()
    #expect(tapped.taken)
}

/// The banner's question stays while a replay comes in, so it does not
/// leave and come back on every reconnect: the question shown before, on
/// a reconnect, and after a reset the one whose draft waits, until the
/// replay names another life. A life not named keeps nothing.
@MainActor
@Test
func theBannerWaitsThroughAReplayOfItsQuestion() throws {
    let model = try waiting(Answers(), named: "L1")
    model.receive(.disconnected)
    model.receive(.connected)
    #expect(!model.caughtUp && model.waitingQuestion?.id == "q1")

    model.receive(.reset)
    #expect(model.state.pendingQuestion == nil && model.waitingQuestion?.id == "q1")
    model.receive(.connected)
    model.receive(.named("L1"))
    #expect(model.waitingQuestion?.id == "q1")
    model.receive(.reset)
    model.receive(.connected)
    model.receive(.named("L2"))
    #expect(model.waitingQuestion == nil)

    let unnamed = try waiting(Answers())
    unnamed.receive(.reset)
    #expect(unnamed.waitingQuestion == nil)
}

/// Send is tapped, and the journal starts over before its task runs; the
/// replay is held while the task gets its turns. Nothing is sent, now or
/// when the replay is in: the answer stays, says it was not sent, and
/// goes once when the person sends it again (#1718).
@MainActor
@Test
func aTapInterruptedByAHeldReplayWaitsForTheNextTap() async throws {
    let answers = Answers()
    let model = try waiting(answers, named: "L1")
    let draft = try #require(model.questionDraft)
    draft.chosen[0] = [1]
    draft.notes[0] = "kept"
    model.answer(draft)
    model.receive(.reset)
    model.receive(.connected)
    model.receive(.named("L1"))
    await idle()
    #expect(answers.sent.isEmpty)
    #expect(!draft.sending && draft.failure == "Not sent: the session reconnected. Send it again.")
    #expect(draft.chosen == [[1]] && draft.notes == ["kept"])

    try model.receive(event(#"{"seq":1,"time":"2026-11-26T10:00:00Z","type":"turn.start","turn_start":{"id":"t"}}"#))
    try model.receive(asked("q1", seq: 2))
    model.receive(liveFrame())
    await idle()
    #expect(answers.sent.isEmpty, "the interrupted tap went on its own")
    #expect(model.caughtUp && model.questionDraft === draft && !draft.sending)
    model.answer(draft)
    await idle()
    #expect(answers.payloads == [[Reply(options: [1], text: "kept")]])
    answers.accept()
    await idle()
    #expect(draft.taken && answers.sent.count == 1)
}

/// A replay that names another life retires the banner of the held draft
/// at once, with a change a view can see, not only at the replay's end
/// (#1718).
@MainActor
@Test
func anotherLifeRetiresTheBannerVisibly() throws {
    let model = try waiting(Answers(), named: "L1")
    model.receive(.reset)
    model.receive(.connected)
    #expect(model.waitingQuestion?.id == "q1")
    let changed = Changed()
    withObservationTracking {
        _ = model.waitingQuestion
    } onChange: {
        changed.seen = true
    }
    model.receive(.named("L2"))
    #expect(changed.seen, "no view would see the banner go")
    #expect(model.waitingQuestion == nil)
}

/// Set from an observation's change handler, which runs as the change is made.
private final class Changed: @unchecked Sendable {
    var seen = false
}
