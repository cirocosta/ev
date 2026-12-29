import AppKit
@testable import EvAssistant
import EvKit
import Testing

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

@MainActor @Test(arguments: [
    LiveRoom.LineKey(room: .init(room: "another", generation: 1), id: "t1"),
    LiveRoom.LineKey(room: .init(room: "r", generation: 2), id: "t1"),
    LiveRoom.LineKey(room: .init(room: "r", generation: 1), id: "t2"),
], [true, false])
func `matching words in a different spoken line start without the old selection`(
    key: LiveRoom.LineKey, insert: Bool,
) throws {
    let reader = try Reader()
    let window = NSWindow(contentRect: reader.scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
    defer { window.contentView = nil }
    window.contentView = reader.scroll
    let first = LiveRoom.LineKey(room: LiveRoom.Identity(room: "r", generation: 1), id: "t1")
    let words = "Keep this selection."
    let replay = [reader.sample.start, reader.sample.live].joined(separator: "\n")
    try reader.append(replay, captions: [VoiceCaption(key: first, text: words)])
    window.displayIfNeeded()
    let table = reader.table
    let old = try #require(table.view(atColumn: 0, row: 0, makeIfNecessary: true))
    let field = try #require(selectableText(old))
    let checkSelection = try field.select("this")
    try checkSelection()
    let next = VoiceCaption(key: key, text: words)
    if insert {
        let message = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"Saved."}}"#
        try reader.append(message, captions: [next])
    } else {
        try reader.speak(next)
    }
    window.displayIfNeeded()
    let row = insert ? 1 : 0
    let host = try #require(table.view(atColumn: 0, row: row, makeIfNecessary: true))
    #expect(host !== old)
    #expect(field.view.window == nil)
    let replacement = try #require(selectableText(host))
    #expect(replacement.stringValue == words)
    // Asking for a new field editor would change the selection under test.
    if let text = replacement.view as? NSTextField {
        #expect((text.currentEditor()?.selectedRange.length ?? 0) == 0)
    } else {
        #expect(replacement.view.accessibilitySelectedTextRange().length == 0)
        #expect(replacement.view.accessibilitySelectedText() == "")
    }
    #expect(table.rect(ofRow: row).height == ceil(host.fittingSize.height))
    let wrapped = String(repeating: "This new line now wraps. ", count: 12)
    let previous = table.rect(ofRow: row).height
    try reader.speak(VoiceCaption(key: key, text: wrapped))
    window.displayIfNeeded()
    #expect(reader.cell(row) == ObjectIdentifier(host))
    #expect(table.rect(ofRow: row).height > previous)
    #expect(table.rect(ofRow: row).height == ceil(host.fittingSize.height))
}
