@testable import ev
import EvKit
import Foundation
import Testing

/// What is handed to another session: the note first, then the words as
/// they were said; no note adds nothing.
@Test
func aForwardedAnswerCarriesTheNoteFirst() {
    #expect(Forwarded.message(note: " A review. \n", text: "P1: a bug") == "A review.\n\nP1: a bug")
    #expect(Forwarded.message(note: "  ", text: "P1: a bug") == "P1: a bug")
}

// MARK: answers on their way to another session

/// Stands in for the other machine: records what is posted and answers as
/// the test says.
/// How the server's refusals read once worded (#1679).
private let tooLong = ErrorText(summary: "Too long.", detail: "HTTP 400 invalid")
private let gatewayTimeout = ErrorText(summary: "Gateway Timeout.", detail: "HTTP 504")

@MainActor
final class Mailbox {
    private(set) var posted: [Command] = []
    var answers: [Result<Void, Error>] = []
    /// Holds the next answer until the test releases it.
    var holds = false
    private var held: CheckedContinuation<Void, Never>?

    func release() {
        held?.resume()
        held = nil
    }

    func submit(_: SessionRef, _ command: Command) async throws {
        posted.append(command)
        if holds {
            holds = false
            await withCheckedContinuation { held = $0 }
        }
        if !answers.isEmpty {
            try answers.removeFirst().get()
        }
    }

    /// The ids and texts of the submissions, in order.
    var submissions: [String] {
        posted.compactMap {
            if case let .submitGuarded(id, text, _, _, _, _) = $0 {
                "\(id) \(text)"
            } else {
                nil
            }
        }
    }
}

private let there = SessionRef(server: URL(string: "http://127.0.0.1:9")!, id: "other")

/// The answer of `turn` in a session on `server`.
private func answer(
    _ turn: String,
    in session: String = "source",
    on server: String = "http://127.0.0.1:9"
) -> AnswerRef {
    AnswerRef(session: SessionRef(server: URL(string: server)!, id: session), turn: turn)
}

/// Committed, then the answer lost: the attempt stays, also with the sheet
/// closed, and trying again sends the same bytes under the same id. A
/// second delivery of the same answer cannot start beside it.
@MainActor
@Test
func anUnconfirmedForwardIsOnlySentAgainAsItself() async throws {
    let mailbox = Mailbox()
    let forwards = Forwards(submit: mailbox.submit)
    mailbox.answers = [.failure(URLError(.networkConnectionLost)), .success(())]
    await forwards.send("note\n\nanswer", answer: answer("t1"), to: there, place: "there", supportsSessionInputs: true, incarnation: "fixture")?.value
    let attempt = forwards.attempt(for: answer("t1"))
    #expect(try attempt?.state == .unconfirmed(#require(ErrorText(URLError(.networkConnectionLost)))))
    // the note was edited and the row tapped again: nothing new starts.
    #expect(forwards.send("another note\n\nanswer", answer: answer("t1"), to: there, place: "there", supportsSessionInputs: true, incarnation: "fixture") == nil)
    await forwards.retry(attempt?.id ?? "")?.value
    #expect(mailbox.submissions.count == 2)
    #expect(Set(mailbox.submissions).count == 1, "the same id and the same words")
    #expect(forwards.attempts.isEmpty)
    #expect(forwards.outcomes == [answer("t1"): .delivered])
}

/// One answer's delivery ends while another answer's sheet is open: the
/// outcome is the first answer's alone, and the second has none.
@MainActor
@Test
func anOutcomeBelongsToItsAnswer() async {
    let mailbox = Mailbox()
    let forwards = Forwards(submit: mailbox.submit)
    mailbox.holds = true
    let first = forwards.send("answer a", answer: answer("a"), to: there, place: "there", supportsSessionInputs: true, incarnation: "fixture")
    while mailbox.posted.isEmpty {
        await Task.yield()
    }
    // the sheet of b is open, with a note being typed: nothing of a's.
    #expect(forwards.attempt(for: answer("b")) == nil)
    mailbox.release()
    await first?.value
    #expect(forwards.outcomes[answer("a")] == .delivered)
    #expect(forwards.outcomes[answer("b")] == nil)

    // a refusal is its answer's too.
    mailbox.answers = [.failure(EvError(status: 400, code: "invalid", message: "too long"))]
    await forwards.send("answer c", answer: answer("c"), to: there, place: "there", supportsSessionInputs: true, incarnation: "fixture")?.value
    #expect(forwards.outcomes[answer("c")] == .refused(tooLong.of("Not sent to there")))
    #expect(forwards.outcomes[answer("b")] == nil)
    // shown once: the sheet says it has seen it.
    forwards.seen(answer("a"))
    #expect(forwards.outcomes[answer("a")] == nil)
}

/// Another client controls the session: nothing is claimed and nothing is
/// sent again until the person chooses to take control.
@MainActor
@Test
func aForwardNeverTakesControlByItself() async {
    let mailbox = Mailbox()
    let forwards = Forwards(submit: mailbox.submit)
    mailbox.answers = [.failure(EvError(status: 409, code: "not_controller", message: "controlled elsewhere"))]
    await forwards.send("answer", answer: answer("t1"), to: there, place: "there", supportsSessionInputs: true, incarnation: "fixture")?.value
    #expect(forwards.attempt(for: answer("t1"))?.state == .needsControl)
    #expect(mailbox.posted.count == 1)
    #expect(mailbox.submissions.count == 1)

    let id = forwards.attempts[0].id
    await forwards.retry(id, claiming: true)?.value
    #expect(mailbox.posted.count == 3)
    if case .claimControlGuarded = mailbox.posted[1] {} else {
        Issue.record("control was not claimed before the second submit")
    }
    #expect(Set(mailbox.submissions).count == 1)
    #expect(forwards.outcomes == [answer("t1"): .delivered])
}

/// The server's own refusal recorded nothing: the attempt is gone and the
/// reason shown. A gateway's error is not that.
@MainActor
@Test
func aRefusedForwardIsDroppedAndAGatewayErrorIsNot() async {
    let mailbox = Mailbox()
    let forwards = Forwards(submit: mailbox.submit)
    mailbox.answers = [.failure(EvError(status: 400, code: "invalid", message: "too long"))]
    await forwards.send("answer", answer: answer("t1"), to: there, place: "there", supportsSessionInputs: true, incarnation: "fixture")?.value
    #expect(forwards.attempts.isEmpty)
    #expect(forwards.outcomes[answer("t1")] == .refused(tooLong.of("Not sent to there")))

    mailbox.answers = [
        .failure(EvError(status: 504, code: "", message: "Gateway Timeout")),
        .failure(EvError(status: 400, code: "invalid", message: "too long")),
    ]
    await forwards.send("answer", answer: answer("t2"), to: there, place: "there", supportsSessionInputs: true, incarnation: "fixture")?.value
    #expect(forwards.attempt(for: answer("t2"))?.state == .unconfirmed(gatewayTimeout))
    // refused on the second try: the first may still be the one recorded.
    await forwards.retry(forwards.attempts[0].id)?.value
    #expect(forwards.attempt(for: answer("t2"))?.state == .unconfirmed(tooLong))
}

/// A fork copies its history, turn ids and all: the same turn in the fork
/// is another answer, with a delivery and an outcome of its own.
@MainActor
@Test
func aForksAnswerIsNotItsOriginals() async {
    let mailbox = Mailbox()
    let forwards = Forwards(submit: mailbox.submit)
    mailbox.answers = [.failure(URLError(.networkConnectionLost)), .success(())]
    await forwards.send("answer", answer: answer("t1"), to: there, place: "there", supportsSessionInputs: true, incarnation: "fixture")?.value
    #expect(forwards.attempt(for: answer("t1")) != nil)
    // the fork's sheet for the inherited answer: nothing under way there.
    let fork = answer("t1", in: "fork")
    #expect(forwards.attempt(for: fork) == nil)
    await forwards.send("answer", answer: fork, to: there, place: "there", supportsSessionInputs: true, incarnation: "fixture")?.value
    #expect(forwards.outcomes[fork] == .delivered)
    #expect(forwards.outcomes[answer("t1")] == nil)
    #expect(forwards.attempt(for: answer("t1")) != nil, "the original's attempt still waits")
    // each has its own input id.
    #expect(Set(mailbox.submissions.map { $0.prefix(32) }).count == 2)
}

/// An answer can go to any session but its own; the same id on another
/// server is another session and stays on offer.
@Test
func theOriginIsLeftOutByServerAndId() throws {
    let here = try #require(URL(string: "http://127.0.0.1:1"))
    let elsewhere = try #require(URL(string: "http://127.0.0.1:2"))
    let make = { (id: String, server: URL) throws -> SessionInfo in
        var s = try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"\#(id)","status":"idle"}"#.utf8))
        s.server = server
        return s
    }
    let all = try [make("same", here), make("same", elsewhere), make("other", here)]
    let targets = Forwarded.targets(among: all, from: SessionRef(server: here, id: "same"))
    #expect(targets.compactMap(\.ref) == [
        SessionRef(server: elsewhere, id: "same"), SessionRef(server: here, id: "other"),
    ])
    // a few letters of what the row shows narrow the choice.
    var named = try make("named", here)
    named.machine = "toronto-ev-7vhl"
    let found = Forwarded.targets(among: all + [named], from: SessionRef(server: here, id: "same"), matching: "7VHL")
    #expect(found.map(\.id) == ["named"])
}

/// A fork is asked for once per place however often it is tapped, under
/// one id across tries, and opens only over the page that asked (#1278).
@Test
func aForkIsAskedOnceAndOpensOverItsOwnPage() {
    var forks = Forks()
    var made = 0
    let make = { made += 1; return "f\(made)" }
    let first = forks.begin(at: 7, make: make)
    // a second tap while the first is on its way.
    let again = forks.begin(at: 7, make: make)
    // another place is another fork.
    let other = forks.begin(at: 9, make: make)
    #expect([first, again, other] == ["f1", nil, "f2"])
    let opens = forks.end(at: 7, made: true)
    #expect(opens)
    // a try after a lost answer keeps the id.
    let retry = forks.begin(at: 7, make: make)
    let lost = forks.end(at: 7, made: false)
    #expect(retry == "f1")
    #expect(!lost)
    // the page was left before the answer came: nothing opens over
    // whatever is shown now.
    forks.shown = false
    let late = forks.end(at: 9, made: true)
    #expect(!late)
}

@MainActor @Test func aMissingForwardTargetWasNeverSent() async {
    let model = SessionsModel(clients: [])
    await model.forwards.send("note", answer: answer("t1"), to: there, place: "there", supportsSessionInputs: true, incarnation: "fixture")?.value
    #expect(model.forwards.attempts.isEmpty)
    #expect(model.forwards.outcomes[answer("t1")] == .refused("Not sent to there: Its machine is not connected."))
}

@MainActor @Test func guardedForwardPinsBothSubmitAndClaim() async throws {
    let mailbox = Mailbox()
    let forwards = Forwards(submit: mailbox.submit)
    mailbox.answers = [.failure(EvError(status: 409, code: "not_controller", message: "controlled"))]
    await forwards.send("answer", answer: answer("t1"), to: there, place: "there",
                        supportsSessionInputs: true, incarnation: "life")?.value
    let attempt = try #require(forwards.attempt(for: answer("t1")))
    #expect(attempt.state == .needsControl)
    await forwards.retry(attempt.id, claiming: true)?.value
    let bodies = try mailbox.posted.map { try JSONSerialization.jsonObject(with: JSONEncoder().encode($0)) as! [String: Any] }
    #expect(bodies.count == 3)
    #expect(bodies.allSatisfy { $0["expected_incarnation"] as? String == "life" })
    #expect(bodies[1]["type"] as? String == "control.claim")
}

@MainActor @Test func unknownForwardCapabilityDoesNotSend() async {
    let mailbox = Mailbox()
    let forwards = Forwards(submit: mailbox.submit)
    await forwards.send("answer", answer: answer("t1"), to: there, place: "there",
                        supportsSessionInputs: nil, incarnation: "life")?.value
    #expect(mailbox.posted.isEmpty)
    #expect(forwards.outcomes[answer("t1")] != nil)
}

@MainActor @Test func oldForwardDestinationRequiresUpgrade() async {
    let mailbox = Mailbox()
    let forwards = Forwards(submit: mailbox.submit)
    await forwards.send("answer", answer: answer("t1"), to: there, place: "there",
                        supportsSessionInputs: false, incarnation: "life")?.value
    #expect(mailbox.posted.isEmpty)
    guard case let .refused(error)? = forwards.outcomes[answer("t1")] else { Issue.record("no refusal"); return }
    #expect(error.summary.localizedCaseInsensitiveContains("upgrade"))
}
