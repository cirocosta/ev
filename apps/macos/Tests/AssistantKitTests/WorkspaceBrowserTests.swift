import AppKit
@testable import AssistantKit
@testable import EvAssistant
import EvKit
import SwiftUI
import Testing

/// Use an actual Page stream and record each chapter-bound request.
@MainActor private final class WorkspaceHTTP: LocalTransport {
    let client = "test"
    let socket: String
    let sample = SampleChapter()
    var changedOwner = false
    var version = "first"
    var content = "one\ntwo\nthree\n"
    var requests = [String]()
    var statuses = [String]()
    var opened = [String]()
    var missing = false

    init(_ directory: URL) {
        socket = directory.appending(path: "unused.sock").path
    }

    func request(_ path: String, method: String, body _: Data, consume: SocketHTTP.Consumer?) async throws -> Data {
        let s = sample
        if let consume {
            let start = #"{"seq":1,"type":"session","session":{\#(s.identity),"cwd":"/Root"}}"#
            try consume(s.log, s.line(start + "\n" + s.live))
            try await Task.sleep(for: .seconds(20))
            throw DaemonError.unavailable("stream closed")
        }
        guard method == "GET" else { throw DaemonError.invalid("Unexpected write.") }
        switch path {
        case "/v1/info":
            let account = changedOwner ? newID() : s.domain.account
            let info = """
            {"api":\(evAPIVersion),"build":"test",
             "capabilities":["assistant-v1","session-inputs-v3","session-labels-v2","workspace-preview-v1"],
             "owner_domain":{"server_id":"\(s.domain.server)","account_id":"\(account)"}}
            """
            return Data(info.utf8)
        case "/v1/sessions?top_level=true": return Data(#"[{\#(s.identity),"status":"idle"}]"#.utf8)
        case "/v1/assistants": return profileCatalog()
        default: return try lookup(path)
        }
    }

    private func lookup(_ path: String) throws -> Data {
        requests.append(path)
        let route = try #require(URLComponents(string: path))
        let args = Dictionary(uniqueKeysWithValues: (route.queryItems ?? []).map { ($0.name, $0.value ?? "") })
        #expect(args["expected_incarnation"] == sample.life)
        #expect(args["expected_root"] == "/Root")
        let name = args["path"] ?? ""
        switch route.path {
        case "/v1/sessions/\(sample.id)/document/file":
            if missing {
                throw DaemonError.invalid("Not a file.")
            }
            if args["known_version"] == version {
                return Data("null".utf8)
            }
            return try JSONEncoder().encode(["path": name, "version": version, "content": content])
        case "/v1/sessions/\(sample.id)/changes":
            #expect(args["view"] == "summary")
            let files = [
                ["path": "/Root/Sources/File.swift", "created": false],
                ["path": "/Other/secret", "created": true],
            ]
            return try JSONSerialization.data(withJSONObject: ["files": files, "outside": 1])
        case "/v1/sessions/\(sample.id)/files":
            return try directory(name)
        case "/v1/sessions/\(sample.id)/files/status":
            statuses.append(name)
            return try JSONSerialization.data(withJSONObject: ["path": name, "entries": ["File.swift": "M"]])
        default:
            throw DaemonError.invalid("Unexpected path \(path)")
        }
    }

    private func directory(_ path: String) throws -> Data {
        opened.append(path)
        var entries: [[String: Any]] = []
        if path.isEmpty {
            entries = (0 ..< 90).map { ["name": "Folder\($0)", "directory": true] }
            entries.append(["name": "Sources", "directory": true])
        } else if !missing {
            entries = [["name": "File.swift", "directory": false]]
        }
        return try JSONSerialization.data(withJSONObject: [
            "path": path, "truncated": false, "entries": entries, "git_deferred": !path.isEmpty,
        ])
    }
}

@MainActor private func withBrowser(
    _ test: @MainActor (WorkspaceHTTP, Workspace, WorkspaceBrowser) async throws -> Void,
) async throws {
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let http = WorkspaceHTTP(temp.directory)
    let book = Notebook(daemon: Daemon(http: http))
    await book.refresh()
    let page = try #require(book.page)
    let reading = Task { await page.read(from: book.daemon) }
    defer { reading.cancel() }
    let limit = ContinuousClock.now + .seconds(3)
    while !page.connected, page.failure == nil, ContinuousClock.now < limit {
        try await Task.sleep(for: .milliseconds(5))
    }
    try #require(page.connected)
    let workspace = Workspace()
    workspace.attach(book)
    try await test(http, workspace, #require(workspace.browser))
}

@Test @MainActor func `workspace stays on its chapter`() async throws {
    try await withBrowser { http, workspace, browser in
        let key = browser.files.key
        let file = FileReference("Sources/File.swift", lines: 2 ... 3)
        let other = try SampleChapter().view()
        workspace.preview(file, for: WorkspaceKey(other))
        #expect(browser.mode == .chat)
        #expect(browser.document == nil)
        let url = try #require(FileReference.url(file.location))
        #expect(workspace.open(url, for: key))
        #expect(browser.mode == .peek)
        let document = try #require(browser.document)
        await document.read(from: browser.files)
        #expect(document.reference == file)
        browser.browse()
        #expect(browser.document === document)
        #expect(browser.expanded == ["", "Sources"])
        let draft = browser.page.draft
        draft.text = "explain"
        browser.mode = .detached
        browser.ask()
        #expect(browser.mode == .detached)
        #expect(draft.text == "explain")
        #expect(draft.references == [file])
        #expect(draft.pending == nil)
        workspace.preview(FileReference("Other.txt"), for: key)
        #expect(workspace.raise == 1)
        #expect(http.requests.count == 1)
        browser.book.reload()
        #expect(!browser.canAsk)
        #expect(!workspace.open(url, for: key))
        workspace.attach(browser.book)
        #expect(workspace.browser == nil)
        #expect(browser.mode == .chat)
        #expect(browser.book.page?.draft === draft)
    }
}

@Test func `reading a position leaves its age alone and clearing it frees its slot`() {
    var history = ReadingHistory<String, Int>(limit: 2)
    history["first"] = 1
    history["second"] = 2
    #expect(history["first"] == 1)
    history["third"] = 3
    #expect(history["first"] == nil)
    history["third"] = nil
    history["fourth"] = 4
    #expect(history["second"] == 2)
    history.clear()
    #expect(history["second"] == nil)
    #expect(history["fourth"] == nil)
}

@Test @MainActor func `workspace keeps recently reopened files when the history fills`() async throws {
    try await withBrowser { _, _, browser in
        @MainActor func open(_ index: Int, diff: Bool = false) throws -> ReadingPlace {
            browser.open(FileReference("File\(index).swift"), diff: diff)
            return try #require(browser.document?.place)
        }

        let places = try (0 ..< 40).map { try open($0) }
        #expect(try open(0) === places[0])
        for index in 40 ..< 48 {
            _ = try open(index)
        }
        // Revisiting 0 moved it behind 39. Only 1 through 8 should be gone.
        for index in [0] + Array(9 ..< 40) {
            #expect(try open(index) === places[index])
        }
        #expect(try open(1) !== places[1])
        let diff = try open(0, diff: true)
        #expect(diff !== places[0])
        #expect(try open(0) === places[0])
        #expect(try open(0, diff: true) === diff)
    }
}

@Test @MainActor func `workspace checks versions before reuse`() async throws {
    try await withBrowser { http, _, browser in
        let file = FileReference("Source.swift", lines: 1 ... 2)
        browser.peek(file)
        let doc = try #require(browser.document)
        await doc.read(from: browser.files)
        let first = try #require(doc.source)
        #expect(first.version == "first")
        browser.choose(FileReference("Other"), in: .files)
        browser.choose(FileReference(file.path), in: .files)
        let reopened = try #require(browser.document)
        #expect(reopened.place === doc.place)
        #expect(reopened.source == nil)
        await reopened.read(from: browser.files)
        #expect(http.requests.last?.contains("known_version=first") == true)
        #expect(reopened.source === first)
        #expect(reopened.reference == file)
        http.version = "next"
        await reopened.read(from: browser.files)
        #expect(reopened.source?.version == "next")
        browser.peek(FileReference(file.path, lines: 3 ... 12))
        let missing = try #require(browser.document)
        await missing.read(from: browser.files)
        #expect(missing.unavailableLines)
        #expect(missing.reference.lines == nil)
        browser.peek(FileReference(file.path, lines: 1 ... 1))
        let available = try #require(browser.document)
        await available.read(from: browser.files)
        #expect(!available.unavailableLines)
        http.changedOwner = true
        browser.choose(FileReference("Other"), in: .files)
        browser.choose(FileReference(file.path), in: .files)
        let blocked = try #require(browser.document)
        await blocked.read(from: browser.files)
        #expect(blocked.source == nil)
        #expect(blocked.error != nil)
        #expect(http.requests.count == 5)
    }
}

@Test @MainActor func `workspace changes stay in scope`() async throws {
    try await withBrowser { _, workspace, browser in
        workspace.review(browser.files.key)
        await browser.review()
        #expect(browser.pane == .changes)
        let summary = try #require(browser.changes)
        #expect(summary.edits.map(\.path) == ["Sources/File.swift"])
        #expect(summary.outside == 2)
        #expect(summary.totals == nil)
        let matched = try await summary.filtered(by: "SOURCES")
        #expect(matched.edits.count == 1)
        let hidden = try await summary.filtered(by: "other")
        #expect(hidden.edits.isEmpty)
        #expect(hidden.outside == 2)
        let diff = try #require(browser.document)
        #expect(diff.id.diff)
        diff.place.selection = 2 ... 3
        browser.switchTo(.files)
        let source = try #require(browser.document)
        #expect(!source.id.diff)
        #expect(source.reference == diff.reference)
        #expect(source.place !== diff.place)
    }
}

@Test @MainActor func `workspace reveals only ancestors`() async throws {
    try await withBrowser { http, _, browser in
        let scroll = FileTree(frame: NSRect(x: 0, y: 0, width: 224, height: 420))
        let window = NSWindow(contentRect: scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
        defer {
            scroll.disconnect()
            window.contentView = nil
        }
        window.contentView = scroll
        let outline = try #require(scroll.documentView as? NSOutlineView)
        let file = FileReference("Sources/File.swift")
        browser.choose(file, in: .files)
        scroll.update(FileOutline(browser: browser, revision: 0, reveal: browser.revealRevision, selected: file.path))
        let limit = ContinuousClock.now + .seconds(3)
        while http.statuses.isEmpty, ContinuousClock.now < limit {
            try await Task.sleep(for: .milliseconds(5))
        }
        scroll.layoutSubtreeIfNeeded()
        outline.layoutSubtreeIfNeeded()
        #expect(http.opened == ["", "Sources"])
        #expect(http.statuses == ["Sources"])
        #expect(outline.selectedRow == 92)
        #expect(outline.rows(in: outline.visibleRect).contains(92))
        let absent = FileReference("absent.swift")
        browser.choose(absent, in: .files)
        scroll.update(FileOutline(browser: browser, revision: 0, reveal: browser.revealRevision, selected: absent.path))
        #expect(outline.selectedRow == -1)
    }
}

@Test @MainActor func `workspace rechecks a link after the file grows`() async throws {
    try await withBrowser { http, _, browser in
        browser.peek(FileReference("Source.swift", lines: 3 ... 3))
        let first = try #require(browser.document)
        await first.read(from: browser.files)
        browser.showChat()
        http.version = "second"
        http.content += "four\n"
        let newLine = FileReference("Source.swift", lines: 4 ... 4)
        browser.peek(newLine)
        let current = try #require(browser.document)
        await current.read(from: browser.files)
        #expect(current.reference == newLine)
        #expect(!current.unavailableLines)
        #expect(current.source?.text.last == "four")
    }
}

@MainActor private func find<T: NSView>(_ type: T.Type, in view: NSView) -> T? {
    if let match = view as? T {
        return match
    }
    return view.subviews.lazy.compactMap { find(type, in: $0) }.first
}

@MainActor private func hostWindow(_ host: NSView) -> NSWindow {
    let window = NSWindow(
        contentRect: NSRect(x: 0, y: 0, width: 780, height: 640),
        styleMask: .borderless,
        backing: .buffered,
        defer: false,
    )
    window.contentView = host
    window.displayIfNeeded()
    return window
}

@Test @MainActor func `workspace does not interrupt dictation`() async throws {
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let http = WorkspaceHTTP(temp.directory)
    let book = Notebook(daemon: Daemon(http: http))
    await book.refresh()
    let page = try #require(book.page)
    let workspace = Workspace()
    let speech = Recognition()
    let voice = VoiceController(allow: { true }, make: { _ in speech })
    let home = Home(
        book: book,
        editor: .constant(nil),
        sidebar: .constant(false),
        tasks: .constant(false),
        workspace: workspace,
    )
    .environment(voice).environment(\.scenePhase, .inactive)
    let host = NSHostingView(rootView: home)
    host.sizingOptions = []
    let window = hostWindow(host)
    defer {
        voice.leave()
        window.contentView = nil
    }
    try await waitForAudio { page.connected && workspace.browser != nil }
    host.layoutSubtreeIfNeeded()
    let insertion = DraftInsertion()
    let field = try #require(find(DraftText.self, in: host))
    insertion.field = field
    voice.dictate(.init(
        page: page.id, draft: page.draft, link: CallFixture(), check: {},
        insert: { insertion.insert($0, into: page.draft.text) }, valid: { true }, foreground: { true },
    ))
    try await waitForAudio { voice.stage == .recording }
    let result = try #require(speech.updates.first)
    host.layoutSubtreeIfNeeded()
    let composerMeter = try #require(find(VoiceMeter.Meter.self, in: host))
    workspace.browser?.browse()
    #expect(workspace.browsing)
    // The workspace must present its own recording bar and retire the
    // one hidden by the overlay, without unmounting the draft field.
    try await waitForAudio {
        host.layoutSubtreeIfNeeded()
        return composerMeter.window == nil && find(VoiceMeter.Meter.self, in: host)?.window === window
    }
    #expect(field.window === window)
    voice.finishDictating()
    result("a recorded draft", true, nil)
    #expect(page.draft.text == "a recorded draft")
    #expect(page.draft.pending == nil)
}
