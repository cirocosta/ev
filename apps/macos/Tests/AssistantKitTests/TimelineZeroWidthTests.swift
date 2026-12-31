import AppKit
@testable import AssistantKit
@testable import EvAssistant
import EvKit
import SwiftUI
import Testing

@MainActor private final class ZeroReader {
    let scroll: MessageScroll
    let table: NSTableView
    let window: NSWindow
    private let temp = TemporaryOutbox()
    private let sample = SampleChapter()
    private let book: Notebook
    private let page: Page
    private let target: Target
    private let snapshot: Conversation
    init(initialWidth: CGFloat = 900) throws {
        scroll = MessageScroll(frame: NSRect(x: 0, y: 0, width: initialWidth, height: 420))
        let chapter = try sample.chapter()
        target = Target(domain: sample.domain, chapter: chapter)
        book = Notebook(daemon: Daemon(socket: temp.directory.appending(path: "unused.sock").path))
        page = Page(chapter: chapter, draft: Draft(target: target, outbox: temp.store))
        let rows = Self.messages()
        snapshot = Conversation(
            target: target,
            lineage: sample.log,
            cursor: UInt64(rows.count),
            rows: rows,
            voiceKeys: [:].keys,
            endedRooms: [:].keys,
            reply: nil,
            question: nil,
            cards: [],
            turn: nil,
            endedTurns: 0,
            settings: ModelSelection(choice: ModelChoice(provider: "codex", model: ""), effort: ""),
            activity: "",
            controller: "",
            planning: false,
            waiting: 0,
            children: [],
            hasUnfinishedChildren: false,
            reports: [:],
            goal: nil,
            checklist: nil,
            closed: false,
        )
        scroll.configure(); table = try #require(scroll.documentView as? NSTableView)
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 900, height: 420),
            styleMask: .borderless,
            backing: .buffered,
            defer: false,
        )
        // A parent allows an actual zero-width scroll view even when
        // AppKit rounds the window itself to a positive size.
        let parent = NSView(frame: window.contentRect(forFrameRect: window.frame))
        window.contentView = parent
        parent.addSubview(scroll)
        scroll.apply(Timeline(
            view: snapshot,
            book: book,
            page: page,
            selection: .constant(nil),
            following: .constant(false),
        ))
        settle()
    }

    private static func messages() -> [ChatRow] {
        var rows: [ChatRow] = []
        for i in 0 ..< 60 {
            let text = "- Review **ready** item \(i) "
                + String(repeating: "a wrapped sentence. ", count: 6)
                + "\n  - Nested [notes](https://example.com/notes)."
            ChatRow.append(
                FeedItem(id: "row-\(i)", seq: UInt64(i + 1), time: "", kind: .assistant(text)),
                index: i,
                to: &rows,
            )
        }
        return rows
    }

    func settle() {
        scroll.layoutSubtreeIfNeeded(); table.layoutSubtreeIfNeeded(); window.displayIfNeeded()
    }

    func show(_ row: Int) {
        table.scrollRowToVisible(row)
        scroll.contentView.scroll(to: CGPoint(x: 0, y: table.rect(ofRow: row).minY))
        scroll.reflectScrolledClipView(scroll.contentView)
        NotificationCenter.default.post(name: NSScrollView.didLiveScrollNotification, object: scroll)
        settle()
    }

    func resize(_ width: CGFloat) {
        scroll.setFrameSize(NSSize(width: width, height: 420)); settle()
    }

    struct Layout: Equatable {
        let height: CGFloat
        let frame: CGRect
        let text: String
    }

    func record(_ row: Int, _ host: NSView) throws -> Layout {
        let field = try #require(selectableText(host, containing: "item \(row)"))
        return Layout(
            height: table.rect(ofRow: row).height,
            frame: field.view.convert(field.view.bounds, to: scroll),
            text: field.stringValue,
        )
    }
}

@MainActor @Test(arguments: [
    900.0,
    680.0,
]) func `rows created while collapsed restore normal layout`(restore: Double) throws {
    let reference = try ZeroReader(); defer { reference.window.contentView = nil }
    reference.resize(CGFloat(restore)); reference.show(30)
    let ref = try #require(reference.table.view(atColumn: 0, row: 30, makeIfNecessary: true))
    let expected = try reference.record(30, ref)
    let reader = try ZeroReader(); defer { reader.window.contentView = nil }
    reader.show(0)
    let visible = try #require(reader.table.view(atColumn: 0, row: 0, makeIfNecessary: true))
    reader.resize(0); try #require(reader.scroll.contentSize.width == 0)
    #expect(reader.scroll.contentView.bounds.minY == 0)
    let prepared = try #require(reader.table.view(atColumn: 0, row: 30, makeIfNecessary: true))
    reader.resize(CGFloat(restore))
    #expect(reader.scroll.contentView.bounds.minY == 0)
    // Revisit the formerly visible row before visiting the offscreen row.
    reader.show(0)
    try #require(reader.table.view(atColumn: 0, row: 0, makeIfNecessary: true) === visible)
    reader.show(30)
    let actual = try #require(reader.table.view(atColumn: 0, row: 30, makeIfNecessary: true))
    let got = try reader.record(30, actual)
    try #require(actual === prepared)
    #expect(got == expected)
    #expect(got.height == ceil(actual.fittingSize.height))
    let field = try #require(selectableText(actual, containing: "item 30"))
    let checkSelection = try field.select("ready")
    try checkSelection()
    for _ in 0 ..< 10 {
        reader.scroll.needsLayout = true; reader.settle()
        #expect(reader.table.view(atColumn: 0, row: 30, makeIfNecessary: false) === actual)
        try checkSelection()
        #expect(reader.table.rect(ofRow: 30).height == got.height)
    }
    #expect(!reader.scroll.needsLayout)
    #expect(!reader.table.needsLayout)
}

@MainActor @Test func `collapsing the feed holds its row and offset`() throws {
    let reader = try ZeroReader()
    defer { reader.window.contentView = nil }
    reader.show(20)
    let table = reader.table
    let clip = reader.scroll.contentView
    clip.scroll(to: CGPoint(x: 0, y: table.rect(ofRow: 20).minY + 9))
    reader.scroll.reflectScrolledClipView(clip)
    reader.settle()
    let offset = clip.bounds.minY - table.rect(ofRow: 20).minY
    try #require(offset > 0 && offset < table.rect(ofRow: 20).height)
    let host = try #require(table.view(atColumn: 0, row: 20, makeIfNecessary: true))
    for width: CGFloat in [0, 680, 0, 900] {
        reader.resize(width)
        #expect(abs(clip.bounds.minY - table.rect(ofRow: 20).minY - offset) <= 0.5)
        if width > 0 {
            #expect(table.view(atColumn: 0, row: 20, makeIfNecessary: false) === host)
        }
    }
}

@MainActor @Test func `a collapsed conversation keeps the reader's offset during caption updates`() throws {
    let reader = try Reader()
    let window = NSWindow(contentRect: reader.scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
    defer { window.contentView = nil }
    let parent = NSView(frame: reader.scroll.frame)
    window.contentView = parent
    let scroll = reader.scroll
    parent.addSubview(scroll)
    let text = (0 ..< 60).map { "Message \($0)." }.joined(separator: #"\n\n"#)
    let message = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"\#(text)"}}"#
    let key = LiveRoom.LineKey(room: LiveRoom.Identity(room: "r", generation: 1), id: "t1")
    try reader.append(
        [reader.sample.start, message, reader.sample.live].joined(separator: "\n"),
        captions: [VoiceCaption(key: key, text: "Hello")],
    )
    window.displayIfNeeded()
    let table = reader.table
    let row = 20
    let clip = scroll.contentView
    clip.scroll(to: CGPoint(x: 0, y: table.rect(ofRow: row).minY + 9))
    scroll.reflectScrolledClipView(clip)
    NotificationCenter.default.post(name: NSScrollView.didLiveScrollNotification, object: scroll)
    window.displayIfNeeded()
    try #require(!reader.following)
    let cell = try #require(reader.cell(row, create: true))
    for width: CGFloat in [0, 680, 0, 510] {
        scroll.setFrameSize(NSSize(width: width, height: 330))
        scroll.layoutSubtreeIfNeeded()
        try reader.speak(VoiceCaption(key: key, text: "Width \(width)"))
        window.displayIfNeeded()
        #expect(abs(clip.bounds.minY - table.rect(ofRow: row).minY - 9) <= 0.5)
        if width > 0 {
            #expect(reader.cell(row) == cell)
        }
        #expect(!reader.following)
    }
}

@MainActor @Test func `rows created before the first positive width rewrap normally`() throws {
    let reference = try ZeroReader()
    defer { reference.window.contentView = nil }
    reference.show(30)
    let expected = try reference.record(30, #require(reference.table.view(atColumn: 0, row: 30, makeIfNecessary: true)))
    let reader = try ZeroReader(initialWidth: 0)
    defer { reader.window.contentView = nil }
    try #require(reader.scroll.contentSize.width == 0)
    let prepared = try #require(reader.table.view(atColumn: 0, row: 30, makeIfNecessary: true))
    reader.resize(900)
    reader.show(30)
    let actual = try #require(reader.table.view(atColumn: 0, row: 30, makeIfNecessary: true))
    try #require(actual === prepared)
    let got = try reader.record(30, actual)
    #expect(got == expected)
}

@MainActor @Test(arguments: [
    false,
    true,
]) func `new rows use the width of the last completed layout`(layoutChild: Bool) throws {
    let reference = try ZeroReader()
    defer { reference.window.contentView = nil }
    reference.show(30)
    let ref = try #require(reference.table.view(atColumn: 0, row: 30, makeIfNecessary: true))
    let expected = try reference.record(30, ref)

    let reader = try ZeroReader()
    defer { reader.window.contentView = nil }
    reader.show(0)

    // AppKit can resize the clip and column before laying out their parent.
    // A row requested during that interval must not keep the transient width.
    reader.scroll.setFrameSize(NSSize(width: 12, height: 420))
    if layoutChild {
        reader.table.layoutSubtreeIfNeeded()
    }
    try #require(reader.scroll.contentSize.width > 0)
    try #require(reader.scroll.contentSize.width < 900)
    let prepared = try #require(reader.table.view(atColumn: 0, row: 30, makeIfNecessary: true))
    reader.scroll.setFrameSize(NSSize(width: 900, height: 420))
    reader.settle()
    reader.show(30)
    let actual = try #require(reader.table.view(atColumn: 0, row: 30, makeIfNecessary: true))
    try #require(actual === prepared)
    let got = try reader.record(30, actual)
    #expect(got == expected)

    // A positive resize that does complete must still rewrap the same host.
    let field = try #require(selectableText(actual, containing: "item 30"))
    let checkSelection = try field.select("ready")
    try checkSelection()
    reference.resize(680)
    reference.show(30)
    let narrow = try reference.record(30, #require(reference.table.view(atColumn: 0, row: 30, makeIfNecessary: true)))
    reader.resize(680)
    try #require(reader.table.view(atColumn: 0, row: 30, makeIfNecessary: false) === actual)
    #expect(reader.table.rows(in: reader.scroll.contentView.bounds).location == 30)
    #expect(abs(reader.scroll.contentView.bounds.minY - reader.table.rect(ofRow: 30).minY) <= 0.5)
    let resized = try reader.record(30, actual)
    #expect(resized == narrow)
    try checkSelection()
    #expect(!reader.scroll.needsLayout)
    #expect(!reader.table.needsLayout)
}
