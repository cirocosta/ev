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

    func replace(_ text: String, count: Int = 1, id: String) {
        var rows: [ChatRow] = []
        for index in 0 ..< count {
            ChatRow.append(
                FeedItem(id: "\(id)-\(index)", seq: UInt64(index + 1), time: "", kind: .assistant(text)),
                index: index,
                to: &rows,
            )
        }
        let snapshot = Conversation(
            target: target, lineage: sample.log, cursor: UInt64(count), rows: rows,
            voiceKeys: [:].keys, endedRooms: [:].keys,
            reply: nil, question: nil, cards: [], turn: nil, endedTurns: 0, activity: "",
            controller: "", planning: false, waiting: 0, children: [], reports: [:],
            goal: nil, checklist: nil, closed: false,
        )
        scroll.apply(Timeline(
            view: snapshot, book: book, page: page, selection: .constant(nil), following: .constant(false),
        ))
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
