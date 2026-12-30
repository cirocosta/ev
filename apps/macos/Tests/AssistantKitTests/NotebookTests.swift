@testable import AssistantKit
import Foundation
import Testing

/// A real catalog shape plus one suspended command. The other assistant
/// has the same display name as the first one.
private actor CatalogHTTP: LocalTransport {
    let socket: String
    let client = "test"
    let primary = SampleChapter()
    let other = newID()
    let otherLife = newID()
    let profile = newID()
    var owner: DaemonInfo.Owner?
    private(set) var writes: [String] = []
    private var started: CheckedContinuation<Void, Never>?
    private var resume: CheckedContinuation<Data, Never>?

    init(root: URL) {
        socket = root.appending(path: "ev.sock").path
    }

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
        case ("GET", "/v1/sessions?top_level=true"):
            return Data(#"[{\#(primary.identity),"status":"idle"},{"id":"ignored","status":"idle"}]"#.utf8)
        case ("GET", "/v1/sessions/\(primary.id)"):
            return Data(#"{\#(primary.identity),"status":"idle"}"#.utf8)
        case ("GET", "/v1/assistants"):
            return profileCatalog(Data("""
            [{"config":{"id":"\(profile)","name":"ev","revision":"a","instructions":"","labels":[]},
              "current":{"id":"\(other)","incarnation":"\(otherLife)","status":"idle",
                         "assistant":{"chapter":1,"owner":"\(profile)"}}}]
            """.utf8))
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

@Test @MainActor func `launch restores the message for this chapter without issuing a command`() async throws {
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let script = CatalogHTTP(root: temp.directory)
    let store = Outbox(directory: temp.directory.appending(path: "assistant-outbox"))
    let input = try Submission(script.primary.view(), text: "Pending")
    let saved = SavedSend(input: input, takingControl: false)
    let foreign = try SavedSend(input: Submission(SampleChapter().view(), text: "Other"), takingControl: false)
    try await store.prepare(saved, retry: false)
    try await store.prepare(foreign, retry: false)
    let book = Notebook(daemon: Daemon(http: script))
    await book.refresh()
    await book.refresh()
    let draft = try #require(book.page?.draft)
    #expect(draft.pending == input)
    #expect(draft.text == "Pending")
    #expect(!draft.canRetry)
    #expect(!draft.needsControl)
    #expect(book.savedDrafts.count == 1)
    #expect(try await store.load(for: input.target.domain).messages == [saved])
    #expect(await script.writes.isEmpty)
}

@Test @MainActor func `two restored messages can share a chapter without replacing each other`() async throws {
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let script = CatalogHTTP(root: temp.directory)
    let store = Outbox(directory: temp.directory.appending(path: "assistant-outbox"))
    let view = try script.primary.view()
    for text in ["One", "Two"] {
        let saved = try SavedSend(input: Submission(view, text: text), takingControl: false)
        try await store.prepare(saved, retry: false)
    }
    let book = Notebook(daemon: Daemon(http: script))
    await book.refresh()
    let first = try #require(book.page?.draft)
    let other = try #require(book.savedDrafts.first { $0 !== first })
    #expect(Set(book.savedDrafts.map(\.text)) == ["One", "Two"])
    book.select(.named(script.profile))
    let local = try #require(book.page?.draft)
    local.text = "Unsent"
    try await book.reveal(other)
    #expect(book.selection == .primary)
    #expect(book.page?.draft === other)
    #expect(book.savedDrafts.count == 3)
    await other.edit(discard: true)
    #expect(book.savedDrafts.count == 2)
    #expect(try await store.load(for: view.target.domain).messages.map(\.input) == [first.pending])
    try await book.reveal(first)
    #expect(book.page?.draft === first)
    #expect(local.text == "Unsent")
    await script.replace()
    await book.refresh()
    #expect(book.suspended)
    #expect(book.savedDrafts.isEmpty)
    await #expect(throws: DaemonError.self) { try await book.reveal(first) }
    await book.refresh(acceptChange: true)
    #expect(book.savedDrafts.isEmpty)
    #expect(await script.writes.isEmpty)
}

@Test @MainActor func `switching assistants while a send is pending leaves the new draft alone`() async throws {
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let script = CatalogHTTP(root: temp.directory)
    let book = Notebook(daemon: Daemon(http: script))
    await book.refresh()
    let first = try #require(book.page?.draft)
    first.text = "First"
    let view = try script.primary.view()
    let send = Task { await first.send(view, via: book.daemon) }
    await script.waitForPost()
    let input = try #require(first.pending)
    let saved = Outbox(directory: temp.directory.appending(path: "assistant-outbox"))
    let stored = try await saved.load(for: input.target.domain)
    #expect(stored.messages == [SavedSend(input: input, takingControl: false)])
    #expect(input.target.conversation == .primary)
    book.select(.named(script.profile))
    let next = try #require(book.page?.draft)
    next.text = "Second"
    await next.send(view, via: book.daemon)
    await script.finish(input)
    await send.value
    #expect(try await saved.load(for: input.target.domain).messages.isEmpty)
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
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let script = CatalogHTTP(root: temp.directory)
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
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let sample = SampleChapter()
    let view = try sample.view()
    let script = ScriptedHTTP(on: view.target.domain, [
        .failure(.unavailable("connection lost")),
        .failure(.refused(status: 404, code: "not_found", reason: nil, message: "Not found")),
        .success(Data("{\(sample.identity),\"status\":\"idle\"}".utf8)),
        .failure(.refused(status: 409, code: "not_controller", reason: nil, message: "Controlled")),
    ])
    let client = Daemon(http: script)
    let first = Draft(target: view.target, outbox: temp.store)
    first.text = "Original"
    await first.send(view, via: client)
    let id = try #require(first.pending?.id)
    let saved = try #require(try await temp.store.load(for: sample.domain).messages.first)
    let draft = Draft(restoring: saved, outbox: temp.store)
    await draft.confirm(view, via: client)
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
    let original = try JSONSerialization.jsonObject(with: bodies[0]) as? NSDictionary
    let retry = try JSONSerialization.jsonObject(with: bodies[3]) as? NSDictionary
    #expect(original == retry)
    #expect(draft.notice?.contains("control") == true)
    #expect(try await temp.store.load(for: sample.domain).messages == [saved])
    await draft.edit()
    #expect(draft.pending == nil)
    #expect(draft.text == "Original")
    #expect(try await temp.store.load(for: sample.domain).messages.isEmpty)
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
        let temp = TemporaryOutbox()
        defer { withExtendedLifetime(temp) {} }
        let script = ScriptedHTTP(on: s.domain, [.failure(.unavailable("Lost")), .failure(missing), reply])
        let client = Daemon(http: script)
        let draft = Draft(target: view.target, outbox: temp.store)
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
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let sample = SampleChapter()
    let view = try sample.view()
    let script = ScriptedHTTP(on: view.target.domain, [
        .failure(.refused(status: 409, code: "not_controller", reason: nil, message: "Controlled")),
        .failure(.unavailable("connection lost")),
        .failure(.refused(status: 404, code: "not_found", reason: nil, message: "No receipt")),
    ])
    let client = Daemon(http: script)
    let first = Draft(target: view.target, outbox: temp.store)
    first.text = "Original"
    await first.send(view, via: client)
    #expect(first.needsControl)
    #expect(try await temp.store.load(for: view.target.domain).messages.isEmpty)
    let question = try sample.view([
        #"{"seq":2,"type":"turn.start","turn_start":{"id":"active"}}"#,
        #"{"seq":3,"type":"question","question":{"id":"q","questions":[{"question":"Which?"}]}}"#,
    ])
    await first.confirm(question, via: client)
    #expect(first.needsControl)
    #expect(await script.calls.count == 1)
    #expect(first.text == "Original")
    #expect(try await temp.store.load(for: view.target.domain).messages.isEmpty)
    await first.confirm(view, via: client)
    let saved = try #require(try await temp.store.load(for: view.target.domain).messages.first)
    #expect(saved.takingControl)
    let draft = Draft(restoring: saved, outbox: temp.store)
    await draft.check(via: client)
    await draft.confirm(view, via: client)
    #expect(await script.calls.count == 3)
    #expect(!draft.needsControl)
    #expect(!draft.canRetry)
    #expect(draft.pending != nil)
    #expect(draft.text == "Original")
}

@Test @MainActor func `do not send if the message cannot be saved`() async throws {
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    try Data("occupied".utf8).write(to: temp.directory)
    let view = try SampleChapter().view()
    let script = ScriptedHTTP(on: view.target.domain)
    let draft = Draft(target: view.target, outbox: temp.store)
    draft.text = "Keep this"
    await draft.send(view, via: Daemon(http: script))
    #expect(await script.calls.isEmpty)
    #expect(draft.text == "Keep this")
    #expect(draft.pending == nil)
    #expect(draft.notice?.contains("No request sent") == true)
}

@Test @MainActor func `a different launch settled the send before Retry`() async throws {
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let s = SampleChapter()
    let view = try s.view()
    let saved = try SavedSend(input: Submission(view, text: "Original"), takingControl: false)
    try await temp.store.prepare(saved, retry: false)
    let script = ScriptedHTTP(on: s.domain, [
        .failure(.refused(status: 404, code: "not_found", reason: nil, message: "No receipt")),
        .success(Data("{\(s.identity),\"status\":\"idle\"}".utf8)),
    ])
    let draft = Draft(restoring: saved, outbox: temp.store)
    let client = Daemon(http: script)
    await draft.check(via: client)
    #expect(draft.canRetry)
    try await temp.store.remove(saved)
    await draft.confirm(view, via: client)
    #expect(!draft.canRetry)
    #expect(draft.pending == saved.input)
    #expect(await script.calls.allSatisfy { $0.hasPrefix("GET") })
}

@Test @MainActor func `switching assistants while the first image uploads keeps its draft`() async throws {
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let script = CatalogHTTP(root: temp.directory)
    let book = Notebook(daemon: Daemon(http: script))
    await book.refresh()
    let original = try #require(book.page?.draft)
    original.attach([.screenshot(Data())], via: book.daemon)
    #expect(original.uploading)
    book.select(.named(script.profile))
    let other = try #require(book.page?.draft)
    #expect(other !== original)
    book.select(.primary)
    #expect(book.page?.draft === original)
    for _ in 0 ..< 100 where original.uploading {
        try await Task.sleep(for: .milliseconds(10))
    }
    #expect(!original.uploading)
    #expect(original.notice != nil)
    #expect(other.notice == nil)
    #expect(await script.writes.isEmpty)
}

@Test @MainActor func `a missing receipt does not promise a retry on a changed chapter`() async throws {
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let s = SampleChapter()
    let view = try s.view()
    let planning = try s.view([#"{"seq":2,"type":"planning","planning":{"enabled":true}}"#])
    try #require(planning.planning)
    let lineage = newID()
    var journal = try s.journal()
    let live = s.live.replacingOccurrences(of: s.log, with: lineage)
    let rebuilt = try #require(try journal.receive(lineage: lineage, bytes: s.line(s.start + "\n" + live)))
    let saved = try SavedSend(input: Submission(view, text: "Original"), takingControl: false)
    try await temp.store.prepare(saved, retry: false)
    let script = ScriptedHTTP(on: s.domain, [
        .failure(.refused(status: 404, code: "not_found", reason: nil, message: "No receipt")),
        .success(Data("{\(s.identity),\"status\":\"idle\"}".utf8)),
    ])
    let draft = Draft(restoring: saved, outbox: temp.store)
    let client = Daemon(http: script)
    await draft.check(via: client)
    #expect(draft.notice?.contains("Retry") == false)
    #expect(draft.restriction(in: rebuilt)?.contains("history changed") == true)
    #expect(draft.restriction(in: planning)?.contains("Plan mode") == true)
    #expect(draft.restriction(in: view) == nil)
    await draft.confirm(rebuilt, via: client)
    await draft.confirm(planning, via: client)
    #expect(draft.pending == saved.input)
    #expect(try await temp.store.load(for: s.domain).messages == [saved])
    #expect(await script.calls.allSatisfy { $0.hasPrefix("GET") })
}
