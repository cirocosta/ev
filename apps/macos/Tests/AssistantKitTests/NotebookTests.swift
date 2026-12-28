@testable import AssistantKit
import Foundation
import Testing

/// A real catalog shape plus one suspended command. The other assistant
/// has the same display name as the first one.
private actor CatalogHTTP: LocalTransport {
    let socket = "fixture"
    let client = "test"
    let primary = SampleChapter()
    let other = newID()
    let otherLife = newID()
    let profile = newID()
    var owner: DaemonInfo.Owner?
    private(set) var writes: [String] = []
    private var started: CheckedContinuation<Void, Never>?
    private var resume: CheckedContinuation<Data, Never>?

    func replace() {
        owner = SampleChapter().domain
    }

    func waitForPost() async {
        if writes.isEmpty {
            await withCheckedContinuation { started = $0 }
        }
    }

    func finish(_ input: Submission) {
        let value = #"{"input":{"id":"\#(input.id)","seq":2},"seq":5,"lineage":"\#(input.lineage)"}"#
        resume?.resume(returning: Data(value.utf8))
        resume = nil
    }

    func request(_ path: String, method: String, body _: Data, consume _: SocketHTTP.Consumer?) async throws -> Data {
        if path == "/v1/info" {
            let host = ScriptedHTTP(on: owner ?? primary.domain)
            return try await host.request(path, method: method, body: Data(), consume: nil)
        }
        switch (method, path) {
        case ("GET", "/v1/sessions"):
            return Data(#"[{\#(primary.identity),"status":"idle"},{"id":"ignored","status":"idle"}]"#.utf8)
        case ("GET", "/v1/assistants"):
            return Data("""
            [{"config":{"id":"\(profile)","name":"ev","revision":"a","instructions":""},
              "current":{"id":"\(other)","incarnation":"\(otherLife)","status":"idle",
                         "assistant":{"chapter":1,"owner":"\(profile)"}}}]
            """.utf8)
        case ("POST", "/v1/sessions/\(primary.id)/commands"):
            writes.append(path)
            started?.resume()
            return await withCheckedContinuation { resume = $0 }
        default:
            Issue.record("unexpected request")
            throw DaemonError.invalid("Unexpected request.")
        }
    }
}

@Test @MainActor func `switching assistants while a send is pending leaves the new draft alone`() async throws {
    let script = CatalogHTTP()
    let book = Notebook(daemon: Daemon(http: script))
    await book.refresh()
    let first = try #require(book.page?.draft)
    first.text = "First"
    let view = try script.primary.view()
    let send = Task { await first.send(view, via: book.daemon) }
    await script.waitForPost()
    let input = try #require(first.pending)
    #expect(input.target.assistant == .primary)
    book.select(.named(script.profile))
    let next = try #require(book.page?.draft)
    next.text = "Second"
    await next.send(view, via: book.daemon)
    await script.finish(input)
    await send.value
    #expect(book.selection == .named(script.profile))
    #expect(next.text == "Second")
    #expect(first.text.isEmpty)
    #expect(next.pending == nil)
    #expect(await script.writes == ["/v1/sessions/\(script.primary.id)/commands"])
    book.select(.primary)
    #expect(book.page?.draft === first)
    book.select(.named(script.profile))
    #expect(book.page?.draft === next)
}

@Test @MainActor func `a changed account suspends the page and isolates its draft`() async throws {
    let script = CatalogHTTP()
    let book = Notebook(daemon: Daemon(http: script))
    await book.refresh()
    let old = try #require(book.page?.draft)
    old.text = "Private"
    await script.replace()
    await book.refresh()
    #expect(book.suspended)
    #expect(book.page == nil)
    await book.open()
    #expect(await script.writes.isEmpty)
    await book.refresh(acceptChange: true)
    let next = try #require(book.page?.draft)
    #expect(old.target.domain != next.target.domain)
    #expect(next.text.isEmpty)
    #expect(old.text == "Private")
}

@Test @MainActor func `an uncertain retry cannot become a takeover`() async throws {
    let sample = SampleChapter()
    let view = try sample.view()
    let script = ScriptedHTTP(on: view.target.domain, [
        .failure(.unavailable("connection lost")),
        .failure(.refused(status: 404, code: "not_found", reason: nil, message: "Not found")),
        .success(Data("{\(sample.identity),\"status\":\"idle\"}".utf8)),
        .failure(.refused(status: 409, code: "not_controller", reason: nil, message: "Controlled")),
    ])
    let client = Daemon(http: script)
    let draft = Draft(target: view.target)
    draft.text = "Original"
    await draft.send(view, via: client)
    let id = try #require(draft.pending?.id)
    await draft.send(view, via: client)
    #expect(await script.calls.count == 1)
    await draft.check(via: client)
    #expect(draft.canRetry)
    await draft.confirm(view, via: client)
    #expect(!draft.needsControl)
    #expect(!draft.canRetry)
    #expect(draft.pending?.id == id)
    #expect(draft.text == "Original")
    let bodies = await script.bodies
    try #require(bodies.count == 4)
    let first = try JSONSerialization.jsonObject(with: bodies[0]) as? NSDictionary
    let retry = try JSONSerialization.jsonObject(with: bodies[3]) as? NSDictionary
    #expect(first == retry)
    #expect(draft.notice?.contains("control") == true)
}

@Test @MainActor func `a missing receipt cannot authorize a retry in a missing or replaced chapter`() async throws {
    let s = SampleChapter()
    let view = try s.view()
    let missing = DaemonError.refused(status: 404, code: "not_found", reason: nil, message: "Not found")
    let chapter = "{\(s.identity),\"status\":\"idle\"}"
    let wrongOwner = chapter.replacingOccurrences(of: "\"chapter\":3", with: "\"chapter\":3,\"owner\":\"\(newID())\"")
    let replies: [Result<Data, DaemonError>] = [
        .failure(missing),
        .success(Data(chapter.replacingOccurrences(of: "idle", with: "closed").utf8)),
        .success(Data(chapter.replacingOccurrences(of: s.life, with: newID()).utf8)),
        .success(Data(wrongOwner.utf8)),
    ]
    for reply in replies {
        let script = ScriptedHTTP(on: s.domain, [.failure(.unavailable("Lost")), .failure(missing), reply])
        let client = Daemon(http: script)
        let draft = Draft(target: view.target)
        draft.text = "Preserve this"
        await draft.send(view, via: client)
        await draft.check(via: client)
        #expect(!draft.canRetry)
        #expect(draft.pending != nil)
        #expect(draft.text == "Preserve this")
        #expect(await script.calls.last == "GET \(view.target.path)")
    }
}

@Test @MainActor func `an uncertain transfer cannot be replayed or downgraded`() async throws {
    let view = try SampleChapter().view()
    let script = ScriptedHTTP(on: view.target.domain, [
        .failure(.refused(status: 409, code: "not_controller", reason: nil, message: "Controlled")),
        .failure(.unavailable("connection lost")),
        .failure(.refused(status: 404, code: "not_found", reason: nil, message: "No receipt")),
    ])
    let client = Daemon(http: script)
    let draft = Draft(target: view.target)
    draft.text = "Original"
    await draft.send(view, via: client)
    #expect(draft.needsControl)
    await draft.confirm(view, via: client)
    await draft.check(via: client)
    #expect(!draft.needsControl)
    #expect(!draft.canRetry)
    #expect(draft.pending != nil)
    #expect(draft.text == "Original")
}
