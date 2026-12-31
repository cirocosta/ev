import AppKit
@testable import AssistantKit
@testable import EvAssistant
import EvKit
import SwiftUI
import Testing

/// A native conversation displaying only immutable synthetic rows.
@MainActor private final class AttachmentReader {
    let scroll = MessageScroll(frame: NSRect(x: 0, y: 0, width: 900, height: 620))
    let table: NSTableView
    let window: NSWindow
    private let sample = SampleChapter()
    private let temp = TemporaryOutbox()
    private let target: Target
    private let book: Notebook
    private let page: Page

    init() throws {
        let chapter = try sample.chapter()
        target = Target(domain: sample.domain, chapter: chapter)
        book = Notebook(daemon: Daemon(socket: temp.directory.appending(path: "unused.sock").path))
        page = Page(chapter: chapter, draft: Draft(target: target, outbox: temp.store))
        scroll.configure()
        table = try #require(scroll.documentView as? NSTableView)
        window = NSWindow(contentRect: scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
        window.contentView = scroll
    }

    @discardableResult
    func replace(_ text: String, count: Int = 1, id: String, retaining prefix: ArraySlice<ChatRow> = []) -> Timeline {
        var rows = Array(prefix)
        for index in rows.count ..< count {
            ChatRow.append(
                FeedItem(id: "\(id)-\(index)", seq: UInt64(index + 1), time: "", kind: .assistant(text)),
                index: index,
                to: &rows,
            )
        }
        let snapshot = Conversation(
            target: target, lineage: sample.log, cursor: UInt64(count), rows: rows,
            voiceKeys: [:].keys, endedRooms: [:].keys,
            reply: nil, question: nil, cards: [], turn: nil, endedTurns: 0,
            settings: ModelSelection(choice: ModelChoice(provider: "codex", model: ""), effort: ""), activity: "",
            controller: "", planning: false, waiting: 0, children: [], hasUnfinishedChildren: false, reports: [:],
            goal: nil, checklist: nil, closed: false,
        )
        let timeline = Timeline(
            view: snapshot, book: book, page: page, selection: .constant(nil), following: .constant(false),
        )
        scroll.apply(timeline)
        return timeline
    }

    func settle() {
        scroll.layoutSubtreeIfNeeded()
        table.layoutSubtreeIfNeeded()
        window.displayIfNeeded()
    }

    func show(_ row: Int) {
        scroll.contentView.scroll(to: CGPoint(x: 0, y: table.rect(ofRow: row).minY))
        scroll.reflectScrolledClipView(scroll.contentView)
        NotificationCenter.default.post(name: NSScrollView.didLiveScrollNotification, object: scroll)
        settle()
    }

    func check(_ row: Int, host: NSView) {
        let height = table.rect(ofRow: row).height
        #expect(height == ceil(host.fittingSize.height))
        for _ in 0 ..< 10 {
            scroll.needsLayout = true
            settle()
            #expect(table.view(atColumn: 0, row: row, makeIfNecessary: false) === host)
            #expect(table.rect(ofRow: row).height == height)
        }
        #expect(!scroll.needsLayout)
        #expect(!table.needsLayout)
    }
}

@MainActor @Test(arguments: [2, 302])
func `replacing a suffix keeps the anchor and untouched selection`(first: Int) async throws {
    let reader = try AttachmentReader()
    defer { reader.window.contentView = nil }
    let count = 12000
    let old = reader.replace("Keep this selection.", count: count, id: "old")
    reader.settle()
    let anchor = 300
    reader.show(0)
    let firstHost = try reader.visible(0)
    try await reader.evict(firstHost, showing: anchor)
    let clip = reader.scroll.contentView
    let table = reader.table
    clip.scroll(to: CGPoint(x: 0, y: table.rect(ofRow: anchor).minY + 4))
    reader.scroll.reflectScrolledClipView(clip)
    reader.settle()
    let original = try reader.visible(anchor)
    let changed = try reader.visible(anchor + 2)
    let field = try #require(selectableText(original))
    let checkSelection = first > anchor ? try field.select("this") : nil
    let text = String(repeating: "A replacement with a different height. ", count: 6)
    reader.replace(text, count: count, id: "new", retaining: old.view.rows.prefix(first))
    #expect(abs(clip.bounds.minY - table.rect(ofRow: anchor).minY - 4) <= 0.5)
    reader.settle()
    #expect(table.numberOfRows == count)
    #expect(abs(clip.bounds.minY - table.rect(ofRow: anchor).minY - 4) <= 0.5)
    let current = try reader.visible(anchor)
    if let checkSelection {
        #expect(current === original)
        try checkSelection()
    } else {
        #expect(current !== original)
        #expect(selectableText(current, containing: "replacement") != nil)
    }
    let replacement = try reader.visible(anchor + 2)
    #expect(replacement !== changed)
    #expect(selectableText(replacement, containing: "replacement") != nil)
    reader.check(anchor + 2, host: replacement)
    reader.show(700)
    let later = try reader.visible(700)
    #expect(selectableText(later, containing: "replacement") != nil)
    reader.check(700, host: later)
}

@MainActor @Test func `prepared row heights settle on first visit and stay idle`() throws {
    let reader = try AttachmentReader()
    defer { reader.window.contentView = nil }
    let text = """
    A paragraph with **bold** text and a [link](https://example.com).

    ```swift
    let first = 1
    let second = 2
    ```

    | A | B | C |
    | --- | --- | --- |
    | one | two | three |
    | four | five | six |

    > A quote.

    - Item one
    - Item two
    """
    reader.replace(text, count: 15, id: "row")
    reader.settle()
    // First visit and subsequent offscreen materialization, without resizing.
    for row in [0, 30, 60, 0] {
        reader.show(row)
        let code = row + 1
        let host = try #require(reader.table.view(atColumn: 0, row: code, makeIfNecessary: true))
        try #require(host.window === reader.window)
        reader.check(code, host: host)
    }
}

@MainActor @Test func `prepared heights settle when the same window is reattached`() throws {
    let reader = try AttachmentReader()
    defer { reader.window.contentView = nil }
    let text = "A paragraph.\n\n```swift\nlet first = 1\nlet second = 2\n```\n\nLast paragraph."
    reader.replace(text, id: "first")
    reader.settle()
    weak var old = reader.table.view(atColumn: 0, row: 1, makeIfNecessary: true)
    // The same width, scale and appearance remain known while detached.
    reader.window.contentView = nil
    try #require(reader.scroll.window == nil)
    autoreleasepool {
        reader.replace(text, id: "second")
        reader.scroll.layoutSubtreeIfNeeded()
        reader.table.layoutSubtreeIfNeeded()
    }
    let detached = try #require(reader.table.view(atColumn: 0, row: 1, makeIfNecessary: true))
    try #require(detached.window == nil)
    try #require(detached !== old)
    old = nil
    reader.window.contentView = reader.scroll
    reader.window.displayIfNeeded()
    reader.settle()
    let attached = try #require(reader.table.view(atColumn: 0, row: 1, makeIfNecessary: true))
    try #require(attached.window === reader.window)
    try #require(attached === detached)
    reader.check(1, host: attached)
}

private extension AttachmentReader {
    func visible(_ row: Int) throws -> NSView {
        let host = try #require(table.view(atColumn: 0, row: row, makeIfNecessary: false))
        try #require(host.window === window)
        return host
    }

    func evict(_ host: NSView, showing row: Int) async throws {
        show(row)
        try await waitForEviction(of: host)
    }
}

@MainActor func waitForEviction(of host: NSView) async throws {
    // AppKit removes offscreen views on a later run loop pass.
    for _ in 0 ..< 100 {
        if host.window == nil {
            return
        }
        try await Task.sleep(for: .milliseconds(10))
    }
    try #require(host.window == nil)
}

@MainActor @Test func `a short reversal brings back the same text view`() async throws {
    let reader = try AttachmentReader()
    defer { reader.window.contentView = nil }
    reader.replace("A paragraph with **bold** text.", count: 64, id: "row")
    reader.settle()
    reader.show(10)
    let first = try reader.visible(10)
    try await reader.evict(first, showing: 13)
    reader.show(10)
    let back = try reader.visible(10)
    let reused = back === first
    try #require(reused)
    reader.check(10, host: back)

    try await reader.evict(first, showing: 44)
    reader.show(10)
    let far = try reader.visible(10)
    #expect(far !== first)
    reader.check(10, host: far)
}

@MainActor @Test(arguments: [
    "```swift\nlet answer = 42\n```",
    "| Left | Right |\n| --- | --- |\n| A | B |",
    String(repeating: "- A list item.\n", count: 17),
])
func `a returning view with controls or a large list starts fresh`(_ text: String) async throws {
    let reader = try AttachmentReader()
    defer { reader.window.contentView = nil }
    reader.replace(text, count: 32, id: "row")
    reader.settle()
    reader.show(10)
    let first = try reader.visible(10)
    try await reader.evict(first, showing: 12)
    reader.show(10)
    let back = try reader.visible(10)
    let reused = back === first
    #expect(!reused)
    reader.check(10, host: back)
}

@MainActor @Test(arguments: [11, 16])
func `a list stays selectable on a short reversal`(_ count: Int) async throws {
    let reader = try AttachmentReader()
    defer { reader.window.contentView = nil }
    let text = String(repeating: "- A list item.\n", count: count)
    reader.replace(text, count: 24, id: "row")
    reader.settle()
    reader.show(10)
    let first = try reader.visible(10)
    try await reader.evict(first, showing: 12)
    reader.show(10)
    let back = try reader.visible(10)
    let reused = back === first
    try #require(reused)
    let field = try #require(selectableText(back, containing: "list item"))
    let check = try field.select("item")
    reader.check(10, host: back)
    try check()
}

@MainActor @Test func `new content replaces detached text even with the same row ID`() async throws {
    let reader = try AttachmentReader()
    defer { reader.window.contentView = nil }
    reader.replace("Old prose.", count: 48, id: "stable")
    reader.settle()
    reader.show(10)
    let old = try reader.visible(10)
    try await reader.evict(old, showing: 12)
    reader.replace("New prose.", count: 48, id: "stable")
    reader.settle()
    reader.show(10)
    let new = try reader.visible(10)
    let reused = new === old
    #expect(!reused)
    #expect(selectableText(new, containing: "New prose") != nil)
    reader.check(10, host: new)
}

@MainActor @Test func `nearby paragraphs use the new width after a resize`() async throws {
    let reader = try AttachmentReader()
    defer { reader.window.contentView = nil }
    let line = String(repeating: "A longer line with words that wrap. ", count: 7)
    reader.replace(line, count: 48, id: "row")
    reader.settle()
    reader.show(10)
    let old = try reader.visible(10)
    let height = reader.table.rect(ofRow: 10).height
    try await reader.evict(old, showing: 12)
    reader.window.setContentSize(NSSize(width: 460, height: 620))
    reader.settle()
    reader.show(10)
    let new = try reader.visible(10)
    #expect(reader.table.rect(ofRow: 10).height > height)
    reader.check(10, host: new)
}

@MainActor @Test func `nearby rows do not disturb the selected text on screen`() async throws {
    let reader = try AttachmentReader()
    defer { reader.window.contentView = nil }
    reader.replace("A paragraph to select.", count: 48, id: "row")
    reader.settle()
    reader.show(10)
    let visible = try reader.visible(15)
    let field = try #require(selectableText(visible, containing: "select"))
    let check = try field.select("paragraph")
    let first = try reader.visible(10)
    try await reader.evict(first, showing: 13)
    reader.show(10)
    let back = try reader.visible(10)
    let reused = back === first
    try #require(reused)
    try check()
    let returned = try #require(selectableText(back, containing: "select"))
    let checkReturned = try returned.select("paragraph")
    reader.settle()
    try checkReturned()
}

@MainActor @Test func `a new reply block keeps nearby paragraphs and every visible offset`() async throws {
    let reader = try Reader()
    let scroll = reader.scroll
    let table = reader.table
    let window = NSWindow(contentRect: scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
    defer { window.contentView = nil }
    window.contentView = scroll
    let lines = String(repeating: #"One short paragraph.\n\n"#, count: 48)
    let message = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"\#(lines)"}}"#
    let turn = #"{"seq":3,"type":"turn.start","turn_start":{"id":"a"}}"#
    try reader.append([reader.sample.start, message, turn, reader.sample.live].joined(separator: "\n"))

    func show(_ row: Int) {
        scroll.contentView.scroll(to: CGPoint(x: 0, y: table.rect(ofRow: row).minY))
        scroll.reflectScrolledClipView(scroll.contentView)
        NotificationCenter.default.post(name: NSScrollView.didLiveScrollNotification, object: scroll)
        window.displayIfNeeded()
    }
    show(10)
    let paragraph = try #require(table.view(atColumn: 0, row: 10, makeIfNecessary: false))
    show(14)
    try await waitForEviction(of: paragraph)
    try #require(!reader.following)
    let visible = table.rows(in: scroll.contentView.bounds)
    let rows = visible.location ..< NSMaxRange(visible)
    let offsets = rows.map { table.rect(ofRow: $0).minY - scroll.contentView.bounds.minY }
    let count = table.numberOfRows
    try reader.append(#"{"type":"text","text":{"turn":"a","offset":0,"delta":"New paragraph."}}"#)
    window.displayIfNeeded()
    try #require(table.numberOfRows == count + 1)
    for (row, offset) in zip(rows, offsets) {
        #expect(abs(table.rect(ofRow: row).minY - scroll.contentView.bounds.minY - offset) <= 0.5)
    }
    show(10)
    let reused = reader.cell(10) == ObjectIdentifier(paragraph)
    #expect(reused)
}

@MainActor @Test func `leaving a window discards offscreen text views`() async throws {
    let reader = try AttachmentReader()
    defer { reader.window.contentView = nil }
    reader.replace("A paragraph in the first window.", count: 48, id: "row")
    reader.settle()
    reader.show(10)
    let first = try reader.visible(10)
    try await reader.evict(first, showing: 13)
    reader.window.contentView = nil
    reader.window.contentView = reader.scroll
    reader.settle()
    reader.show(10)
    let next = try reader.visible(10)
    let reused = next === first
    #expect(!reused)
    reader.check(10, host: next)
}

@MainActor @Test func `recent rows release the oldest view once twelve are held`() throws {
    let reader = try AttachmentReader()
    defer { reader.window.contentView = nil }
    let source = reader.replace("Saved prose.", count: 32, id: "row")
    var recent = RecentRows()
    recent.trim(to: 12 ... 22)
    weak var first: NSView?
    autoreleasepool {
        let cell = NSView()
        recent.keep(cell, row: 0, in: source)
        first = cell
    }
    for row in 1 ... 11 {
        recent.keep(NSView(), row: row, in: source)
    }
    try #require(first != nil)
    recent.keep(NSView(), row: 12, in: source)
    #expect(first == nil)
    for row in 1 ... 12 {
        let firstTake = recent.take(row, in: source)
        let secondTake = recent.take(row, in: source)
        #expect(firstTake != nil)
        #expect(secondTake == nil)
    }
}

@MainActor @Test func `recent rows keep lists ahead of cheaper text within the item limit`() throws {
    let reader = try AttachmentReader()
    defer { reader.window.contentView = nil }
    let text = String(repeating: "- A list item.\n", count: 16)
    let lists = reader.replace(text, count: 16, id: "lists")
    let prose = reader.replace("Saved prose.", count: 16, id: "text")
    var recent = RecentRows()
    recent.trim(to: 0 ... 15)
    recent.keep(NSView(), row: 0, in: lists)
    for row in 1 ... 12 {
        recent.keep(NSView(), row: row, in: prose)
    }
    #expect(recent.take(0, in: lists) != nil)
    #expect(recent.take(1, in: prose) == nil)
    #expect(recent.take(12, in: prose) != nil)

    recent.discard(from: 0)
    for row in 0 ... 6 {
        recent.keep(NSView(), row: row, in: lists)
    }
    recent.keep(NSView(), row: 7, in: prose)
    #expect(recent.take(0, in: lists) == nil)
    #expect(recent.take(1, in: lists) == nil)
    #expect(recent.take(7, in: prose) != nil)
    for row in 2 ... 6 {
        #expect(recent.take(row, in: lists) != nil)
    }
}

@MainActor @Test func `short lists and paragraphs leave in arrival order`() throws {
    let reader = try AttachmentReader()
    defer { reader.window.contentView = nil }
    let list = reader.replace(String(repeating: "- Item.\n", count: 8), count: 16, id: "list")
    let text = reader.replace(String(repeating: "Long prose. ", count: 80), count: 16, id: "prose")
    var recent = RecentRows()
    recent.trim(to: 0 ... 15)
    recent.keep(NSView(), row: 0, in: list)
    for row in 1 ... 12 {
        recent.keep(NSView(), row: row, in: text)
    }
    #expect(recent.take(0, in: list) == nil)
    #expect(recent.take(1, in: text) != nil)
}
