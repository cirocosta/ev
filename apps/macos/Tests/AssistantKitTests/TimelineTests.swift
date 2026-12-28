import AppKit
@testable import AssistantKit
@testable import EvAssistant
import SwiftUI
import Testing

@MainActor private final class Reader {
    let sample = SampleChapter()
    let scroll = MessageScroll(frame: NSRect(x: 0, y: 0, width: 510, height: 330))
    let table: NSTableView
    var following = true
    private let temp = TemporaryOutbox()
    private let book: Notebook
    private let page: Page
    private var journal: Journal

    init(elastic: Bool = false) throws {
        if elastic {
            scroll.contentView = ElasticClip(frame: scroll.bounds)
        }
        journal = try sample.journal()
        book = Notebook(daemon: Daemon(socket: temp.directory.appending(path: "ev.sock").path))
        let draft = Draft(target: journal.target, outbox: temp.store)
        page = try Page(chapter: sample.chapter(), draft: draft)
        scroll.configure()
        table = try #require(scroll.documentView as? NSTableView)
    }

    func append(_ line: String) throws {
        let view = try #require(try journal.receive(lineage: sample.log, bytes: sample.line(line)))
        let binding = Binding(
            get: { [weak self] in self?.following ?? true },
            set: { [weak self] in self?.following = $0 },
        )
        scroll.apply(Timeline(view: view, book: book, page: page, selection: .constant(nil), following: binding))
        scroll.layoutSubtreeIfNeeded()
        table.layoutSubtreeIfNeeded()
    }

    func cell(_ row: Int, create: Bool = false) -> ObjectIdentifier? {
        table.view(atColumn: 0, row: row, makeIfNecessary: create).map(ObjectIdentifier.init)
    }
}

/// Real trackpad input lets AppKit set offsets outside the document.
/// Allow those same positions without sending physical input in a test.
@MainActor private final class ElasticClip: NSClipView {
    override func constrainBoundsRect(_ proposedBounds: NSRect) -> NSRect {
        proposedBounds
    }
}

@MainActor @Test(arguments: [true, false], [true, false])
func `a trackpad bounce can settle without a scroll correction`(atBottom: Bool, grow: Bool) throws {
    let reader = try Reader(elastic: true)
    let sample = reader.sample
    let scroll = reader.scroll
    let window = NSWindow(contentRect: scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
    defer { window.contentView = nil }
    window.contentView = scroll
    let lines = String(repeating: #"One short paragraph.\n\n"#, count: 60)
    let message = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"\#(lines)"}}"#
    let turn = #"{"seq":3,"type":"turn.start","turn_start":{"id":"a"}}"#
    let live = #"{"type":"live","live":{"lineage":"\#(sample.log)","text":"Draft."}}"#
    try reader.append([sample.start, message, turn, live].joined(separator: "\n"))
    window.displayIfNeeded()
    let clip = scroll.contentView
    let bottom = reader.table.frame.height - clip.bounds.height
    try #require(bottom > 0)
    try #require(abs(clip.bounds.minY - bottom) <= 0.5)
    for distance in [0, 12, 31, 23, 17, 12, 9, 6, 4, 3, 2, 1, 0] {
        let offset = CGFloat(distance)
        let position = atBottom ? reader.table.frame.height - clip.bounds.height + offset : -offset
        clip.setBoundsOrigin(CGPoint(x: 0, y: position))
        NotificationCenter.default.post(name: NSScrollView.didLiveScrollNotification, object: scroll)
        if distance == 23 {
            try reader.append(#"{"type":"text","text":{"turn":"a","offset":6,"delta":" More."}}"#)
        } else if distance == 9 {
            let end = grow ? #"\n\nEnd."# : " End."
            try reader.append(#"{"type":"text","text":{"turn":"a","offset":12,"delta":"\#(end)"}}"#)
        }
        scroll.needsLayout = true
        window.displayIfNeeded()
        let actual = clip.bounds.minY
        let wanted = atBottom ? reader.table.frame.height - clip.bounds.height + offset : -offset
        try #require(abs(actual - wanted) <= 0.5, "wanted \(wanted), got \(actual)")
        #expect(reader.following == atBottom)
    }
    let row = reader.table.numberOfRows - 2
    reader.table.scrollRowToVisible(row)
    window.displayIfNeeded()
    let cell = try #require(reader.table.view(atColumn: 0, row: row, makeIfNecessary: true))
    let text = try #require(selectableText(cell))
    #expect(text.stringValue == (grow ? "End." : "Draft. More. End."))
}

/// SwiftUI may render selectable text with an NSTextField or with a
/// view exposing its selection through AppKit's accessibility API.
@MainActor private struct SelectableText {
    let view: NSView
    let stringValue: String
    let isSelectable: Bool
}

@MainActor private func selectableText(_ view: NSView) -> SelectableText? {
    if let field = view as? NSTextField {
        return SelectableText(view: field, stringValue: field.stringValue, isSelectable: field.isSelectable)
    }
    if view.accessibilityRole() == .staticText,
       let text = view.accessibilityValue() as? String,
       view.accessibilitySelectedText() != nil,
       view.isAccessibilitySelectorAllowed(#selector(NSView.setAccessibilitySelectedTextRange(_:)))
    {
        return SelectableText(view: view, stringValue: text, isSelectable: true)
    }
    for subview in view.subviews {
        if let field = selectableText(subview) {
            return field
        }
    }
    return nil
}

@MainActor @Test func `a visible paragraph keeps its text selection on resize`() throws {
    let reader = try Reader()
    let sample = reader.sample
    let scroll = reader.scroll
    let window = NSWindow(contentRect: scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
    defer { window.contentView = nil }
    window.contentView = scroll
    let message = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"Status: **ready** to review."}}"#
    try reader.append([sample.start, message, sample.live].joined(separator: "\n"))
    window.displayIfNeeded()
    let cell = try #require(reader.table.view(atColumn: 0, row: 0, makeIfNecessary: true))
    let field = try #require(selectableText(cell))
    let match = (field.stringValue as NSString).range(of: "ready")
    try #require(match.location != NSNotFound)
    let nativeField = field.view as? NSTextField
    let editor: NSText?
    if let nativeField {
        nativeField.selectText(nil)
        let currentEditor = try #require(nativeField.currentEditor())
        currentEditor.selectedRange = match
        editor = currentEditor
    } else {
        editor = nil
        field.view.setAccessibilitySelectedTextRange(match)
        try #require(field.view.accessibilitySelectedText() == "ready")
        try #require(field.view.accessibilitySelectedTextRange() == match)
    }

    for width: CGFloat in [680, 900, 901, 793, 792, 791, 510] {
        window.setContentSize(NSSize(width: width, height: 330))
        window.displayIfNeeded()
        try #require(reader.table.view(atColumn: 0, row: 0, makeIfNecessary: false) === cell)
        let current = try #require(selectableText(cell))
        try #require(current.view === field.view)
        #expect(current.stringValue == "Status: ready to review.")
        if let editor, let nativeField {
            try #require(nativeField.currentEditor() === editor)
            #expect(editor.selectedRange == match)
            #expect(editor.string == "Status: ready to review.")
        } else {
            #expect(current.view.accessibilitySelectedTextRange() == match)
            #expect(current.view.accessibilitySelectedText() == "ready")
        }
    }
}

@MainActor @Test func `resizing while a reply grows keeps the same messages under the reader`() throws {
    let reader = try Reader()
    let sample = reader.sample
    let scroll = reader.scroll
    let table = reader.table
    let window = NSWindow(contentRect: scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
    defer { window.contentView = nil }
    window.contentView = scroll

    let lines = (0 ..< 48).map { i in
        "Result \(i). " + String(repeating: "A sentence that wraps. ", count: i % 4 * 3)
    }.joined(separator: #"\n\n"#)
    let first = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"\#(lines)"}}"#
    let turn = #"{"seq":3,"type":"turn.start","turn_start":{"id":"a"}}"#
    let delta = #"{"type":"text","text":{"turn":"a","offset":0,"delta":"Line 1"}}"#
    try reader.append([sample.start, first, turn, sample.live, delta].joined(separator: "\n"))
    window.displayIfNeeded()
    let clip = scroll.contentView
    let target = 22
    clip.scroll(to: CGPoint(x: 0, y: table.rect(ofRow: target).minY + 8))
    scroll.reflectScrolledClipView(clip)
    NotificationCenter.default.post(name: NSScrollView.didLiveScrollNotification, object: scroll)
    try #require(!reader.following)

    func check() throws {
        scroll.layoutSubtreeIfNeeded()
        table.layoutSubtreeIfNeeded()
        window.displayIfNeeded()
        #expect(table.rows(in: clip.bounds).location == target)
        let offset = clip.bounds.minY - table.rect(ofRow: target).minY
        #expect(abs(offset - 8) <= 0.5)
        for row in target ... target + 2 {
            let cell = try #require(table.view(atColumn: 0, row: row, makeIfNecessary: false))
            let field = try #require(selectableText(cell))
            #expect(field.stringValue.hasPrefix("Result \(row)."))
            #expect(field.isSelectable)
            #expect(field.view.frame.height <= cell.frame.height)
        }
    }
    try check()
    window.setContentSize(NSSize(width: 720, height: 330))
    try check()
    try reader.append(#"{"type":"text","text":{"turn":"a","offset":6,"delta":"\nLine 2\nLine 3"}}"#)
    try check()
    window.setContentSize(NSSize(width: 510, height: 330))
    try check()
}

@MainActor @Test(arguments: [-47.0, 47.0])
func `measuring new rows preserves the wheel distance`(delta: CGFloat) throws {
    let reader = try Reader()
    let sample = reader.sample
    let scroll = reader.scroll
    let table = reader.table
    let window = NSWindow(contentRect: scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
    defer { window.contentView = nil }
    window.contentView = scroll
    let lines = (1 ... 1400).map { index in
        index.isMultiple(of: 3) ? "A short line." : String(repeating: "Message \(index). ", count: 23)
    }.joined(separator: #"\n\n"#)
    let message = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"\#(lines)"}}"#
    try reader.append([sample.start, message, sample.live].joined(separator: "\n"))
    let clip = scroll.contentView
    window.displayIfNeeded()
    try #require(clip.bounds.minY > 1000)
    // Cross a group of previously unvisited rows in the middle
    // of the conversation, away from the pinned end.
    try #require(table.numberOfRows >= 1400)
    clip.scroll(to: CGPoint(x: 0, y: table.rect(ofRow: 600).minY + 8))
    scroll.reflectScrolledClipView(clip)
    NotificationCenter.default.post(name: NSScrollView.didLiveScrollNotification, object: scroll)
    table.layoutSubtreeIfNeeded()
    window.displayIfNeeded()
    #expect(abs(clip.bounds.minY - table.rect(ofRow: 600).minY - 8) <= 0.5)
    for _ in 0 ..< 152 {
        let row = table.row(at: CGPoint(x: clip.bounds.midX, y: clip.bounds.midY))
        let cell = try #require(table.view(atColumn: 0, row: row, makeIfNecessary: true))
        let before = cell.convert(cell.bounds, to: scroll).minY
        clip.scroll(to: CGPoint(x: 0, y: clip.bounds.minY + delta))
        scroll.reflectScrolledClipView(clip)
        NotificationCenter.default.post(name: NSScrollView.didLiveScrollNotification, object: scroll)
        table.layoutSubtreeIfNeeded()
        window.displayIfNeeded()
        let after = cell.convert(cell.bounds, to: scroll).minY
        try #require(abs(after - before + delta) <= 0.5)
    }
}

@MainActor @Test func `a long link measures its label on the first layout`() throws {
    let reader = try Reader()
    let sample = reader.sample
    let url = "https://example.com/" + String(repeating: "long/path/", count: 40)
    let text = "[Open report](\(url))"
    let message = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"\#(text)"}}"#
    try reader.append([sample.start, message, sample.live].joined(separator: "\n"))
    try #require(reader.cell(0, create: true) != nil)
    reader.table.layoutSubtreeIfNeeded()
    #expect(reader.table.rect(ofRow: 0).height < 100)
}

@MainActor @Test func `saving a streamed reply keeps the line under the reader`() throws {
    let reader = try Reader()
    let sample = reader.sample
    let scroll = reader.scroll
    let table = reader.table
    let window = NSWindow(contentRect: scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
    defer { window.contentView = nil }
    window.contentView = scroll

    let wrap = String(repeating: "A **bold** sentence with `code` that wraps. ", count: 8)
    let code = "```swift\n" + (1 ... 40).map { "let line\($0) = \($0)" }.joined(separator: "\n") + "\n```"
    let text = ([wrap, "Short.", wrap, wrap, code] + (1 ... 6).map { "Tail \($0)." }).joined(separator: "\n\n")
    let json = try #require(String(data: JSONEncoder().encode(text), encoding: .utf8))
    let first = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"First."}}"#
    let turn = #"{"seq":3,"type":"turn.start","turn_start":{"id":"a"}}"#
    let delta = #"{"type":"text","text":{"turn":"a","offset":0,"delta":\#(json)}}"#
    try reader.append([sample.start, first, turn, sample.live, delta].joined(separator: "\n"))
    try #require(table.numberOfRows == 13)
    for row in 0 ..< table.numberOfRows {
        _ = reader.cell(row, create: true)
    }
    table.layoutSubtreeIfNeeded()
    let clip = scroll.contentView
    let target = 5
    try #require(table.rect(ofRow: target).height > 300)
    clip.scroll(to: CGPoint(x: 0, y: table.rect(ofRow: target).minY + 200))
    scroll.reflectScrolledClipView(clip)
    NotificationCenter.default.post(name: NSScrollView.didLiveScrollNotification, object: scroll)
    try #require(!reader.following)
    func offset() -> CGFloat {
        clip.bounds.minY - table.rect(ofRow: target).minY
    }
    try #require(abs(offset() - 200) <= 0.5)

    try reader.append(#"{"seq":4,"type":"message","message":{"role":"assistant","text":\#(json)}}"#)
    #expect(table.numberOfRows == 13)
    #expect(table.rows(in: clip.bounds).location == target)
    #expect(abs(offset() - 200) <= 0.5)
    for _ in 0 ..< 12 {
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.01))
        window.displayIfNeeded()
    }
    #expect(abs(offset() - 200) <= 0.5)
    #expect(!reader.following)
}

@MainActor @Test func `the sidebar rewraps a visible message without discarding the cell`() throws {
    let reader = try Reader()
    let sample = reader.sample
    let scroll = reader.scroll
    let table = reader.table
    let text = String(repeating: "A sentence that wraps. ", count: 10)
    let message = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"\#(text)"}}"#
    try reader.append([sample.start, message, sample.live].joined(separator: "\n"))
    let first = try #require(table.view(atColumn: 0, row: 0, makeIfNecessary: true))
    let height = table.rect(ofRow: 0).height
    scroll.setFrameSize(NSSize(width: 720, height: 330))
    scroll.layoutSubtreeIfNeeded()
    table.layoutSubtreeIfNeeded()
    #expect(reader.cell(0, create: true) == ObjectIdentifier(first))
    #expect(table.rect(ofRow: 0).height < height)

    scroll.setFrameSize(NSSize(width: 510, height: 330))
    scroll.layoutSubtreeIfNeeded()
    table.layoutSubtreeIfNeeded()
    #expect(reader.cell(0, create: true) == ObjectIdentifier(first))
    #expect(table.rect(ofRow: 0).height == height)
}

@MainActor @Test func `a live block grows without replacing an earlier cell`() throws {
    let reader = try Reader()
    let sample = reader.sample
    let table = reader.table
    let reply = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"First."}}"#
    let turn = #"{"seq":3,"type":"turn.start","turn_start":{"id":"a"}}"#
    let text = #"{"type":"text","text":{"turn":"a","offset":0,"delta":"Line 1"}}"#
    try reader.append([sample.start, reply, turn, sample.live, text].joined(separator: "\n"))
    #expect(table.numberOfRows == 3)
    let first = try #require(reader.cell(0, create: true))
    let spinner = try #require(reader.cell(2, create: true))
    let before = table.rect(ofRow: 1)
    try reader.append(#"{"type":"text","text":{"turn":"a","offset":6,"delta":"\nLine 2\nLine 3\nLine 4"}}"#)
    #expect(reader.cell(0) == first)
    #expect(table.rect(ofRow: 1).height > before.height)
    #expect(reader.cell(2) == spinner)

    try reader.append(#"{"seq":4,"type":"message","message":{"role":"assistant","text":"Saved.\n\nDone."}}"#)
    #expect(table.numberOfRows == 4)
    #expect(reader.cell(3) == spinner)
    #expect(reader.cell(0) == first)
}

@MainActor @Test func `a gentle scroll stops following the next message`() throws {
    let reader = try Reader()
    let sample = reader.sample
    let scroll = reader.scroll
    let table = reader.table
    let lines = (1 ... 18).map { "Line \($0)" }.joined(separator: #"\n\n"#)
    let message = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"\#(lines)"}}"#
    try reader.append([sample.start, message, sample.live].joined(separator: "\n"))
    for row in 0 ..< table.numberOfRows {
        _ = table.view(atColumn: 0, row: row, makeIfNecessary: true)
    }
    table.layoutSubtreeIfNeeded()
    let clip = scroll.contentView
    let y = table.frame.height - clip.bounds.height - 2
    try #require(y > 0)
    clip.scroll(to: CGPoint(x: 0, y: y))
    scroll.reflectScrolledClipView(clip)
    NotificationCenter.default.post(name: NSScrollView.didLiveScrollNotification, object: scroll)
    #expect(!reader.following)
    let row = table.row(at: CGPoint(x: clip.bounds.midX, y: clip.bounds.midY))
    try #require(row >= 0)
    let position = clip.bounds.minY - table.rect(ofRow: row).minY
    try reader.append(#"{"seq":3,"type":"message","message":{"role":"assistant","text":"New answer."}}"#)
    #expect(clip.bounds.minY - table.rect(ofRow: row).minY == position)

    reader.following = true
    try reader.append(#"{"seq":4,"type":"message","message":{"role":"assistant","text":"Last answer."}}"#)
    #expect(abs(clip.bounds.maxY - table.frame.height) <= 0.5)
}

@MainActor @Test func `pictures reserve space before the download finishes`() throws {
    func height(_ pixels: Int) throws -> CGFloat {
        let reader = try Reader()
        let sample = reader.sample
        let photo = #"{"ref":"a","width":1200,"height":\#(pixels),"name":"Screenshot 1.png"}"#
        let strip = #"{"ref":"b","width":1200,"height":200,"name":"Screenshot 2.png"}"#
        let message = """
        {"seq":2,"type":"input","input":{"id":"i","mode":"queue","text":"Compare.","attachments":[\(photo),\(strip)]}}
        {"seq":3,"type":"message","message":{"role":"user","input":"i","text":"Compare."}}
        """
        try reader.append([sample.start, message, sample.live].joined(separator: "\n"))
        try #require(reader.table.numberOfRows == 1)
        _ = try #require(reader.cell(0, create: true))
        reader.table.layoutSubtreeIfNeeded()
        return reader.table.rect(ofRow: 0).height
    }

    // The table measures once, before either preview can arrive.
    let wide = try height(200)
    let tall = try height(800)
    #expect(tall > wide + 100)
}

@MainActor @Test(arguments: ["code", "table"], [true, false])
func `vertical scrolling over wide blocks moves the conversation`(kind: String, horizontal: Bool) throws {
    let reader = try Reader()
    let sample = reader.sample
    let scroll = reader.scroll
    let window = NSWindow(contentRect: scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
    defer { window.contentView = nil }
    window.contentView = scroll

    let line = String(repeating: "long line ", count: 12)
    let rows = (1 ... 20).map { "| \($0) | \(line) |" }.joined(separator: #"\n"#)
    let block = kind == "code" ? "```swift\\n\(rows)\\n```" : "| # | Note |\\n| --- | --- |\\n\(rows)"
    let message = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"\#(block)"}}"#
    try reader.append([sample.start, message, sample.live].joined(separator: "\n"))
    let host = try #require(reader.table.view(atColumn: 0, row: 0, makeIfNecessary: true))
    host.layoutSubtreeIfNeeded()
    window.displayIfNeeded()
    let point = CGPoint(x: scroll.bounds.midX, y: scroll.bounds.midY)
    let view = try #require(scroll.hitTest(point))
    let inner = try #require(view.enclosingScrollView)
    try #require(inner !== scroll)

    let bottom = scroll.contentView.bounds.minY
    try #require(bottom > 0)
    // Use a discrete wheel. Coalescing pixel deltas polls the window
    // server and can stop the Swift test runner's main run loop.
    let event = try #require(CGEvent(
        scrollWheelEvent2Source: nil,
        units: .line, wheelCount: 2, wheel1: horizontal ? 0 : 1, wheel2: horizontal ? -1 : 0, wheel3: 0,
    ))
    event.location = point
    try view.scrollWheel(with: #require(NSEvent(cgEvent: event)))

    // AppKit can apply the wheel delta on the next display update.
    for _ in 0 ..< 100 {
        if inner.contentView.bounds.minX > 0 || scroll.contentView.bounds.minY < bottom {
            break
        }
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.01))
    }
    if horizontal {
        #expect(inner.contentView.bounds.minX > 0)
        #expect(scroll.contentView.bounds.minY == bottom)
    } else {
        #expect(scroll.contentView.bounds.minY < bottom)
        #expect(inner.contentView.bounds.minX == 0)
        #expect(!reader.following)
        try reader.append(#"{"seq":3,"type":"message","message":{"role":"assistant","text":"Result."}}"#)
        #expect(scroll.contentView.bounds.minY < bottom)
    }
}

@MainActor @Test func `wide resizing preserves the measured row and anchor across the content cap`() throws {
    let reader = try Reader()
    let sample = reader.sample
    let scroll = reader.scroll
    let table = reader.table
    let window = NSWindow(
        contentRect: NSRect(x: 0, y: 0, width: 900, height: 330),
        styleMask: .borderless, backing: .buffered, defer: false,
    )
    defer { window.contentView = nil }
    window.contentView = scroll
    let text = (0 ..< 48).map { i in
        "Result \(i). " + String(repeating: "A sentence with **literal** words that wrap. ", count: 1 + i % 5)
    }.joined(separator: "\n\n")
    let json = try #require(String(data: JSONEncoder().encode(text), encoding: .utf8))
    let message = #"{"seq":2,"type":"message","message":{"role":"assistant","text":\#(json)}}"#
    try reader.append([sample.start, message, sample.live].joined(separator: "\n"))
    window.displayIfNeeded()
    let target = 23
    let clip = scroll.contentView
    clip.scroll(to: CGPoint(x: 0, y: table.rect(ofRow: target).minY + 8))
    scroll.reflectScrolledClipView(clip)
    NotificationCenter.default.post(name: NSScrollView.didLiveScrollNotification, object: scroll)
    table.layoutSubtreeIfNeeded()
    window.displayIfNeeded()
    try #require(!reader.following)
    let cell = try #require(table.view(atColumn: 0, row: target, makeIfNecessary: true))
    let wideHeight = table.rect(ofRow: target).height

    func check(width: CGFloat) throws {
        scroll.layoutSubtreeIfNeeded()
        table.layoutSubtreeIfNeeded()
        window.displayIfNeeded()
        #expect(table.rows(in: clip.bounds).location == target)
        #expect(abs(clip.bounds.minY - table.rect(ofRow: target).minY - 8) <= 0.5)
        #expect(table.view(atColumn: 0, row: target, makeIfNecessary: false) === cell)
        #expect(table.rect(ofRow: target).height == max(1, ceil(cell.fittingSize.height)))
        if width >= 792 {
            #expect(table.rect(ofRow: target).height == wideHeight)
        }
    }

    for width: CGFloat in [1100, 901, 900, 791, 792, 793, 680, 900] {
        window.setContentSize(NSSize(width: width, height: 330))
        try check(width: width)
    }
    // A view-local appearance change must not leave stale measurements.
    scroll.appearance = NSAppearance(named: .darkAqua)
    scroll.needsLayout = true
    try check(width: 900)
    scroll.appearance = NSAppearance(named: .aqua)
    scroll.needsLayout = true
    try check(width: 900)
    #expect(!window.isVisible && !window.isKeyWindow)
}

@MainActor @Test func `new rows measure at a capped width and rewrap below it`() throws {
    let reader = try Reader()
    let sample = reader.sample
    let scroll = reader.scroll
    let table = reader.table
    let window = NSWindow(
        contentRect: NSRect(x: 0, y: 0, width: 900, height: 420),
        styleMask: .borderless, backing: .buffered, defer: false,
    )
    defer { window.contentView = nil }
    window.contentView = scroll
    try reader.append([
        sample.start,
        #"{"seq":2,"type":"message","message":{"role":"assistant","text":"Short."}}"#,
        sample.live,
    ].joined(separator: "\n"))
    window.displayIfNeeded()
    let initial = table.rect(ofRow: 0).height
    window.setContentSize(NSSize(width: 1100, height: 420))
    window.displayIfNeeded()

    let text = String(repeating: "A new sentence that must wrap into several lines. ", count: 18)
    let json = try #require(String(data: JSONEncoder().encode(text), encoding: .utf8))
    try reader.append(#"{"seq":3,"type":"message","message":{"role":"assistant","text":\#(json)}}"#)
    window.displayIfNeeded()
    try #require(table.numberOfRows == 2)
    let row = 1
    let wide = table.rect(ofRow: row).height
    #expect(wide > initial)
    for width: CGFloat in [900, 792, 640, 1100] {
        window.setContentSize(NSSize(width: width, height: 420))
        scroll.layoutSubtreeIfNeeded()
        table.layoutSubtreeIfNeeded()
        window.displayIfNeeded()
        let cell = try #require(table.view(atColumn: 0, row: row, makeIfNecessary: true))
        #expect(table.rect(ofRow: row).height == max(1, ceil(cell.fittingSize.height)))
        if width >= 792 {
            #expect(table.rect(ofRow: row).height == wide)
        } else {
            #expect(table.rect(ofRow: row).height > wide)
        }
        #expect(reader.following)
    }
    // Detaching the view does not create a new visible measurement context.
    window.contentView = nil
    scroll.needsLayout = true
    scroll.layoutSubtreeIfNeeded()
    window.contentView = scroll
    window.setContentSize(NSSize(width: 900, height: 420))
    scroll.layoutSubtreeIfNeeded()
    table.layoutSubtreeIfNeeded()
    window.displayIfNeeded()
    let cell = try #require(table.view(atColumn: 0, row: row, makeIfNecessary: true))
    #expect(table.rect(ofRow: row).height == max(1, ceil(cell.fittingSize.height)))
    #expect(table.rect(ofRow: row).height == wide)
}

@MainActor @Test func `mixed passive rows keep fresh heights across the content cap`() throws {
    let reader = try Reader()
    let sample = reader.sample
    let scroll = reader.scroll
    let table = reader.table
    let window = NSWindow(
        contentRect: NSRect(x: 0, y: 0, width: 900, height: 620),
        styleMask: .borderless, backing: .buffered, defer: false,
    )
    defer { window.contentView = nil }
    window.contentView = scroll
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
    let json = try #require(String(data: JSONEncoder().encode(text), encoding: .utf8))
    try reader.append([
        sample.start,
        #"{"seq":2,"type":"message","message":{"role":"assistant","text":\#(json)}}"#,
        sample.live,
    ].joined(separator: "\n"))
    window.displayIfNeeded()
    try #require(table.numberOfRows == 5)
    var wide: [CGFloat] = []
    for width: CGFloat in [900, 901, 1100, 791, 792, 793, 680, 900] {
        window.setContentSize(NSSize(width: width, height: 620))
        scroll.layoutSubtreeIfNeeded()
        table.layoutSubtreeIfNeeded()
        window.displayIfNeeded()
        var actual: [CGFloat] = []
        for row in 0 ..< table.numberOfRows {
            let cell = try #require(table.view(atColumn: 0, row: row, makeIfNecessary: true))
            let height = table.rect(ofRow: row).height
            #expect(height == max(1, ceil(cell.fittingSize.height)))
            actual.append(height)
        }
        if width >= 792 {
            if wide.isEmpty {
                wide = actual
            }
            #expect(actual == wide)
        }
    }
}
