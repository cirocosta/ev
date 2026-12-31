@testable import AssistantKit
@testable import EvAssistant
import EvKit
import Foundation
import Testing

private let project = "/Volumes/My Project+1"

private func workspaceKey(_ sample: SampleChapter) throws -> WorkspaceKey {
    var journal = try sample.journal()
    let start = #"{"seq":1,"type":"session","session":{\#(sample.identity),"cwd":"\#(project)"}}"#
    let result = try journal.receive(lineage: sample.log, bytes: sample.line(start + "\n" + sample.live))
    let view = try #require(result)
    return WorkspaceKey(view)
}

@Test func `workspace references`() throws {
    let expected = FileReference("Sources/Cards.swift", lines: 18 ... 20)
    for value in [
        "./Sources/Cards.swift:18-20",
        "Sources/Cards.swift#L18-L20",
        project + "/Sources/Cards.swift:18–20",
    ] {
        #expect(FileReference.parse(value, root: project) == expected)
        let url = try #require(FileReference.url(value))
        #expect(FileReference.link(url, root: project) == expected)
    }
    let url = try #require(URL(string: "file:///Volumes/My%20Project+1/Sources/Cards.swift#L18-L20"))
    #expect(FileReference.link(url, root: project) == expected)
    #expect(FileReference.parse("file:21:3", root: project)?.location == "file:21")
    for path in ["src/v2", "notes:today.md", "章#L2.md", "part#12"] {
        #expect(FileReference.parse(path, root: project) == FileReference(path))
    }
    for value in [
        "src/../note", ".GiT/config", project + "-other/a", "a\\b", "/x", "/Volumes/x",
        "a\nbad", "a//b", "a:0", "a:10-1", "dir/.git/HEAD", "", "https://example.org/page",
    ] {
        #expect(FileReference.parse(value, root: project) == nil)
    }
    for url in ["file://elsewhere/info", "%2e%2e/other", "https://example.org/a.swift:4", "mailto:someone"] {
        #expect(try FileReference.link(#require(URL(string: url)), root: project) == nil)
    }
}

@Test func `workspace source links`() throws {
    let input = "See [A.swift](Sources/A.swift#L19), B.swift:4–7 and " +
        "[C.swift:4](https://example.com/C.swift:4). " +
        "Also \u{60}Sources/Foo Bar.swift\u{60}, test/C.swift#L2-L5 and https://example.org/skip.swift:8."
    let marked = try AttributedString(markdown: input)
    let result = SourceLinks.adding(to: marked)
    #expect(result.characters.elementsEqual(marked.characters))
    let links = result.runs.compactMap(\.link)
    #expect(links.compactMap { FileReference.link($0, root: project)?.location } == [
        "Sources/A.swift:19", "B.swift:4-7", "Sources/Foo Bar.swift", "test/C.swift:2-5",
    ])
    #expect(links.filter { $0.scheme == "https" } == marked.runs.compactMap(\.link).filter { $0.scheme == "https" })
    let plain = AttributedString("Café.swift:23:5 😀 and './lib/foo.rs:2'. At 12:35, wait.")
    let found = SourceLinks.adding(to: plain)
    #expect(found.runs.compactMap(\.link).compactMap { FileReference.link($0, root: project)?.location } == [
        "Café.swift:23", "lib/foo.rs:2",
    ])
}

@Test func `workspace ignores non files`() throws {
    let notes = "Progress \u{60}1/3\u{60}, \u{60}GET /v1/info\u{60}, \u{60}owner/repo\u{60}, at 127.0.0.1:8080. " +
        "Outside: ../x.swift:2. Invalid: x.swift:9-3. Read \u{60}src/Makefile\u{60}."
    let result = try SourceLinks.adding(to: AttributedString(markdown: notes))
    let links = result.runs.compactMap(\.link)
    #expect(links.count == 1)
    #expect(links.first.flatMap { FileReference.link($0, root: project)?.path } == "src/Makefile")
    #expect(!FileReference.valid("dir/line\u{2028}break"))
}

@Test func `workspace sent references keep spaces and whole filenames`() throws {
    let files = [
        FileReference("Sources/Foo Bar.swift", lines: 7 ... 7),
        FileReference("Other File.swift", lines: 3 ... 6),
        FileReference("Tests/Helper.txt"),
        FileReference("Sources/Plain.swift", lines: 1 ... 3),
        FileReference("Makefile", lines: 7 ... 7),
        FileReference("Cargo.lock"),
        FileReference(".gitignore"),
        FileReference("app/[id]/page.tsx", lines: 9 ... 9),
    ]
    let message = Submission.compose("Why here?", files)
    let result = SourceLinks.userMessage(message)
    let links = result.runs.compactMap(\.link).compactMap { FileReference.link($0, root: project) }
    #expect(links == files)
    let saved = try Submission(SampleChapter().view(), text: "Why here?", references: files)
    #expect(saved.text == message)
    #expect(saved.draftText == "Why here?")
    let single = Submission.compose("", [files[2]])
    let linksOnly = SourceLinks.userMessage(single).runs.compactMap(\.link)
    #expect(linksOnly.compactMap { FileReference.link($0, root: project) } == [files[2]])
}

@Test @MainActor func `workspace recovers the original draft without changing an earlier send`() throws {
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let view = try SampleChapter().view()
    let file = FileReference("Other File.swift", lines: 7 ... 9)
    let saved = try Submission(view, text: "Why?", references: [file])
    let encoded = try JSONEncoder().encode(saved)
    var prior = try #require(JSONSerialization.jsonObject(with: encoded) as? [String: Any])
    let oldText = "Why?\n\nOther File.swift:7-9"
    prior["text"] = oldText
    let restored = try JSONDecoder().decode(Submission.self, from: JSONSerialization.data(withJSONObject: prior))
    #expect(restored.text == oldText)
    #expect(restored.id == saved.id)
    #expect(restored.draftText == "Why?")
    let send = SavedSend(input: restored, takingControl: false)
    #expect(send.valid)
    let draft = Draft(restoring: send, outbox: temp.store)
    #expect(draft.restriction(in: view) == nil)
    draft.text = "Something else"
    #expect(draft.restriction(in: view) != nil)
}

@Test func `workspace keeps inline citations separate from generated file lines`() {
    let result = SourceLinks.userMessage("./foo.swift:7 and bar.swift:9")
    let paths = result.runs.compactMap(\.link).compactMap { FileReference.link($0, root: project)?.location }
    #expect(paths == ["foo.swift:7", "bar.swift:9"])
}

@Test @MainActor func `workspace draft recovery`() async throws {
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let sample = SampleChapter()
    let view = try sample.view()
    let file = FileReference("Sources/A.swift", lines: 18 ... 20)
    let draft = Draft(target: view.target, outbox: temp.store)
    #expect(draft.add(file))
    #expect(draft.hasContent)
    #expect(draft.message == "File: Sources/A.swift:18-20")
    draft.text = "Why here?\r"
    #expect(draft.add(file))
    #expect(draft.add(FileReference("Other.kt")))
    #expect(!draft.add(FileReference("../outside")))
    #expect(draft.references.count == 2)
    draft.remove(FileReference("Other.kt"))
    #expect(draft.message == "Why here?\r\n\nFile: Sources/A.swift:18-20")
    let script = ScriptedHTTP(on: sample.domain, [.failure(.unavailable("dropped"))])
    #expect(await script.calls.isEmpty)
    await draft.send(view, via: Daemon(http: script))
    let saved = try await temp.store.load(for: sample.domain)
    let send = try #require(saved.messages.first)
    let restored = Draft(restoring: send, outbox: temp.store)
    #expect(restored.text == draft.text)
    #expect(restored.references == [file])
    restored.remove(file)
    #expect(!restored.add(FileReference("other")))
    #expect(restored.restriction(in: view) == nil)
    let body = try #require(await script.bodies.first)
    let command = try #require(JSONSerialization.jsonObject(with: body) as? [String: Any])
    let input = try #require(command["input"] as? [String: Any])
    #expect(input["text"] as? String == draft.message)
    #expect(input["id"] as? String == restored.pending?.id)
    #expect(input["references"] == nil)
    await restored.edit(discard: true)
    #expect(!restored.hasContent)
    #expect(throws: DaemonError.self) {
        try Submission(view, text: String(repeating: "a", count: 1 << 20), references: [file])
    }
}

@Test func `workspace requires updated server`() async throws {
    let sample = SampleChapter()
    let key = try workspaceKey(sample)
    #expect(key.root == project)
    let script = ScriptedHTTP(on: sample.domain)
    let files = WorkspaceFiles(daemon: Daemon(http: script), key: key)
    await #expect(throws: DaemonError.self) { try await files.source("file.swift") }
    #expect(await script.calls.isEmpty)
}

private let workspaceSocket = ProcessInfo.processInfo.environment["EV_MAC_TEST_SOCKET"]

@Test(.enabled(if: workspaceSocket != nil))
func `workspace daemon round trip`() async throws {
    guard let workspaceSocket else { return }
    let directory = FileManager.default.temporaryDirectory.appending(path: "project + \(newID())")
    let local = directory.appending(path: "Sources")
    try FileManager.default.createDirectory(at: local, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: directory) }
    let name = "note #2+café&?.txt"
    let url = local.appending(path: name)
    try Data("Hello\n".utf8).write(to: url)
    let daemon = Daemon(socket: workspaceSocket)
    let host = try await daemon.host()
    let config = NewAssistant(name: "Workspace test", project: directory.path, instructions: "")
    _ = try await daemon.create(config, on: host.owner)
    let chapter = try await daemon.open(.named(config.id), on: host.owner)
    for try await update in daemon.follow(domain: host.owner, chapter: chapter) {
        guard case let .conversation(view) = update else { continue }
        let files = WorkspaceFiles(daemon: daemon, key: WorkspaceKey(view))
        let folder = try await files.directory("")
        #expect(folder.entries.contains { $0.name == "Sources" && $0.directory })
        let nested = try await files.directory("Sources")
        #expect(nested.entries.contains { $0.name == name && !$0.directory })
        _ = try await files.status("Sources")
        let path = "Sources/" + name
        #expect(try await files.paths().files.contains(path))
        #expect(try await files.changes().files.isEmpty)
        let source = try #require(try await files.source(path))
        #expect(source.content == "Hello\n")
        #expect(try await files.source(path, known: source.version) == nil)
        try Data("Second\n".utf8).write(to: url)
        #expect(try await files.source(path, known: source.version)?.content == "Second\n")
        try await recordedEdit(daemon, files: files, path: path)
        return
    }
    Issue.record("The server did not return an assistant chapter.")
}

private func recordedEdit(_ daemon: Daemon, files: WorkspaceFiles, path: String) async throws {
    let source = try #require(try await files.source(path))
    let saved = ["path": path, "content": "Third\nFourth\n", "version": source.version]
    let _: FileContent = try await daemon.read(
        files.key.target.path + "/file",
        method: "PUT",
        body: JSONEncoder().encode(saved),
    )
    let summary = try await files.changes()
    #expect(summary.files.count == 1)
    let item = try #require(summary.files.first)
    #expect(item.path == files.key.root + "/" + path)
    #expect(item.added == 2)
    #expect(item.removed == 1)
    #expect(item.net == nil)
    // use the spelling the journal recorded. macOS can return decomposed accents.
    let recorded = try #require(FileReference.relative(item.path, root: files.key.root))
    let record = try await files.change(recorded)
    let patch = try await SourceLines.patch(record)
    #expect(Array(patch.text.dropFirst()) == ["Second", "Third", "Fourth"])
    #expect(patch.number(1) == nil)
    #expect(patch.number(2) == 1)
    #expect(patch.number(3) == 2)
}
