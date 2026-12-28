import AppKit
@testable import AssistantKit
@testable import EvAssistant
import EvKit
import SwiftUI
import Testing

@MainActor final class Reader {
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

    func append(_ line: String, captions: [VoiceCaption] = []) throws {
        let view = try #require(try journal.receive(lineage: sample.log, bytes: sample.line(line)))
        show(view, captions)
    }

    func speak(_ caption: VoiceCaption) throws {
        let view = try #require(journal.snapshot)
        show(view, [caption])
    }

    private func show(_ view: Conversation, _ captions: [VoiceCaption]) {
        let binding = Binding(
            get: { [weak self] in self?.following ?? true },
            set: { [weak self] in self?.following = $0 },
        )
        scroll.apply(Timeline(
            view: view, book: book, page: page, selection: .constant(nil), following: binding,
            captions: captions,
        ))
        scroll.layoutSubtreeIfNeeded()
        table.layoutSubtreeIfNeeded()
    }

    func cell(_ row: Int, create: Bool = false) -> ObjectIdentifier? {
        table.view(atColumn: 0, row: row, makeIfNecessary: create).map(ObjectIdentifier.init)
    }
}

@MainActor @Test func `a growing caption reuses its view and measures each wrap`() throws {
    let reader = try Reader()
    let window = NSWindow(contentRect: reader.scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
    defer { window.contentView = nil }
    window.contentView = reader.scroll
    let sample = reader.sample
    let lines = String(repeating: #"One short paragraph.\n\n"#, count: 25)
    let message = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"\#(lines)"}}"#
    let key = LiveRoom.LineKey(room: LiveRoom.Identity(room: "r", generation: 1), id: "t1")
    try reader.append(
        [sample.start, message, sample.live].joined(separator: "\n"),
        captions: [VoiceCaption(key: key, text: "Hello")],
    )
    window.displayIfNeeded()
    let row = reader.table.numberOfRows - 1
    let cell = try #require(reader.table.view(atColumn: 0, row: row, makeIfNecessary: true))
    let first = reader.table.rect(ofRow: row)
    let words = "Hello. " + String(repeating: "Another bit of the transcript. ", count: 5)
    try reader.speak(VoiceCaption(key: key, text: words))
    window.displayIfNeeded()
    #expect(reader.cell(row) == ObjectIdentifier(cell))
    #expect(reader.table.rect(ofRow: row).height > first.height)
    #expect(abs(reader.scroll.contentView.bounds.maxY - reader.table.frame.height) < 1)
    try reader.speak(VoiceCaption(key: key, text: "Corrected."))
    window.displayIfNeeded()
    #expect(reader.cell(row) == ObjectIdentifier(cell))
    #expect(reader.table.rect(ofRow: row) == first)
    #expect(selectableText(cell)?.stringValue == "Corrected.")
}

@MainActor @Test(arguments: [510.0, 900.0])
func `changing a caption leaves the selected paragraph alone`(width: CGFloat) throws {
    let reader = try Reader()
    let window = NSWindow(
        contentRect: NSRect(x: 0, y: 0, width: width, height: 420),
        styleMask: .borderless, backing: .buffered, defer: false,
    )
    defer { window.contentView = nil }
    window.contentView = reader.scroll
    let line = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"Keep this selection."}}"#
    let key = LiveRoom.LineKey(room: LiveRoom.Identity(room: "r", generation: 1), id: "t1")
    try reader.append(
        [reader.sample.start, line, reader.sample.live].joined(separator: "\n"),
        captions: [VoiceCaption(key: key, text: "Hello")],
    )
    window.displayIfNeeded()
    let table = reader.table
    let paragraph = try #require(table.view(atColumn: 0, row: 0, makeIfNecessary: true))
    let field = try #require(selectableText(paragraph))
    let checkSelection = try field.select("this")
    let caption = try #require(table.view(atColumn: 0, row: 1, makeIfNecessary: true))
    let initial = table.rect(ofRow: 1).height
    for words in ["Hello again", String(repeating: "This transcript wraps. ", count: 10), "Done"] {
        try reader.speak(VoiceCaption(key: key, text: words))
        window.displayIfNeeded()
        #expect(reader.cell(0) == ObjectIdentifier(paragraph))
        #expect(reader.cell(1) == ObjectIdentifier(caption))
        #expect(selectableText(paragraph)?.view === field.view)
        try checkSelection()
        #expect(selectableText(caption)?.stringValue == words)
        let height = table.rect(ofRow: 1).height
        #expect(height == ceil(caption.fittingSize.height))
        #expect(words.count > 20 ? height > initial : height == initial)
    }
}

@MainActor @Test(arguments: [true, false])
func `saving a spoken line preserves the feed position and bubble size`(mine: Bool) throws {
    let reader = try Reader()
    let window = NSWindow(contentRect: reader.scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
    defer { window.contentView = nil }
    window.contentView = reader.scroll
    let text = "A spoken line that wraps when the sidebar opens. Do the previous messages stay where they were?"
    let role = mine ? "user" : "assistant"
    let id = LiveRoom.LineKey(room: LiveRoom.Identity(room: "r", generation: 1), id: "t1")
    let caption = VoiceCaption(key: id, text: text, mine: mine)
    let lines = String(repeating: #"One short paragraph.\n\n"#, count: 25)
    let message = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"\#(lines)"}}"#
    let start = #"{"seq":3,"type":"voice","voice":{"action":"start"}}"#
    let replay = [reader.sample.start, message, start, reader.sample.live].joined(separator: "\n")
    try reader.append(replay, captions: [caption])
    window.displayIfNeeded()
    let row = reader.table.numberOfRows - 1
    let previous = try #require(reader.cell(row - 1))
    let bounds = reader.scroll.contentView.bounds
    let rect = reader.table.rect(ofRow: row)
    try #require(bounds.minY > 0)
    let saved = #"{"seq":4,"type":"voice","voice":{"action":"utterance","role":"\#(role)","text":"\#(text)","#
        + #""room":"r","generation":1,"utterance_id":"t1"}}"#
    try reader.append(saved)
    window.displayIfNeeded()
    #expect(reader.table.numberOfRows == row + 1)
    #expect(reader.cell(row - 1) == previous)
    #expect(reader.scroll.contentView.bounds == bounds)
    #expect(reader.table.rect(ofRow: row) == rect)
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
    let checkSelection = try field.select("ready")
    try checkSelection()

    for width: CGFloat in [680, 900, 901, 793, 792, 791, 510] {
        window.setContentSize(NSSize(width: width, height: 330))
        window.displayIfNeeded()
        try #require(reader.table.view(atColumn: 0, row: 0, makeIfNecessary: false) === cell)
        let current = try #require(selectableText(cell))
        try #require(current.view === field.view)
        #expect(current.stringValue == "Status: ready to review.")
        try checkSelection()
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

@MainActor @Test func `a streamed reply keeps selected captions and the progress row`() throws {
    let reader = try Reader()
    let window = NSWindow(contentRect: reader.scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
    defer { window.contentView = nil }
    window.contentView = reader.scroll
    let sample = reader.sample
    let room = LiveRoom.Identity(room: "r", generation: 1)
    let captions = [
        VoiceCaption(key: LiveRoom.LineKey(room: room, id: "t1"), text: "Keep this selection."),
        VoiceCaption(key: LiveRoom.LineKey(room: room, id: "t2"), text: "A short reply.", mine: true),
    ]
    let turn = #"{"seq":2,"type":"turn.start","turn_start":{"id":"a"}}"#
    let text = #"{"type":"text","text":{"turn":"a","offset":0,"delta":"First."}}"#
    try reader.append([sample.start, turn, sample.live, text].joined(separator: "\n"), captions: captions)
    window.displayIfNeeded()
    let table = reader.table
    try #require(table.numberOfRows == 4)
    let tail = try (1 ... 3).map { row in
        try #require(table.view(atColumn: 0, row: row, makeIfNecessary: true))
    }
    let field = try #require(selectableText(tail[0]))
    let checkSelection = try field.select("this")
    let extra = #"{"type":"text","text":{"turn":"a","offset":6,"delta":"\n\nSecond."}}"#
    let saved = #"{"seq":3,"type":"message","message":{"role":"assistant","text":"Saved."}}"#
    for (line, first) in [(extra, 2), (saved, 1)] {
        try reader.append(line, captions: captions)
        window.displayIfNeeded()
        try #require(table.numberOfRows == first + tail.count)
        for (offset, cell) in tail.enumerated() {
            let row = first + offset
            #expect(reader.cell(row) == ObjectIdentifier(cell))
            #expect(table.rect(ofRow: row).height == ceil(cell.fittingSize.height))
        }
        try checkSelection()
    }
}

@MainActor @Test func `a reader stays on the same caption as earlier paragraphs arrive`() throws {
    let reader = try Reader()
    let scroll = reader.scroll
    let window = NSWindow(contentRect: scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
    defer { window.contentView = nil }
    window.contentView = scroll
    let room = LiveRoom.Identity(room: "r", generation: 1)
    let captions = (0 ..< 12).map { i in
        VoiceCaption(key: LiveRoom.LineKey(room: room, id: "t\(i)"), text: "Caption \(i).")
    }
    let first = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"First."}}"#
    try reader.append([reader.sample.start, first, reader.sample.live].joined(separator: "\n"), captions: captions)
    window.displayIfNeeded()
    let table = reader.table
    let clip = scroll.contentView
    clip.scroll(to: CGPoint(x: 0, y: table.rect(ofRow: 3).minY + 9))
    scroll.reflectScrolledClipView(clip)
    NotificationCenter.default.post(name: NSScrollView.didLiveScrollNotification, object: scroll)
    window.displayIfNeeded()
    try #require(!reader.following)
    let cell = try #require(reader.cell(3, create: true))
    let offset = clip.bounds.minY - table.rect(ofRow: 3).minY
    try #require(offset > 0 && offset < table.rect(ofRow: 3).height)
    let more = #"{"seq":3,"type":"message","message":{"role":"assistant","text":"Second.\n\nThird."}}"#
    try reader.append(more, captions: captions)
    window.displayIfNeeded()
    #expect(reader.cell(5) == cell)
    #expect(abs(clip.bounds.minY - table.rect(ofRow: 5).minY - offset) <= 0.5)
    #expect(!reader.following)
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
