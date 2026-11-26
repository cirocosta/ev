@testable import ev
import EvKit
import Foundation
import Testing

/// Holds each answer the session sends until the test lets it go.
@MainActor
private final class Answers {
    private(set) var sent: [String] = []
    private var waiting: [CheckedContinuation<Void, Error>] = []

    func submit(_ command: Command) async throws {
        guard case let .answer(question, _, _, _) = command else { return }
        sent.append(question)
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
