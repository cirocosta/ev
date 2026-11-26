@testable import ev
import EvKit
import Foundation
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
private func waiting(_ answers: Answers) throws -> SessionModel {
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let model = SessionModel(client: client, id: "s", info: nil, submit: answers.submit)
    try model.receive(event(#"{"seq":1,"time":"2026-11-26T10:00:00Z","type":"turn.start","turn_start":{"id":"t"}}"#))
    try model.receive(asked("q1", seq: 2))
    model.receive(liveFrame())
    return model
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
