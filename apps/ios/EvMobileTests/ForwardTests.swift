@testable import ev
@testable import EvKit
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

    func submit(_: SessionRef, _: Endpoint, _ command: Command) async throws {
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
            if case let .submitGuarded(id, text, _, _, _, _, _) = $0 {
                "\(id) \(text)"
            } else {
                nil
            }
        }
    }
}

private let there = SessionRef(server: URL(string: "http://127.0.0.1:9")!, id: "other")
private let therePairing = Endpoint(baseURL: there.server, token: "")

@MainActor
private extension Forwards {
    func sendToFixture(_ text: String, answer: AnswerRef) -> Task<Void, Never>? {
        send(
            text,
            answer: answer,
            to: there,
            place: "there",
            supportsSessionInputs: true,
            incarnation: "fixture",
            pairing: therePairing
        )
    }
}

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
    await forwards.sendToFixture("note\n\nanswer", answer: answer("t1"))?.value
    let attempt = forwards.attempt(for: answer("t1"))
    #expect(try attempt?.state == .unconfirmed(#require(ErrorText(URLError(.networkConnectionLost)))))
    // the note was edited and the row tapped again: nothing new starts.
    #expect(forwards.sendToFixture("another note\n\nanswer", answer: answer("t1")) == nil)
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
    let first = forwards.sendToFixture("answer a", answer: answer("a"))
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
    await forwards.sendToFixture("answer c", answer: answer("c"))?.value
    #expect(forwards.outcomes[answer("c")] == .refused(tooLong.of("Not sent to there")))
    #expect(forwards.outcomes[answer("b")] == nil)
    // shown once: the sheet says it has seen it.
    forwards.seen(answer("a"))
    #expect(forwards.outcomes[answer("a")] == nil)
}

/// Control is taken only with the original input after explicit consent.
@MainActor
@Test
func aForwardNeverTakesControlByItself() async throws {
    let mailbox = Mailbox()
    let forwards = Forwards(submit: mailbox.submit)
    mailbox.answers = [
        .failure(EvError(status: 409, code: "not_controller", message: "controlled")),
        .failure(EvError(status: 409, code: "not_controller", message: "controlled")),
    ]
    await forwards.sendToFixture("answer", answer: answer("t1"))?.value
    let attempt = try #require(forwards.attempt(for: answer("t1")))
    #expect(attempt.state == .needsControl)
    await forwards.retry(attempt.id)?.value
    #expect(forwards.attempt(for: answer("t1"))?.state == .needsControl)
    await forwards.retry(attempt.id, claiming: true)?.value
    let transfers = mailbox.posted.map { command -> Bool in
        guard case let .submitGuarded(id, text, mode, images, turn, life, taking) = command else {
            Issue.record("Expected a guarded submit.")
            return false
        }
        #expect(id == attempt.id && text == "answer" && life == "fixture")
        #expect(mode == .queue && images.isEmpty && turn == nil)
        return taking
    }
    #expect(transfers == [false, false, true])
    #expect(forwards.outcomes == [answer("t1"): .delivered])
}

/// A lost answer never authorizes taking control, even if requested later.
@MainActor
@Test
func anUncertainForwardCannotTakeControl() async throws {
    let mailbox = Mailbox()
    let forwards = Forwards(submit: mailbox.submit)
    mailbox.answers = [.failure(URLError(.networkConnectionLost)), .success(())]
    await forwards.sendToFixture("answer", answer: answer("t1"))?.value
    let attempt = try #require(forwards.attempt(for: answer("t1")))
    await forwards.retry(attempt.id, claiming: true)?.value
    let bodies = try mailbox.posted.map {
        try #require(JSONSerialization.jsonObject(with: JSONEncoder().encode($0)) as? [String: AnyHashable])
    }
    #expect(bodies.count == 2 && bodies[0] == bodies[1])
    #expect(bodies[1]["take_control"] == nil)
}

/// A proxy can copy the control code without proving a refusal.
@MainActor
@Test
func aGatewayControlCodeDoesNotAuthorizeTakeover() async throws {
    let mailbox = Mailbox()
    let forwards = Forwards(submit: mailbox.submit)
    mailbox.answers = [.failure(EvError(status: 502, code: "not_controller", message: "gateway"))]
    await forwards.sendToFixture("answer", answer: answer("t1"))?.value
    let attempt = try #require(forwards.attempt(for: answer("t1")))
    #expect(attempt.uncertain)
    await forwards.retry(attempt.id, claiming: true)?.value
    let body = try #require(
        JSONSerialization.jsonObject(with: JSONEncoder().encode(mailbox.posted[1])) as? [String: AnyHashable]
    )
    #expect(body["take_control"] == nil)
}

/// The server's own refusal recorded nothing: the attempt is gone and the
/// reason shown. A gateway's error is not that.
@MainActor
@Test
func aRefusedForwardIsDroppedAndAGatewayErrorIsNot() async {
    let mailbox = Mailbox()
    let forwards = Forwards(submit: mailbox.submit)
    mailbox.answers = [.failure(EvError(status: 400, code: "invalid", message: "too long"))]
    await forwards.sendToFixture("answer", answer: answer("t1"))?.value
    #expect(forwards.attempts.isEmpty)
    #expect(forwards.outcomes[answer("t1")] == .refused(tooLong.of("Not sent to there")))

    mailbox.answers = [
        .failure(EvError(status: 504, code: "", message: "Gateway Timeout")),
        .failure(EvError(status: 400, code: "invalid", message: "too long")),
    ]
    await forwards.sendToFixture("answer", answer: answer("t2"))?.value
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
    await forwards.sendToFixture("answer", answer: answer("t1"))?.value
    #expect(forwards.attempt(for: answer("t1")) != nil)
    // the fork's sheet for the inherited answer: nothing under way there.
    let fork = answer("t1", in: "fork")
    #expect(forwards.attempt(for: fork) == nil)
    await forwards.sendToFixture("answer", answer: fork)?.value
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
    let oldLife = forks.begin(at: 7, life: "A", make: make)
    #expect(forks.end(at: 7, life: "A", made: false) == false)
    let newLife = forks.begin(at: 7, life: "B", make: make)
    #expect(oldLife != newLife)
}

@MainActor @Test func aMissingForwardTargetWasNeverSent() async {
    let model = SessionsModel(clients: [])
    await model.forwards.sendToFixture("note", answer: answer("t1"))?.value
    #expect(model.forwards.attempts.isEmpty)
    #expect(model.forwards.outcomes[answer("t1")] == .refused("Not sent to there: Its machine is not connected."))
}

@MainActor @Test func forwardRetryDoesNotUseAReplacementPairing() async throws {
    let old = CapabilityAndPhotoStub.client(pairing: "old")
    let replacement = CapabilityAndPhotoStub.client(pairing: "new")
    let info = try JSONDecoder().decode(
        ServerInfo.self,
        from: Data(#"{"api":11,"capabilities":["session-inputs-v3"]}"#.utf8)
    )
    let model = SessionsModel(clients: [old]) { _, _, _ in .init(sessions: [], info: info) }
    await model.refresh()
    let destination = SessionRef(server: old.endpoint.baseURL, id: "s")
    let origin = answer("pairing")
    await model.forwards.send(
        "keep",
        answer: origin,
        to: destination,
        place: "there",
        supportsSessionInputs: true,
        incarnation: "life",
        pairing: old.endpoint
    )?.value
    let item = try #require(model.forwards.attempt(for: origin))
    #expect(item.uncertain)
    model.reconcile([replacement])
    await model.refresh()
    #expect(model.machines.first?.info?.supportsSessionInputs == true)
    await model.forwards.retry(item.id, claiming: true)?.value
    #expect(CapabilityAndPhotoStub.infoCount(replacement) == 0)
    #expect(model.forwards.attempt(for: origin)?.uncertain == true)
}

@MainActor @Test func unknownForwardCapabilityDoesNotSend() async {
    let mailbox = Mailbox()
    let forwards = Forwards(submit: mailbox.submit)
    await forwards.send(
        "answer",
        answer: answer("t1"),
        to: there,
        place: "there",
        supportsSessionInputs: nil,
        incarnation: "life",
        pairing: therePairing
    )?.value
    #expect(mailbox.posted.isEmpty)
    #expect(forwards.outcomes[answer("t1")] != nil)
}

@MainActor @Test func oldForwardDestinationRequiresUpgrade() async {
    let mailbox = Mailbox()
    let forwards = Forwards(submit: mailbox.submit)
    await forwards.send(
        "answer",
        answer: answer("t1"),
        to: there,
        place: "there",
        supportsSessionInputs: false,
        incarnation: "life",
        pairing: therePairing
    )?.value
    #expect(mailbox.posted.isEmpty)
    guard case let .refused(error)? = forwards.outcomes[answer("t1")] else { Issue.record("no refusal"); return }
    #expect(error.summary.localizedCaseInsensitiveContains("upgrade"))
}

private final class HeldForkStub: URLProtocol, @unchecked Sendable {
    private static let lock = NSLock()
    private nonisolated(unsafe) static var held: HeldForkStub?
    static func client() -> EvClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [Self.self]
        return EvClient(
            endpoint: Endpoint(baseURL: URL(string: "http://fork.test")!, token: ""),
            clientName: UUID().uuidString,
            configuration: config
        )
    }

    static var started: Bool {
        lock.withLock { held != nil }
    }

    static var body: Data? {
        lock.withLock {
            guard let request = held?.request else { return nil }
            if let body = request.httpBody {
                return body
            }
            guard let stream = request.httpBodyStream else { return nil }
            stream.open()
            defer { stream.close() }
            var result = Data()
            var buffer = [UInt8](repeating: 0, count: 1024)
            while stream.hasBytesAvailable {
                let count = stream.read(&buffer, maxLength: buffer.count)
                guard count > 0 else { break }
                result.append(buffer, count: count)
            }
            return result
        }
    }

    static func release() {
        let pending = lock.withLock { let value = held; held = nil; return value }
        guard let pending else { return }
        let response = HTTPURLResponse(url: pending.request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!
        pending.client?.urlProtocol(pending, didReceive: response, cacheStoragePolicy: .notAllowed)
        pending.client?.urlProtocol(pending, didLoad: Data(#"{"id":"fork"}"#.utf8))
        pending.client?.urlProtocolDidFinishLoading(pending)
    }

    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        Self.lock.withLock { Self.held = self }
    }

    override func stopLoading() {}
}

@MainActor @Test func aForkPinsTheDisplayedSourceAndDoesNotOpenAfterReplacement() async throws {
    let client = HeldForkStub.client()
    let model = SessionModel(client: client, id: "s", info: fixtureInfo())
    fixtureReady(model, incarnation: "A")
    model.supportsSessionInputs = false
    #expect(await model.fork(at: 7, as: "fork", expectedIncarnation: "A") == nil)
    #expect(!HeldForkStub.started)
    model.supportsSessionInputs = true
    let request = Task { await model.fork(at: 7, as: "fork", expectedIncarnation: "A") }
    for _ in 0 ..< 1000 where !HeldForkStub.started {
        try await Task.sleep(for: .milliseconds(1))
    }
    let body = try #require(HeldForkStub.body)
    let json = try #require(JSONSerialization.jsonObject(with: body) as? [String: Any])
    #expect(json["expected_incarnation"] as? String == "A")
    model.receive(.reset)
    fixtureReady(model, incarnation: "B")
    HeldForkStub.release()
    #expect(await request.value == nil)
    #expect(await model.fork(at: 7, as: "fork", expectedIncarnation: "A") == nil)
    #expect(!HeldForkStub.started)
}
