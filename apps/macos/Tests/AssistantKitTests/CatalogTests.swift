@testable import AssistantKit
import Foundation
import Testing

func profileCatalog(_ named: Data = Data("[]".utf8)) -> Data {
    Data(#"{"primary":{"revision":"v1","labels":[]},"named":"#.utf8) + named + Data("}".utf8)
}

/// The session list has a validator. The host and profiles can change
/// independently, even when the session rows are byte-for-byte identical.
actor CatalogServer: LocalTransport {
    let socket = "unused"
    let client = "test"
    let first = SampleChapter()
    let second = SampleChapter()
    private var advanced = false
    private var replacement: SampleChapter?
    private var revision = 1
    private var added = false
    private var malformed = false
    private var wrongTag = false
    private(set) var received: [String?] = []

    func switchAccount() {
        replacement = SampleChapter()
    }

    func rename() {
        revision += 1
    }

    func addAssistant() {
        added = true
    }

    func advance() {
        advanced = true
    }

    func breakListing(_ value: Bool) {
        malformed = value
    }

    func mismatch() {
        wrongTag = true
    }

    func sessions(ifNoneMatch tag: String?) async throws -> (data: Data?, tag: String?) {
        received.append(tag)
        if wrongTag {
            return (nil, #""wrong""#)
        }
        if malformed {
            return (Data("broken".utf8), #""new""#)
        }
        let current = advanced ? #""next""# : #""rows""#
        if tag == current {
            return (nil, tag)
        }
        let row = advanced ? second : first
        return (Data(#"[{\#(row.identity),"status":"idle"}]"#.utf8), current)
    }

    func request(_ path: String, method: String, body: Data, consume: SocketHTTP.Consumer?) async throws -> Data {
        #expect(method == "GET")
        switch path {
        case "/v1/info":
            let server = ScriptedHTTP(on: (replacement ?? first).domain)
            return try await server.request(path, method: method, body: body, consume: consume)
        case "/v1/assistants":
            var rows: [[String: [String: Any]]] = [
                ["config": [
                    "id": first.worker,
                    "name": "Notes \(revision)",
                    "instructions": "",
                    "revision": "\(revision)",
                    "labels": [],
                ]],
            ]
            if added {
                rows.append(["config": [
                    "id": second.worker,
                    "name": "Travel",
                    "instructions": "",
                    "revision": "1",
                    "labels": [],
                ]])
            }
            return try profileCatalog(JSONSerialization.data(withJSONObject: rows))
        default: throw DaemonError.invalid("unexpected request")
        }
    }
}

@Test @MainActor func `a 304 reuses only the primary chapter for the same account`() async throws {
    let server = CatalogServer()
    let book = Notebook(daemon: Daemon(http: server))
    await book.refresh()
    let chapter = try #require(book.page)
    await server.rename()
    await book.refresh()
    #expect(book.page === chapter)
    #expect(book.catalog?.primary == chapter.chapter)
    #expect(book.newer == nil)
    #expect(book.catalog?.named.first?.config.name == "Notes 2")
    await server.switchAccount()
    await book.refresh()
    #expect(book.suspended)
    #expect(book.page == nil)
    #expect(await server.received == [nil, #""rows""#, nil])
}

@Test @MainActor func `a changed listing replaces the tag and preserves the visible chapter`() async throws {
    let server = CatalogServer()
    let book = Notebook(daemon: Daemon(http: server))
    await book.refresh()
    let original = try #require(book.page)
    await server.advance()
    await book.refresh()
    #expect(book.newer?.id == server.second.id)
    await book.refresh()
    #expect(book.page === original)
    #expect(book.newer?.id == server.second.id)
    #expect(await server.received == [nil, #""rows""#, #""next""#])
}

@Test @MainActor func `an unreadable listing cannot replace the tag of the last good chapter`() async throws {
    let server = CatalogServer()
    let book = Notebook(daemon: Daemon(http: server))
    await book.refresh()
    let first = try #require(book.page)
    await server.breakListing(true)
    await book.refresh()
    #expect(book.notice != nil)
    await server.breakListing(false)
    await book.refresh()
    #expect(book.notice == nil)
    #expect(book.page === first)
    #expect(await server.received == [nil, #""rows""#, #""rows""#])
}

@Test func `a 304 without the requested validator cannot reuse a chapter`() async throws {
    let server = CatalogServer()
    let daemon = Daemon(http: server)
    let catalog = try await daemon.catalog()
    await server.mismatch()
    await #expect(throws: DaemonError.self) { try await daemon.catalog(reusing: catalog) }
    await #expect(throws: DaemonError.self) { try await daemon.catalog() }
}

@Test func `a session list validator must be one quoted value`() {
    let tag = #""12-002fc1""#
    #expect(SocketHTTP.condition(tag) == "If-None-Match: " + tag)
    for invalid in ["*", "W/" + tag, tag + "," + tag, "\"ok\r\nOther: value\"", "\"a,b\"", ""] {
        #expect(SocketHTTP.condition(invalid) == nil)
    }
}
