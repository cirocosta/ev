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
        var rows: [ChatRow] = []
        for i in 0 ..< 60 {
            let text = "- Review **ready** item \(i) " + String(repeating: "a wrapped sentence. ", count: 6) + "\n  - Nested [notes](https://example.com/notes)."
            ChatRow.append(
                FeedItem(id: "row-\(i)", seq: UInt64(i + 1), time: "", kind: .assistant(text)),
                index: i,
                to: &rows,
            )
        }
        snapshot = Conversation(
            target: target,
            lineage: sample.log,
            cursor: UInt64(rows.count),
            rows: rows,
            reply: nil,
            question: nil,
            cards: [],
            turn: nil,
            endedTurns: 0,
            activity: "",
            controller: "",
            planning: false,
            waiting: 0,
            children: [],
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

    func field(_ root: NSView, containing text: String) -> NSView? {
        if root.accessibilityRole() == .staticText, let value = root.accessibilityValue() as? String,
           value.contains(text)
        {
            return root
        }
        return root.subviews.lazy.compactMap { self.field($0, containing: text) }.first
    }

    func record(_ row: Int, _ host: NSView) throws -> (CGFloat, CGRect, String) {
        let field = try #require(field(host, containing: "item \(row)"))
        let height = table.rect(ofRow: row).height
        return try (height, field.convert(field.bounds, to: scroll), #require(field.accessibilityValue() as? String))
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
    let prepared = try #require(reader.table.view(atColumn: 0, row: 30, makeIfNecessary: true))
    reader.resize(CGFloat(restore))
    // Revisit the formerly visible row before visiting the offscreen row.
    reader.show(0)
    try #require(reader.table.view(atColumn: 0, row: 0, makeIfNecessary: true) === visible)
    reader.show(30)
    let actual = try #require(reader.table.view(atColumn: 0, row: 30, makeIfNecessary: true))
    let got = try reader.record(30, actual)
    try #require(actual === prepared)
    #expect(got.0 == expected.0)
    #expect(got.1 == expected.1)
    #expect(got.2 == expected.2)
    #expect(got.0 == ceil(actual.fittingSize.height))
    let field = try #require(reader.field(actual, containing: "item 30"))
    let range = (got.2 as NSString).range(of: "ready")
    field.setAccessibilitySelectedTextRange(range)
    try #require(field.accessibilitySelectedText() == "ready")
    for _ in 0 ..< 10 {
        reader.scroll.needsLayout = true; reader.settle()
        #expect(reader.table.view(atColumn: 0, row: 30, makeIfNecessary: false) === actual)
        #expect(field.accessibilitySelectedText() == "ready")
        #expect(reader.table.rect(ofRow: 30).height == got.0)
    }
    #expect(!reader.scroll.needsLayout)
    #expect(!reader.table.needsLayout)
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
    #expect(got.0 == expected.0)
    #expect(got.1 == expected.1)
    #expect(got.2 == expected.2)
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
    #expect(got.0 == expected.0)
    #expect(got.1 == expected.1)
    #expect(got.2 == expected.2)

    // A positive resize that does complete must still rewrap the same host.
    let field = try #require(reader.field(actual, containing: "item 30"))
    let range = (got.2 as NSString).range(of: "ready")
    field.setAccessibilitySelectedTextRange(range)
    try #require(field.accessibilitySelectedText() == "ready")
    reference.resize(680)
    reference.show(30)
    let narrow = try reference.record(30, #require(reference.table.view(atColumn: 0, row: 30, makeIfNecessary: true)))
    reader.resize(680)
    try #require(reader.table.view(atColumn: 0, row: 30, makeIfNecessary: false) === actual)
    #expect(reader.table.rows(in: reader.scroll.contentView.bounds).location == 30)
    #expect(abs(reader.scroll.contentView.bounds.minY - reader.table.rect(ofRow: 30).minY) <= 0.5)
    let resized = try reader.record(30, actual)
    #expect(resized.0 == narrow.0)
    #expect(resized.1 == narrow.1)
    #expect(resized.2 == narrow.2)
    #expect(field.accessibilitySelectedText() == "ready")
    #expect(field.accessibilitySelectedTextRange() == range)
    #expect(!reader.scroll.needsLayout)
    #expect(!reader.table.needsLayout)
}
