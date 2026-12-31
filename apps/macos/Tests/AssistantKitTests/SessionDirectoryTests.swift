@testable import AssistantKit
import EvKit
import Foundation
import Testing

@Test func `a regular session can open its own journal, never an assistant chapter`() throws {
    let sample = SampleChapter()
    let id = #""id":"\#(sample.id)","incarnation":"\#(sample.life)""#
    let listed = Data(#"{\#(id),"status":"idle"}"#.utf8)
    let chapter = try JSONDecoder().decode(Chapter.self, from: listed)
    var journal = Journal(domain: sample.domain, chapter: chapter)
    let start = #"{"seq":1,"type":"session","session":{\#(id)}}"#
    let view = try journal.receive(lineage: sample.log, bytes: sample.line(start + "\n" + sample.live))
    #expect(view?.target.session == sample.id)
    #expect(view?.target.incarnation == sample.life)
    for invalid in [
        sample.start,
        start.replacingOccurrences(of: sample.life, with: newID()),
        #"{"seq":1,"type":"session","session":{\#(id),"assistant":null}}"#,
    ] {
        var wrong = Journal(domain: sample.domain, chapter: chapter)
        #expect(throws: (any Error).self) {
            _ = try wrong.receive(lineage: sample.log, bytes: sample.line(invalid))
        }
    }
}

private actor DirectoryServer: LocalTransport {
    let socket = "unused"
    let client = "test"
    let sample = SampleChapter()
    let ordinary = newID()
    let archived = newID()
    let child = newID()
    let withoutIncarnation = newID()
    var incarnation = newID()
    var revision = 0
    var replaced = false
    private var gate: CheckedContinuation<Void, Never>?
    private var pause = false
    private(set) var requests: [String] = []

    func replace() {
        incarnation = newID()
    }

    func conflict() {
        replaced = true
    }

    func holdNextList() {
        pause = true
    }

    var waiting: Bool {
        gate != nil
    }

    func resume() {
        gate?.resume()
        gate = nil
    }

    func request(_ path: String, method: String, body: Data, consume: SocketHTTP.Consumer?) async throws -> Data {
        if path == "/v1/info" {
            return try await ScriptedHTTP(on: sample.domain).request(path, method: method, body: body, consume: consume)
        }
        requests.append("\(method) \(path)")
        switch (method, path) {
        case ("GET", "/v1/assistants"):
            return profileCatalog()
        case ("GET", "/v1/sessions/\(sample.id)/events?after=0&view=compact"),
             ("GET", "/v1/sessions/\(archived)/events?after=0&view=compact"):
            let start = path.contains(archived)
                ? #"{"seq":1,"type":"session","session":{"id":"\#(archived)","incarnation":"\#(sample.life)"}}"#
                : sample.start
            let close = #"{"seq":2,"type":"close","close":{}}"#
            try consume?(sample.log, sample.line(start + "\n" + close))
            return Data()
        case ("GET", "/v1/sessions?top_level=true"):
            if pause {
                pause = false
                await withCheckedContinuation { gate = $0 }
            }
            let project = replaced ? "external" : revision == 1 ? "ios" : "ev"
            return Data("""
            [{"id":"\(child)","incarnation":"\(sample.life)","parent":{"session":"\(ordinary)"},"status":"idle"},
             {"id":"\(withoutIncarnation)","status":"idle","labels":[],"label_revision":0},
             {"id":"\(ordinary)","incarnation":"\(incarnation)","status":"running","title":"Read this",
             "meta":{"title":{"text":"Pinned title"}},"repo":"org/repo","label_revision":\(revision),
             "labels":[{"key":"team","value":"QA"},{"key":"project","value":"\(project)"}]},
             {"id":"\(archived)","incarnation":"\(sample.life)","labels":[],"label_revision":0,"status":"closed"},
             {\(sample.identity),"status":"idle"}]
            """.utf8)
        case ("PUT", "/v1/sessions/\(ordinary)/labels"):
            let request = try #require(try JSONSerialization.jsonObject(with: body) as? [String: Any])
            #expect(request["expected_revision"] as? Int == revision)
            #expect(request["expected_incarnation"] as? String == incarnation)
            let id = try #require(request["request_id"] as? String)
            revision += 1
            if replaced {
                throw DaemonError.refused(status: 409, code: "conflict", reason: nil, message: "Stale")
            }
            return try JSONSerialization.data(withJSONObject: [
                "revision": revision, "current_revision": revision, "request_id": id,
                "labels": #require(request["labels"]),
            ])
        default: throw DaemonError.invalid("Unexpected request.")
        }
    }
}

@Test @MainActor func `browsing a regular session keeps drafts isolated across reincarnations and never takes control`(
) async throws {
    let server = DirectoryServer()
    let book = Notebook(daemon: Daemon(http: server))
    await book.refresh()
    let catalog = try #require(book.catalog)
    let id = await ConversationID.session(id: server.ordinary, incarnation: server.incarnation)
    let item = try #require(catalog[id])
    #expect(catalog.items.count == 3)
    #expect(!catalog.items.contains { $0.chapter?.id == server.withoutIncarnation })
    #expect(item.name == "Pinned title")
    #expect(item.detail == "repo")
    #expect(catalog.items.filter(\.archived).map(\.chapter?.id) == [server.archived])
    book.select(id)
    let first = try #require(book.page)
    first.draft.text = "Keep this"
    book.select(.primary)
    book.select(id)
    #expect(book.page?.draft === first.draft)
    await server.replace()
    await book.refresh()
    #expect(book.unavailable)
    #expect(!book.writable)
    book.select(.primary)
    book.select(id)
    #expect(book.selection == .primary)
    let current = await ConversationID.session(id: server.ordinary, incarnation: server.incarnation)
    book.select(current)
    #expect(book.page?.draft.text == "")
    #expect(book.savedDrafts.first === first.draft)
    await book.open()
    #expect(await server.requests.allSatisfy { $0.hasPrefix("GET ") })
}

@Test @MainActor func `move changes one key, guarded undo keeps the page and a conflict never retries`() async throws {
    let server = DirectoryServer()
    let book = Notebook(daemon: Daemon(http: server))
    await book.refresh()
    let id = await ConversationID.session(id: server.ordinary, incarnation: server.incarnation)
    book.select(id)
    let original = try #require(book.item?.target)
    let page = try #require(book.page)
    let moved = try await book.setLabels(original.replacing("project", with: "ios"), for: original)
    #expect(book.page === page)
    #expect(moved.labels.map(\.description) == ["project=ios", "team=QA"])
    #expect(moved.replacing("project", with: nil).map(\.description) == ["team=QA"])
    await #expect(throws: DaemonError.self) { try await book.setLabels([], for: original) }
    let undo = try await book.setLabels(original.labels, for: moved)
    #expect(undo.labels == original.labels)
    #expect(undo != original)
    await server.conflict()
    await #expect(throws: DaemonError.self) { try await book.setLabels([], for: undo) }
    #expect(book.item?.label("project")?.value == "external")
    #expect(await server.requests.filter { $0.hasPrefix("PUT ") }.count == 3)
    #expect(book.page === page)
}

@Test @MainActor func `discovery cannot supersede the list confirming a move`() async throws {
    let server = DirectoryServer()
    let book = Notebook(daemon: Daemon(http: server))
    await book.refresh()
    let id = await ConversationID.session(id: server.ordinary, incarnation: server.incarnation)
    let original = try #require(book.catalog?[id]?.target)
    await server.holdNextList()
    let write = Task { try await book.setLabels(original.replacing("project", with: "ios"), for: original) }
    for _ in 0 ..< 100 where await !(server.waiting) {
        try await Task.sleep(for: .milliseconds(5))
    }
    try #require(await server.waiting)
    let poll = Task { await book.refresh() }
    await Task.yield()
    await server.resume()
    let saved = try await write.value
    await poll.value
    #expect(saved == book.catalog?[id]?.target)
    #expect(await server.requests.filter { $0.hasPrefix("GET /v1/sessions") }.count == 2)
}

@Test @MainActor func `a switch waits for a readable destination and keeps just one reader`() async throws {
    let server = DirectoryServer()
    let book = Notebook(daemon: Daemon(http: server))
    await book.refresh()
    let original = try #require(book.page)
    await original.read(from: book.daemon)
    try #require(original.view != nil)
    let archived = ConversationID.session(id: server.archived, incarnation: server.sample.life)
    book.navigate(to: archived)
    let next = try #require(book.pending)
    #expect(book.requestedPage === next)
    #expect(book.page === original && book.selection == .primary)
    #expect(!book.writable)
    var count = 0
    await next.read(from: book.daemon) {
        count += 1
        #expect(next.view?.closed == true)
        book.present(next)
    }
    #expect(count == 1)
    #expect(book.requestedPage === next && book.page === next)
    #expect(book.selection == archived && book.pending == nil)
    #expect(await server.requests.filter { $0.contains(server.archived) }.count == 1)
}

@Test @MainActor func `a reconnect without a frame cannot present an empty destination`() async throws {
    let server = DirectoryServer()
    let book = Notebook(daemon: Daemon(http: server))
    await book.refresh()
    let page = try #require(book.page)
    let transport = ScriptedHTTP(on: page.target.domain, [
        .failure(.unavailable("temporarily offline")),
        .failure(.invalid("permanent failure")),
    ])
    var count = 0
    await page.read(from: Daemon(http: transport)) {
        count += 1
        #expect(page.failure != nil)
        #expect(!page.reconnecting)
    }
    #expect(count == 1)
    await page.read(from: book.daemon)
    #expect(page.view?.closed == true)
    #expect(!page.connected)
    #expect(!page.reconnecting)
    #expect(page.failure == nil)
}

@Test @MainActor func `switching away preserves only answers to the same unresolved question`() async throws {
    let server = DirectoryServer()
    let book = Notebook(daemon: Daemon(http: server))
    await book.refresh()
    let draft = try #require(book.page?.draft)
    func frame(turn: String = "one") throws -> Conversation {
        try server.sample.view([
            #"{"seq":2,"type":"turn.start","turn_start":{"id":"\#(turn)"}}"#,
            #"{"seq":3,"type":"question","question":{"id":"q","questions":[{"question":"Which?"}]}}"#,
        ])
    }
    try draft.updateQuestion(in: frame())
    let response = try #require(draft.answer)
    response.replies[0] = Reply(text: "An unfinished answer")
    book.select(.session(id: server.archived, incarnation: server.sample.life))
    try #require(book.page?.draft !== draft)
    #expect(book.page?.draft.answer == nil)
    book.select(.primary)
    let returned = try #require(book.page?.draft)
    try returned.updateQuestion(in: frame())
    #expect(returned.answer === response)
    #expect(returned.answer?.replies[0]?.text == "An unfinished answer")
    try returned.updateQuestion(in: frame(turn: "two"))
    #expect(returned.answer?.replies.isEmpty == true)
    try returned.updateQuestion(in: server.sample.view())
    #expect(returned.answer == nil)
}

@Test @MainActor func `a late switch cannot replace a newer page or a reused session ID`() async throws {
    let server = DirectoryServer()
    let book = Notebook(daemon: Daemon(http: server))
    await book.refresh()
    let original = try #require(book.page)
    original.draft.text = "Keep my draft"
    await original.read(from: book.daemon)
    let session = await ConversationID.session(id: server.ordinary, incarnation: server.incarnation)
    book.navigate(to: session)
    let late = try #require(book.pending)
    book.navigate(to: .primary)
    let back = try #require(book.pending)
    book.present(late)
    #expect(book.pending === back && book.page === original)
    book.present(back)
    #expect(book.page === back && back !== original)
    #expect(book.page?.draft === original.draft)
    await back.read(from: book.daemon)
    book.navigate(to: session)
    let stale = try #require(book.pending)
    await server.replace()
    await book.refresh()
    book.present(stale)
    #expect(book.pending == nil && book.selection == .primary)
    #expect(book.page?.draft.text == "Keep my draft")
}

private let labelsSocket = ProcessInfo.processInfo.environment["EV_MAC_TEST_SOCKET"]

@Test(.enabled(if: labelsSocket != nil))
@MainActor func `a new session and an assistant share a label without opening an assistant chapter`() async throws {
    guard let labelsSocket else { return }
    let book = Notebook(daemon: Daemon(socket: labelsSocket))
    await book.refresh()
    let domain = try #require(book.catalog?.host.owner)
    let labels = [SessionLabel(key: "project", value: "Test \(newID())")]
    let profile = try await book.daemon.create(NewAssistant(
        name: "Test workspace", project: nil, instructions: "", labels: labels,
    ), on: domain)
    let request = NewSession(directory: nil, labels: labels)
    try await book.create(request, on: domain)
    let page = try #require(book.page)
    let regular = try #require(book.item)
    #expect(page.chapter.id == request.id)
    #expect(page.chapter.number == nil)
    #expect(regular.labels == labels)
    let assistant = try #require(book.catalog?[.named(profile.id)])
    #expect(assistant.labels == labels)
    let changed = try await book.setLabels([], for: assistant.target)
    #expect(changed.labels.isEmpty)
    #expect(book.catalog?[assistant.id]?.chapter == nil)
    #expect(book.page === page)
    _ = try await book.setLabels([], for: regular.target)
    #expect(book.item?.labels.isEmpty == true)
    let result = try await book.daemon.follow(domain: domain, chapter: page.chapter).first { @Sendable _ in true }
    guard case let .conversation(view) = result else {
        Issue.record("No live session.")
        return
    }
    #expect(view.target == page.target)
    #expect(view.controller.isEmpty)
}
