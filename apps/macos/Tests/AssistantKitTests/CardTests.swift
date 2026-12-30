@testable import AssistantKit
import EvKit
import Foundation
import Testing

struct SampleQuestion {
    let sample = SampleChapter()
    let id = newID()
    let input = newID()

    var post: String {
        #""id":"\#(id)","questions":[{"question":"Which build?","options":[{"title":"Debug"},{"title":"Release"}]}]"#
    }

    var posted: String {
        #"{"seq":2,"type":"question.async","async_question":{"kind":"posted",\#(post)}}"#
    }

    var answered: String {
        """
        {"seq":3,"type":"question.async","async_question":{"kind":"operation","question":"\(id)",
        "operation_id":"\(newID())","action":{"action":"reply","answers":[{"options":[1]}]},"input":"\(input)"}}
        """.replacingOccurrences(of: "\n", with: "")
    }

    var interrupted: String {
        #"{"seq":4,"type":"question.async","async_question":{"kind":"interrupted","input":"\#(input)"}}"#
    }

    func detail(status: String = "open", attempt: String? = nil) -> Data {
        let owner = sample.domain
        return Data("""
        {"target":{"owner":{"server_id":"\(owner.server)","account_id":"\(owner.account)"},
        "session":"\(sample.id)","lineage":"\(sample.life)","question":"\(id)"},
        "card":{"seq":2,"post":{\(post)},"status":"\(status)","attempt":\(attempt.map { "\"\($0)\"" } ?? "null")}}
        """.utf8)
    }

    func receipt(_ send: QuestionSend, input: String? = nil, operation: String? = nil) -> Data {
        Data("""
        {"seq":3,"operation_id":"\(operation ?? send.id)","question":"\(id)",
         "input":\(input.map { "\"\($0)\"" } ?? "null")}
        """.utf8)
    }

    func prepare(_ action: AsyncAction, using data: Data? = nil) async throws -> QuestionSend {
        let view = try sample.view([posted])
        let card = try #require(view.cards.first)
        let script = ScriptedHTTP(on: sample.domain, [.success(data ?? detail())])
        let send = try await Daemon(http: script).prepare(action, for: card, in: view)
        #expect(await script.calls == ["GET /v1/sessions/\(sample.id)/questions/\(id)"])
        return send
    }
}

@Test func `interrupted questions keep the chosen answer and point to the last attempt`() throws {
    let q = SampleQuestion()
    let sample = q.sample
    var journal = try sample.journal()
    let start = sample.line([sample.start, q.posted, sample.live].joined(separator: "\n"))
    func receive(_ bytes: Data) throws -> Conversation {
        let view = try journal.receive(lineage: sample.log, bytes: bytes)
        return try #require(view)
    }
    let first = try receive(start)
    #expect(first.cards.map(\.post.id) == [q.id])
    let next = try receive(sample.line(q.answered))
    #expect(next.cards.isEmpty)
    let resumed = try receive(sample.line(q.interrupted))
    let card = try #require(resumed.cards.first)
    #expect(card.status == .deliveryInterrupted)
    #expect(card.attempt == q.input)
    #expect(card.answers == [Reply(options: [1])])
    guard case let .asyncQuestion(row) = resumed.rows.first?.item.kind else {
        Issue.record("missing card in the conversation")
        return
    }
    #expect(row.status == card.status)
}

@Test func `a card reply uses the original question and operation after a lost receipt`() async throws {
    let q = SampleQuestion()
    let send = try await q.prepare(.reply([Reply(options: [1])]))
    #expect(send.summary == "Which build?\nRelease")
    #expect(send.request.target.lineage == q.sample.life)
    #expect(send.request.target.lineage != q.sample.log)
    let server = ScriptedHTTP(on: q.sample.domain, [
        .failure(.unavailable("offline")),
        .success(q.receipt(send, input: q.input, operation: newID())),
        .success(q.receipt(send)),
        .success(q.receipt(send, input: q.input)),
    ])
    let client = Daemon(http: server)
    #expect(await client.submit(send) == .uncertain)
    #expect(await client.submit(send) == .uncertain)
    #expect(await client.submit(send) == .uncertain)
    #expect(await client.submit(send) == .accepted)
    let path = "POST /v1/sessions/\(q.sample.id)/questions/\(q.id)/reply"
    #expect(await server.calls == Array(repeating: path, count: 4))
    for data in await server.bodies {
        let operation = try JSONDecoder().decode(AsyncRequest.self, from: data)
        #expect(operation == send.request)
        #expect(!operation.takeControl)
    }
}

@Test func `reject a stale card, a changed owner or an invalid answer before delivery`() async throws {
    let q = SampleQuestion()
    let action = AsyncAction.reply([Reply(text: "Release")])
    let detail = try #require(String(data: q.detail(), encoding: .utf8))
    for field in [q.sample.domain.server, q.sample.domain.account, q.sample.life, q.sample.id, q.id, "Debug"] {
        let stale = Data(detail.replacingOccurrences(of: field, with: newID()).utf8)
        await #expect(throws: DaemonError.self) { try await q.prepare(action, using: stale) }
    }
    await #expect(throws: DaemonError.self) { try await q.prepare(action, using: q.detail(status: "closed")) }
    for bad in [Reply(), Reply(options: [0, 1]), Reply(options: [-1]), Reply(options: [1], text: "Debug")] {
        await #expect(throws: DaemonError.self) { try await q.prepare(.reply([bad])) }
    }
    let stale = ScriptedHTTP(on: SampleChapter().domain)
    let send = try await q.prepare(action)
    guard case .refused = await Daemon(http: stale).submit(send) else {
        Issue.record("owner change was accepted")
        return
    }
    #expect(await stale.calls.isEmpty)
}

@Test func `resume the precise interrupted attempt and never silently claim on close`() async throws {
    let q = SampleQuestion()
    let view = try q.sample.view([q.posted, q.answered, q.interrupted])
    let card = try #require(view.cards.first)
    let detail = q.detail(status: "delivery_interrupted", attempt: q.input)
    let script = ScriptedHTTP(on: q.sample.domain, [.success(detail), .success(detail)])
    let client = Daemon(http: script)
    await #expect(throws: DaemonError.self) {
        try await client.prepare(.resume(interruptedInput: newID()), for: card, in: view)
    }
    let resume = try await client.prepare(.resume(interruptedInput: q.input), for: card, in: view)
    let close = try await q.prepare(.close)
    let posting = ScriptedHTTP(on: q.sample.domain, [
        .success(q.receipt(resume, input: newID())),
        .failure(.refused(status: 409, code: "not_controller", reason: nil, message: "In use")),
        .success(q.receipt(close)),
    ])
    let daemon = Daemon(http: posting)
    #expect(await daemon.submit(resume) == .accepted)
    #expect(await daemon.submit(close) == .needsControl)
    #expect(await posting.calls.count == 2)
    #expect(await daemon.submit(close) == .accepted)
    let prefix = "POST /v1/sessions/\(q.sample.id)/questions/\(q.id)/"
    #expect(await posting.calls == [prefix + "resume", prefix + "close", prefix + "close"])
    #expect(await daemon.control.held.isEmpty)
}

@Test @MainActor func `checking an unconfirmed answer only reads and needs its exact receipt`() async throws {
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let q = SampleQuestion()
    let send = try await q.prepare(.reply([Reply(options: [1])]))
    let store = Outbox(directory: temp.directory.appending(path: "assistant-outbox"))
    try await store.prepare(send, retry: false)
    func status(_ op: String) throws -> Data {
        let receipt = try JSONSerialization.jsonObject(with: q.receipt(send, input: q.input, operation: op))
        let target = try JSONSerialization.jsonObject(with: JSONEncoder().encode(send.request.target))
        return try JSONSerialization.data(withJSONObject: [
            "target": target, "card": ["answer": receipt, "status": "journaled"],
        ])
    }
    let socket = temp.directory.appending(path: "ev.sock").path
    let script = try ScriptedHTTP(on: q.sample.domain, [
        .success(Data("[]".utf8)), .success(status(newID())), .success(status(send.id)),
    ], profiles: profileCatalog(), socket: socket)
    let book = Notebook(daemon: Daemon(http: script))
    await book.refresh()
    #expect(book.savedQuestions == [send])
    _ = try await book.check(send)
    #expect(book.savedQuestions == [send])
    _ = try await book.check(send)
    #expect(book.savedQuestions.isEmpty)
    #expect(try await store.load(for: q.sample.domain).questions.isEmpty)
    #expect(await script.calls.allSatisfy { $0.hasPrefix("GET ") })
    await #expect(throws: DaemonError.self) { try await book.retry(send) }
}

@Test @MainActor func `a retry drops a card removed by another launch without posting it`() async throws {
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let q = SampleQuestion()
    let send = try await q.prepare(.close)
    let first = Outbox(directory: temp.directory.appending(path: "assistant-outbox"))
    try await first.prepare(send, retry: false)
    let script = ScriptedHTTP(on: q.sample.domain, [
        .success(Data("[]".utf8)),
    ], profiles: profileCatalog(), socket: temp.directory.appending(path: "ev.sock").path)
    let book = Notebook(daemon: Daemon(http: script))
    await book.refresh()
    #expect(book.savedQuestions == [send])
    try await first.remove(send)
    await #expect(throws: DaemonError.self) { try await book.retry(send) }
    #expect(book.savedQuestions.isEmpty)
    #expect(await script.calls.allSatisfy { $0.hasPrefix("GET ") })
}

@Test @MainActor func `an explicit retry can repair an unreadable question and never takes control`() async throws {
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let q = SampleQuestion()
    let send = try await q.prepare(.close)
    let store = Outbox(directory: temp.directory.appending(path: "assistant-outbox"))
    try await store.prepare(send, retry: false)
    let script = ScriptedHTTP(on: q.sample.domain, [
        .success(Data("[]".utf8)),
        .failure(.unavailable("storage repair needed")),
        .failure(.refused(status: 409, code: "not_controller", reason: nil, message: "In use")),
        .success(q.receipt(send)),
    ], profiles: profileCatalog(), socket: temp.directory.appending(path: "ev.sock").path)
    let book = Notebook(daemon: Daemon(http: script))
    await book.refresh()
    await #expect(throws: DaemonError.self) { try await book.check(send) }
    #expect(try await book.retry(send) == .needsControl)
    #expect(try await store.load(for: q.sample.domain).questions == [send])
    #expect(try await book.retry(send) == .accepted)
    #expect(book.savedQuestions.isEmpty)
    let calls = await script.calls.filter { $0.hasPrefix("POST ") }
    #expect(calls == Array(repeating: "POST /v1/sessions/\(q.sample.id)/questions/\(q.id)/close", count: 2))
    for body in await script.bodies.suffix(2) {
        #expect(try JSONDecoder().decode(AsyncRequest.self, from: body) == send.request)
    }
}
