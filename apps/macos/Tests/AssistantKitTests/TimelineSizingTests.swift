import AppKit
@testable import AssistantKit
@testable import EvAssistant
import Testing

private extension Reader {
    func wideWindow(height: CGFloat) -> NSWindow {
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 900, height: height),
            styleMask: .borderless, backing: .buffered, defer: false,
        )
        window.contentView = scroll
        return window
    }

    func settle(in window: NSWindow) {
        scroll.layoutSubtreeIfNeeded()
        table.layoutSubtreeIfNeeded()
        window.displayIfNeeded()
    }

    var narrowSize: NSSize {
        NSSize(width: 544, height: 420)
    }

    func readNearEnd(in window: NSWindow) throws -> (row: Int, offset: CGFloat) {
        window.setContentSize(narrowSize)
        try wrappingMessages(in: window)
        let clip = scroll.contentView
        clip.scroll(to: CGPoint(x: 0, y: clip.bounds.minY - 30))
        scroll.reflectScrolledClipView(clip)
        NotificationCenter.default.post(name: NSScrollView.didLiveScrollNotification, object: scroll)
        settle(in: window)
        try #require(!following)
        let row = table.rows(in: clip.bounds).location
        return (row, clip.bounds.minY - table.rect(ofRow: row).minY)
    }

    func wrappingMessages(in window: NSWindow, count: Int = 52) throws {
        let lines = (0 ..< count).map { n in
            "Row \(n). " + String(repeating: "A sentence with words that wrap. ", count: 6)
        }.joined(separator: #"\n\n"#)
        let message = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"\#(lines)"}}"#
        try append([sample.start, message, sample.live].joined(separator: "\n"))
        settle(in: window)
        try #require(following)
        try #require(abs(scroll.contentView.bounds.maxY - table.frame.height) <= 0.5)
    }
}

@MainActor @Test func `scrolling to a row without a wheel event stops following new messages`() throws {
    let reader = try Reader()
    let window = reader.wideWindow(height: 420)
    defer { window.contentView = nil }
    try reader.wrappingMessages(in: window)
    let clip = reader.scroll.contentView
    reader.table.scrollRowToVisible(0)
    try #require(clip.bounds.minY <= 0.5)
    reader.scroll.needsLayout = true
    reader.settle(in: window)
    #expect(!reader.following)
    #expect(clip.bounds.minY <= 0.5)
    try reader.append(#"{"seq":3,"type":"message","message":{"role":"assistant","text":"A new answer."}}"#)
    reader.settle(in: window)
    #expect(clip.bounds.minY <= 0.5)
    #expect(!reader.following)

    reader.table.scrollRowToVisible(reader.table.numberOfRows - 1)
    reader.settle(in: window)
    #expect(reader.following)
    #expect(abs(clip.bounds.maxY - reader.table.frame.height) <= 0.5)
}

@MainActor @Test func `resizing the viewport keeps a reader at the end pinned`() throws {
    let reader = try Reader()
    let window = reader.wideWindow(height: 420)
    defer { window.contentView = nil }
    try reader.wrappingMessages(in: window)
    for size in [
        NSSize(width: 900, height: 310), NSSize(width: 900, height: 440),
        NSSize(width: 510, height: 330), NSSize(width: 730, height: 310),
    ] {
        window.setContentSize(size)
        reader.settle(in: window)
        #expect(reader.following)
        #expect(abs(reader.scroll.contentView.bounds.maxY - reader.table.frame.height) <= 0.5)
    }
}

@MainActor @Test func `restore a reader near the end after a sidebar or height change`() throws {
    let reader = try Reader()
    let window = reader.wideWindow(height: 420)
    defer { window.contentView = nil }
    let (row, offset) = try reader.readNearEnd(in: window)
    let clip = reader.scroll.contentView
    let table = reader.table
    let narrow = reader.narrowSize
    for expanded in [
        NSSize(width: 780, height: 420), NSSize(width: 714, height: 420),
        NSSize(width: 544, height: 560), NSSize(width: 880, height: 510),
        NSSize(width: 820, height: 870),
    ] {
        window.setContentSize(expanded)
        reader.settle(in: window)
        try #require(abs(clip.bounds.maxY - table.frame.height) <= 0.5)
        window.setContentSize(narrow)
        reader.settle(in: window)
        let actual = clip.bounds.minY - table.rect(ofRow: row).minY
        try #require(abs(actual - offset) <= 0.5, "wanted \(offset), got \(actual)")
        #expect(!reader.following)
    }
}

@MainActor @Test(arguments: [0.0, 8.0])
func `restore the offset in a paragraph that briefly fits on fewer lines`(pastEnd: CGFloat) throws {
    let reader = try Reader()
    let window = reader.wideWindow(height: 420)
    defer { window.contentView = nil }
    let narrow = NSSize(width: 510, height: 420)
    try reader.wrappingMessages(in: window)
    let clip = reader.scroll.contentView
    let table = reader.table
    let row = table.numberOfRows / 2
    table.scrollRowToVisible(row)
    reader.settle(in: window)
    let offset = table.rect(ofRow: row).height + pastEnd
    window.setContentSize(narrow)
    reader.settle(in: window)
    try #require(table.rect(ofRow: row).height > offset)
    clip.scroll(to: CGPoint(x: 0, y: table.rect(ofRow: row).minY + offset))
    reader.settle(in: window)
    try #require(!reader.following)
    try #require(abs(clip.bounds.minY - table.rect(ofRow: row).minY - offset) <= 0.5)
    window.setContentSize(NSSize(width: 900, height: 420))
    reader.settle(in: window)
    try #require(table.rect(ofRow: row).height == offset - pastEnd)
    try #require(table.frame.height - clip.bounds.maxY > 420)
    window.setContentSize(narrow)
    reader.settle(in: window)
    #expect(abs(clip.bounds.minY - table.rect(ofRow: row).minY - offset) <= 0.5)
    #expect(!reader.following)
}

@MainActor @Test func `new text after a resize leaves a clamped reader alone`() throws {
    let reader = try Reader()
    let window = reader.wideWindow(height: 420)
    defer { window.contentView = nil }
    let (row, offset) = try reader.readNearEnd(in: window)
    let clip = reader.scroll.contentView
    let table = reader.table
    let narrow = reader.narrowSize
    window.setContentSize(NSSize(width: 780, height: 420))
    reader.settle(in: window)
    try #require(abs(clip.bounds.maxY - table.frame.height) <= 0.5)
    let y = clip.bounds.minY - table.rect(ofRow: row).minY
    let more = String(repeating: #"Another line.\n\n"#, count: 15)
    try reader.append(#"{"seq":3,"type":"message","message":{"role":"assistant","text":"\#(more)"}}"#)
    reader.scroll.needsLayout = true
    reader.settle(in: window)
    #expect(abs(clip.bounds.minY - table.rect(ofRow: row).minY - y) <= 0.5)
    #expect(!reader.following)
    // Neither wrapping the draft nor a small window adjustment restores
    // the width we had before closing the sidebar.
    for size in [
        NSSize(width: 780, height: 402), NSSize(width: 781, height: 402),
        NSSize(width: 779, height: 402),
    ] {
        window.setContentSize(size)
        reader.settle(in: window)
        #expect(abs(clip.bounds.minY - table.rect(ofRow: row).minY - y) <= 0.5)
    }
    window.setContentSize(narrow)
    reader.settle(in: window)
    #expect(abs(clip.bounds.minY - table.rect(ofRow: row).minY - offset) <= 0.5)
}

@MainActor @Test(arguments: [true, false])
func `new navigation supersedes a clamped position`(latest: Bool) throws {
    let reader = try Reader()
    let window = reader.wideWindow(height: 420)
    defer { window.contentView = nil }
    _ = try reader.readNearEnd(in: window)
    window.setContentSize(NSSize(width: 780, height: 420))
    reader.settle(in: window)
    let clip = reader.scroll.contentView
    try #require(abs(clip.bounds.maxY - reader.table.frame.height) <= 0.5)
    if latest {
        reader.following = true
        try reader.append(#"{"seq":3,"type":"message","message":{"role":"assistant","text":"A new answer."}}"#)
    } else {
        reader.table.scrollRowToVisible(0)
    }
    reader.settle(in: window)
    window.setContentSize(reader.narrowSize)
    reader.settle(in: window)
    #expect(reader.following == latest)
    if latest {
        #expect(abs(clip.bounds.maxY - reader.table.frame.height) <= 0.5)
    } else {
        #expect(abs(clip.bounds.minY) <= 0.5)
    }
}

@MainActor @Test func `saving a live reply during reflow preserves the original paragraph`() throws {
    let reader = try Reader()
    let window = reader.wideWindow(height: 420)
    defer { window.contentView = nil }
    window.setContentSize(reader.narrowSize)
    let turn = #"{"seq":2,"type":"turn.start","turn_start":{"id":"a"}}"#
    let text = String(repeating: #"Six words in a sentence. "#, count: 9)
    let lines = (0 ..< 32).map { "Row \($0). " + text }.joined(separator: #"\n\n"#)
    let delta = #"{"type":"text","text":{"turn":"a","offset":0,"delta":"\#(lines)"}}"#
    try reader.append([reader.sample.start, turn, reader.sample.live, delta].joined(separator: "\n"))
    reader.settle(in: window)
    let table = reader.table
    let clip = reader.scroll.contentView
    try #require(table.numberOfRows > 30)
    clip.scroll(to: CGPoint(x: 0, y: clip.bounds.minY - 30))
    reader.settle(in: window)
    let row = table.rows(in: clip.bounds).location
    let offset = clip.bounds.minY - table.rect(ofRow: row).minY
    window.setContentSize(NSSize(width: 780, height: 420))
    reader.settle(in: window)
    try #require(abs(clip.bounds.maxY - table.frame.height) <= 0.5)
    try reader.append(#"{"seq":3,"type":"message","message":{"role":"assistant","text":"\#(lines)"}}"#)
    reader.settle(in: window)
    window.setContentSize(reader.narrowSize)
    reader.settle(in: window)
    #expect(abs(clip.bounds.minY - table.rect(ofRow: row).minY - offset) <= 0.5)
}

@MainActor @Test func `ending a turn cannot leave a resize position behind`() throws {
    let reader = try Reader()
    let window = reader.wideWindow(height: 420)
    defer { window.contentView = nil }
    try reader.wrappingMessages(in: window)
    try reader.append(#"{"seq":3,"type":"turn.start","turn_start":{"id":"a"}}"#)
    reader.settle(in: window)
    let table = reader.table
    let clip = reader.scroll.contentView
    clip.scroll(to: CGPoint(x: 0, y: clip.bounds.minY - 10))
    reader.settle(in: window)
    try #require(!reader.following)
    try reader.append(#"{"seq":4,"type":"turn.end","turn_end":{"id":"a","status":"done"}}"#)
    reader.settle(in: window)
    try #require(abs(clip.bounds.maxY - table.frame.height) <= 0.5)
    let row = table.rows(in: clip.bounds).location
    let y = clip.bounds.minY - table.rect(ofRow: row).minY
    try reader.append(#"{"seq":5,"type":"message","message":{"role":"assistant","text":"A new answer."}}"#)
    window.setContentSize(NSSize(width: 900, height: 402))
    reader.settle(in: window)
    #expect(abs(clip.bounds.minY - table.rect(ofRow: row).minY - y) <= 0.5)
}

@MainActor @Test func `a far jump into estimated rows stays put without a wheel`() throws {
    let reader = try Reader()
    let window = reader.wideWindow(height: 420)
    defer { window.contentView = nil }
    try reader.wrappingMessages(in: window, count: 1400)
    let table = reader.table
    let clip = reader.scroll.contentView
    table.scrollRowToVisible(600)
    try #require(NSLocationInRange(600, table.rows(in: clip.bounds)))
    let y = clip.bounds.minY - table.rect(ofRow: 600).minY
    reader.scroll.needsLayout = true
    reader.settle(in: window)
    let follows = reader.following
    #expect(!follows)
    #expect(abs(clip.bounds.minY - table.rect(ofRow: 600).minY - y) <= 0.5)

    table.scrollRowToVisible(table.numberOfRows - 1)
    reader.settle(in: window)
    let returned = reader.following
    #expect(returned)
    #expect(abs(clip.bounds.maxY - table.frame.height) <= 0.5)
}

@MainActor @Test func `intermediate sizes do not replace the original reading position`() throws {
    let reader = try Reader()
    let window = reader.wideWindow(height: 420)
    defer { window.contentView = nil }
    let (row, offset) = try reader.readNearEnd(in: window)
    let clip = reader.scroll.contentView
    let table = reader.table
    for size in [
        NSSize(width: 600, height: 420), NSSize(width: 680, height: 420),
        NSSize(width: 780, height: 420), NSSize(width: 780, height: 0),
        NSSize(width: 780, height: 420), NSSize(width: 0, height: 420),
        NSSize(width: 700, height: 420), NSSize(width: 620, height: 420), reader.narrowSize,
    ] {
        reader.scroll.setFrameSize(size)
        reader.settle(in: window)
        try #require(clip.bounds.size == size)
        if size.width <= 0 || size.height <= 0 {
            continue
        }
        let target = min(table.rect(ofRow: row).minY + offset, table.frame.height - size.height)
        #expect(abs(clip.bounds.minY - target) <= 0.5, "width \(size.width)")
        let visible = table.rows(in: clip.bounds)
        for i in visible.location ..< NSMaxRange(visible) {
            let cell = try #require(table.view(atColumn: 0, row: i, makeIfNecessary: false))
            #expect(table.rect(ofRow: i).height == ceil(cell.fittingSize.height))
        }
    }
    #expect(abs(clip.bounds.minY - table.rect(ofRow: row).minY - offset) <= 0.5)
}

@MainActor @Test func `a short reply between two resizes cannot drag the reader along`() throws {
    let reader = try Reader()
    let window = reader.wideWindow(height: 420)
    defer { window.contentView = nil }
    let (row, offset) = try reader.readNearEnd(in: window)
    let clip = reader.scroll.contentView
    let table = reader.table
    let wide = NSSize(width: 780, height: 420)
    window.setContentSize(wide)
    reader.settle(in: window)
    try #require(abs(clip.bounds.maxY - table.frame.height) <= 0.5)
    let atEdge = clip.bounds.minY - table.rect(ofRow: row).minY
    try reader.append(#"{"seq":3,"type":"message","message":{"role":"assistant","text":"One more line."}}"#)
    reader.settle(in: window)
    try #require(table.frame.height - clip.bounds.maxY > 0.5)
    window.setContentSize(NSSize(width: 780, height: 560))
    reader.settle(in: window)
    try #require(abs(clip.bounds.maxY - table.frame.height) <= 0.5)
    window.setContentSize(wide)
    reader.settle(in: window)
    #expect(abs(clip.bounds.minY - table.rect(ofRow: row).minY - atEdge) <= 0.5)
    window.setContentSize(reader.narrowSize)
    reader.settle(in: window)
    #expect(abs(clip.bounds.minY - table.rect(ofRow: row).minY - offset) <= 0.5)
}

@MainActor @Test func `a shortened paragraph unwraps at each width during a drag`() throws {
    let reader = try Reader()
    let window = reader.wideWindow(height: 420)
    defer { window.contentView = nil }
    let clip = reader.scroll.contentView
    let table = reader.table
    window.setContentSize(reader.narrowSize)
    let body = String(repeating: "Long paragraphs wrap onto several lines. ", count: 32)
    let tail = String(repeating: #"\n\nAnother paragraph."#, count: 16)
    let message = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"\#(body)\#(tail)"}}"#
    try reader.append([reader.sample.start, message, reader.sample.live].joined(separator: "\n"))
    reader.settle(in: window)
    table.scrollRowToVisible(0)
    reader.settle(in: window)
    let offset = table.rect(ofRow: 0).height - 8
    clip.scroll(to: CGPoint(x: 0, y: offset))
    reader.settle(in: window)
    try #require(!reader.following && abs(clip.bounds.minY - offset) <= 0.5)
    for width: CGFloat in [780, 720, 680, 640, 580, 548, 545, 544] {
        window.setContentSize(NSSize(width: width, height: 420))
        reader.settle(in: window)
        let target = min(offset, table.rect(ofRow: 0).maxY)
        #expect(abs(clip.bounds.minY - target) <= 0.5, "width \(width)")
    }
}

@MainActor @Test func `dragging back from a taller window restores the reader one step at a time`() throws {
    let reader = try Reader()
    let window = reader.wideWindow(height: 420)
    defer { window.contentView = nil }
    let (row, offset) = try reader.readNearEnd(in: window)
    let clip = reader.scroll.contentView
    let table = reader.table
    for height: CGFloat in [560, 540, 520, 500, 480, 460, 440, 420] {
        window.setContentSize(NSSize(width: 544, height: height))
        reader.settle(in: window)
        let target = min(table.rect(ofRow: row).minY + offset, table.frame.height - height)
        #expect(abs(clip.bounds.minY - target) <= 0.5, "height \(height)")
    }
}

@MainActor @Test func `a second resize can clamp a reader already at the edge`() throws {
    let reader = try Reader()
    let window = reader.wideWindow(height: 420)
    defer { window.contentView = nil }
    let (row, offset) = try reader.readNearEnd(in: window)
    let clip = reader.scroll.contentView
    let table = reader.table
    for height: CGFloat in [402, 420, 402] {
        window.setContentSize(NSSize(width: 780, height: height))
        reader.settle(in: window)
        #expect(abs(clip.bounds.maxY - table.frame.height) <= 0.5)
    }
    window.setContentSize(reader.narrowSize)
    reader.settle(in: window)
    #expect(abs(clip.bounds.minY - table.rect(ofRow: row).minY - offset) <= 0.5)
}

@MainActor @Test func `a width that has already returned does not trigger another restore`() throws {
    let reader = try Reader()
    let window = reader.wideWindow(height: 420)
    defer { window.contentView = nil }
    let (row, offset) = try reader.readNearEnd(in: window)
    let clip = reader.scroll.contentView
    let table = reader.table
    for size in [
        NSSize(width: 780, height: 420), NSSize(width: 780, height: 560),
        NSSize(width: 544, height: 560),
    ] {
        window.setContentSize(size)
        reader.settle(in: window)
        try #require(abs(clip.bounds.maxY - table.frame.height) <= 0.5)
    }
    let here = table.rows(in: clip.bounds).location
    let top = clip.bounds.minY - table.rect(ofRow: here).minY
    let more = String(repeating: #"Another line.\n\n"#, count: 15)
    try reader.append(#"{"seq":3,"type":"message","message":{"role":"assistant","text":"\#(more)"}}"#)
    reader.settle(in: window)
    window.setContentSize(NSSize(width: 780, height: 560))
    reader.settle(in: window)
    #expect(abs(clip.bounds.minY - table.rect(ofRow: here).minY - top) <= 0.5)
    window.setContentSize(reader.narrowSize)
    reader.settle(in: window)
    #expect(abs(clip.bounds.minY - table.rect(ofRow: row).minY - offset) <= 0.5)
}

@MainActor @Test func `wide resizing preserves the measured row and anchor across the content cap`() throws {
    let reader = try Reader()
    let sample = reader.sample
    let scroll = reader.scroll
    let table = reader.table
    let window = reader.wideWindow(height: 330)
    defer { window.contentView = nil }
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
        reader.settle(in: window)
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
    let window = reader.wideWindow(height: 420)
    defer { window.contentView = nil }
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
        reader.settle(in: window)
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
    reader.settle(in: window)
    let cell = try #require(table.view(atColumn: 0, row: row, makeIfNecessary: true))
    #expect(table.rect(ofRow: row).height == max(1, ceil(cell.fittingSize.height)))
    #expect(table.rect(ofRow: row).height == wide)
}

@MainActor @Test func `mixed passive rows keep fresh heights across the content cap`() throws {
    let reader = try Reader()
    let sample = reader.sample
    let table = reader.table
    let window = reader.wideWindow(height: 620)
    defer { window.contentView = nil }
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
        reader.settle(in: window)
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

@MainActor @Test func `wide list resize translates the capped host without changing its content`() throws {
    let reader = try Reader()
    let window = reader.wideWindow(height: 420)
    defer { window.contentView = nil }
    let text = (0 ..< 100).map { "- Item \($0) with selectable text." }.joined(separator: #"\n"#)
    let message = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"\#(text)"}}"#
    try reader.append([reader.sample.start, message, reader.sample.live].joined(separator: "\n"))
    let clip = reader.scroll.contentView
    clip.scroll(to: .zero)
    reader.scroll.reflectScrolledClipView(clip)
    reader.settle(in: window)
    let cell = try #require(reader.table.view(atColumn: 0, row: 0, makeIfNecessary: true))
    let host = try #require(cell.subviews.first)
    let textView = try #require(selectableText(cell, containing: "Item 0"))
    let check = try textView.select("selectable")
    let height = reader.table.rect(ofRow: 0).height
    let width = host.frame.width
    let position = host.frame.minX
    #expect(width == 792)
    let scale = window.backingScaleFactor
    func centeredOrigin() -> CGFloat {
        ((cell.bounds.width - width) / 2 * scale).rounded() / scale
    }
    #expect(abs(position - centeredOrigin()) <= 0.001)

    for expanded: CGFloat in [1020, 941, 900, 901] {
        window.setContentSize(NSSize(width: expanded, height: 420))
        reader.settle(in: window)
        #expect(reader.table.view(atColumn: 0, row: 0, makeIfNecessary: true) === cell)
        #expect(cell.subviews.first === host)
        #expect(host.frame.width == width)
        #expect(abs(host.frame.minX - centeredOrigin()) <= 0.001)
        #expect(reader.table.rect(ofRow: 0).height == height)
        try check()
    }
}
