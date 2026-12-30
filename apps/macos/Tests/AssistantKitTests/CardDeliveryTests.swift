@testable import AssistantKit
import EvKit
import Foundation
import Testing

/// Hold the journal open while losing the HTTP reply to an answer.
@MainActor
private final class QuestionHTTP: LocalTransport {
    let socket: String
    let client = "test"
    let question = SampleQuestion()
    weak var book: Notebook?
    private(set) var posts = 0
    private(set) var statusReads = 0
    private var receipt: Data?

    init(root: URL) {
        socket = root.appending(path: "ev.sock").path
    }

    func request(_ path: String, method: String, body: Data, consume: SocketHTTP.Consumer?) async throws -> Data {
        let s = question.sample
        if path == "/v1/info" {
            return try await ScriptedHTTP(on: s.domain).request(path, method: method, body: body, consume: consume)
        }
        if let consume {
            try consume(s.log, s.line([s.start, question.posted, s.live].joined(separator: "\n")))
            try await Task.sleep(for: .seconds(20))
            throw DaemonError.unavailable("stream closed")
        }
        let card = "/v1/sessions/\(s.id)/questions/\(question.id)"
        switch (method, path) {
        case ("GET", "/v1/sessions?top_level=true"):
            return Data(#"[{\#(s.identity),"status":"idle"}]"#.utf8)
        case ("GET", "/v1/assistants"):
            return profileCatalog()
        case ("GET", card):
            guard let receipt else { return question.detail() }
            statusReads += 1
            return receipt
        case ("POST", card + "/reply"):
            posts += 1
            let notebook = try #require(book)
            #expect(notebook.savedQuestions.isEmpty)
            let saved = try await notebook.outbox.load(for: s.domain).questions
            let send = try #require(saved.first)
            #expect(try JSONDecoder().decode(AsyncRequest.self, from: body) == send.request)
            let answer = try JSONSerialization.jsonObject(with: question.receipt(send, input: question.input))
            let target = try JSONSerialization.jsonObject(with: JSONEncoder().encode(send.request.target))
            receipt = try JSONSerialization.data(withJSONObject: [
                "target": target, "card": ["answer": answer, "status": "journaled"],
            ])
            throw DaemonError.unavailable("reply lost")
        default:
            throw DaemonError.invalid("unexpected request")
        }
    }
}

@Test @MainActor func `a question is durable while sending but only listed after a lost reply`() async throws {
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let http = QuestionHTTP(root: temp.directory)
    let book = Notebook(daemon: Daemon(http: http))
    http.book = book
    await book.refresh()
    let page = try #require(book.page)
    let reading = Task { await page.read(from: book.daemon) }
    defer { reading.cancel() }
    let limit = ContinuousClock.now + .seconds(3)
    while !page.connected, page.failure == nil, ContinuousClock.now < limit {
        try await Task.sleep(for: .milliseconds(5))
    }
    let card = try #require(page.view?.cards.first)
    let result = try await book.respond(.reply([Reply(options: [1])]), to: card, on: page)
    #expect(result == .uncertain)
    #expect(book.savedQuestions.count == 1)
    await book.checkSavedQuestions()
    #expect(book.savedQuestions.isEmpty)
    #expect(try await book.outbox.load(for: page.target.domain).questions.isEmpty)
    #expect(http.statusReads == 1)
    #expect(http.posts == 1)
}
