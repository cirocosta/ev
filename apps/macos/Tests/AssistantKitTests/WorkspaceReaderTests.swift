import AppKit
@testable import AssistantKit
@testable import EvAssistant
import Testing

@Test func `workspace source lines`() async throws {
    let source = try await SourceLines.file(
        "sample.swift",
        content: "let café = \"☕️\"\r\n\t// ok\n\nend",
        version: "one",
    )
    #expect(source.text.count == 4)
    #expect(source.text[0] == "let café = \"☕️\"")
    #expect(source.text.display(1) == "    // ok")
    #expect(source.text[2].isEmpty)
    #expect(source.text[3] == "end")
    #expect(source.text.copy(IndexSet(integersIn: 0 ... 1)) == "let café = \"☕️\"\r\n\t// ok")
    #expect(source.text.copy(IndexSet([0, 3])) == "let café = \"☕️\"\nend")
    #expect(source.styles[0]?.first?.tone == .keyword)
    #expect(source.styles[1]?.first?.tone == .comment)
    #expect(source.selection(IndexSet([0, 2])) == nil)
    #expect(source.selection(IndexSet([0, 1])) == 1 ... 2)
    #expect(source.row(0) == nil)
    #expect(source.row(5) == nil)
    let empty = try await SourceLines.file("blank", content: "", version: "two")
    #expect(empty.text.count == 1)
    #expect(empty.text.first == "")
    let final = try await SourceLines.file("lines", content: "test\n\n", version: "v")
    #expect(Array(final.text) == ["test", ""])
}

@Test func `workspace line clipping`() async throws {
    let prefix = String(repeating: "x", count: SourceLines.displayLimit - 1)
    let line = prefix + "🖥️" + String(repeating: "x", count: 120)
    let source = try await SourceLines.file("sample.swift", content: line + "\n", version: "v")
    #expect(source.text.display(0) == prefix + "…")
    #expect(source.text.copy(IndexSet(integer: 0)) == line)
    #expect(source.notice != nil)
    #expect(source.styles.isEmpty)
    let words = "alpha beta gamma delta\n" + String(repeating: "👩🏽‍💻ab界 ", count: 20)
    let wrapped = try await SourceLines.file("wrap", content: words, version: "v")
    #expect(wrapped.wraps(0, columns: 80).isEmpty)
    #expect(wrapped.wraps(0, columns: 12).first == 11)
    let breaks = wrapped.wraps(1, columns: 9)
    let all = wrapped.text[1]
    let offsets = Set(all.indices.map { $0.utf16Offset(in: all) })
    #expect(!breaks.isEmpty)
    #expect(breaks.allSatisfy(offsets.contains))
}

@Test func `workspace patch line numbers`() async throws {
    let change = RecordedChange(
        path: "sample.swift", created: false, added: 2, removed: 1, note: nil,
        net: .init(more: 5, hunks: [
            .init(
                oldStart: 2,
                newStart: 2,
                oldLines: 2,
                newLines: 2,
                section: "code",
                lines: [" begin", "-old", "+new"],
            ),
            .init(oldStart: 14, newStart: 14, oldLines: 0, newLines: 1, section: nil, lines: ["+newer"]),
        ]),
    )
    let diff = try await SourceLines.patch(change)
    #expect(diff.text[0] == "@@ -2,2 +2,2 @@ code")
    #expect(diff.text[2] == "old")
    #expect(diff.marks[2].prefix == "−")
    #expect(diff.marks[2].before == 3)
    #expect(diff.number(2) == nil)
    #expect(diff.marks[3].prefix == "+")
    #expect(diff.number(3) == 3)
    #expect(diff.row(14) == 5)
    #expect(diff.notice?.contains("5") == true)
    #expect(diff.selection(IndexSet([1, 2, 3])) == 2 ... 3)
    #expect(diff.selection(IndexSet([2])) == nil)
    #expect(diff.selection(IndexSet([3, 4, 5])) == nil)
    let unavailable = RecordedChange(
        path: "deleted", created: false, added: nil, removed: nil, note: "Deleted", net: nil,
    )
    let noDiff = try await SourceLines.patch(unavailable)
    #expect(noDiff.text.isEmpty)
    #expect(noDiff.notice == "Deleted")
}

@Test func `workspace quick open`() async throws {
    let files = [
        "Tests/HighlightFoo.swift",
        "Tests/Foo.swift",
        "src/foo.swift",
        "Foo.swift.bak",
        "../Foo.swift",
        ".git/Foo.swift",
        "/other/Foo.swift",
    ]
    let index = WorkspacePaths(files: files, truncated: false)
    let found = try await FileMatches.find(" Foo.swift:3-8 ", in: index, root: "/root")
    #expect(found.files.map(\.location) == [
        "Tests/Foo.swift:3-8", "src/foo.swift:3-8", "Foo.swift.bak:3-8", "Tests/HighlightFoo.swift:3-8",
    ])
    #expect(!found.more)
    let scoped = try await FileMatches.find("/root/src/foo.swift#L14", in: index, root: "/root")
    #expect(scoped.files == [FileReference("src/foo.swift", lines: 14 ... 14)])
    let large = WorkspacePaths(files: (0 ..< 50000).map { "dir/file\($0).swift" }, truncated: false)
    let capped = try await FileMatches.find("", in: large, root: "/root")
    #expect(capped.files.count == 100)
    #expect(capped.more)
    let task = Task { try await FileMatches.find("x", in: large, root: "/root") }
    task.cancel()
    await #expect(throws: CancellationError.self) { try await task.value }
}

@Test func `workspace quick open prefers the full path beyond the row cap`() async throws {
    let nested = (0 ..< 120).map { "A\($0)/README.md" }
    let index = WorkspacePaths(files: nested + ["Readme.md", "README.md"], truncated: false)
    for query in ["/root/README.md:7", "./README.md:7", "README.md#L7"] {
        let result = try await FileMatches.find(query, in: index, root: "/root")
        #expect(result.files.first == FileReference("README.md", lines: 7 ... 7))
        #expect(result.files.count == 100)
        #expect(result.more)
    }
}

@MainActor @Test func `workspace reader keeps position`() async throws {
    let line = String(repeating: "abc def ghi ", count: 6) + "\n"
    let file = try await SourceLines.file("test.txt", content: String(repeating: line, count: 1200), version: "1")
    let scroll = SourceScroll(frame: NSRect(x: 0, y: 0, width: 480, height: 310))
    let window = NSWindow(contentRect: scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
    defer { window.contentView = nil }
    window.contentView = scroll
    let place = ReadingPlace()
    place.reveal(501 ... 504)
    scroll.apply(file, at: place, wrap: true, jump: place.jump)
    scroll.layoutSubtreeIfNeeded()
    let table = try #require(scroll.documentView as? NSTableView)
    table.layoutSubtreeIfNeeded()
    #expect(table.numberOfRows == 1200)
    #expect(table.selectedRowIndexes == IndexSet(integersIn: 500 ... 503))
    #expect(table.rows(in: table.visibleRect).contains(500))
    table.selectRowIndexes(IndexSet(integersIn: 502 ... 505), byExtendingSelection: false)
    #expect(place.selection == 503 ... 506)
    scroll.contentView.scroll(to: NSPoint(x: 0, y: table.rect(ofRow: 321).minY + 6))
    let anchor = try #require(place.top)
    #expect(anchor.row == 321)
    scroll.apply(file, at: place, wrap: false, jump: place.jump)
    #expect(abs(scroll.contentView.bounds.origin.y - table.rect(ofRow: 321).minY - 6) < 1)
    let edited = try await SourceLines.file("test.txt", content: String(repeating: line, count: 1300), version: "2")
    scroll.apply(edited, at: place, wrap: true, jump: place.jump)
    #expect(abs(scroll.contentView.bounds.origin.y - table.rect(ofRow: 321).minY - 6) < 1)
    #expect(table.selectedRowIndexes == IndexSet(integersIn: 502 ... 505))
    let next = ReadingPlace()
    next.reveal(711 ... 712)
    scroll.apply(edited, at: next, wrap: true, jump: next.jump)
    #expect(table.rows(in: table.visibleRect).contains(710))
    scroll.apply(file, at: place, wrap: true, jump: place.jump)
    #expect(table.rows(in: table.visibleRect).location == 321)
    let shorter = try await SourceLines.file("test.txt", content: "a\nb\nc", version: "3")
    scroll.apply(shorter, at: place, wrap: true, jump: place.jump)
    #expect(table.selectedRowIndexes.isEmpty)
    #expect(table.rows(in: table.visibleRect).contains(0))
}

@MainActor @Test func `workspace shows a citation after wrapped lines`() async throws {
    let intro = String(repeating: String(repeating: "long text ", count: 22) + "\n", count: 12)
    let content = intro + "target\n" + String(repeating: "end\n", count: 100)
    let file = try await SourceLines.file("example.txt", content: content, version: "v")
    let scroll = SourceScroll(frame: NSRect(x: 0, y: 0, width: 380, height: 250))
    let window = NSWindow(contentRect: scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
    defer { window.contentView = nil }
    window.contentView = scroll
    let place = ReadingPlace()
    place.reveal(13 ... 14)
    scroll.apply(file, at: place, wrap: true, jump: place.jump)
    scroll.layoutSubtreeIfNeeded()
    let table = try #require(scroll.documentView as? NSTableView)
    table.layoutSubtreeIfNeeded()
    #expect(table.visibleRect.contains(table.rect(ofRow: 12)))
    #expect(table.visibleRect.contains(table.rect(ofRow: 13)))
}

@Test func `workspace warns about shortened hunk lines`() async throws {
    let payload = String(repeating: "a", count: 999)
    let change = RecordedChange(
        path: "data.json", created: false, added: 1, removed: 1, note: nil,
        net: .init(more: 0, hunks: [
            .init(
                oldStart: 1,
                newStart: 1,
                oldLines: 1,
                newLines: 1,
                section: nil,
                lines: ["-" + payload, "+" + payload],
            ),
        ]),
    )
    let diff = try await SourceLines.patch(change)
    #expect(diff.text[1] == diff.text[2])
    #expect(diff.notice?.contains("999") == true)
}
