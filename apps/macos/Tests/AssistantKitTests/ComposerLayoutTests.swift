import AppKit
@testable import AssistantKit
import Testing

/// TextKit can report the correct visible range while the text view
/// clips every glyph. Sample the transparent editor away from its edges.
@MainActor private func drawsLines(in field: NSView) throws -> Bool {
    let rect = field.bounds.insetBy(dx: 24, dy: 8)
    let image = try #require(field.bitmapImageRepForCachingDisplay(in: rect))
    field.cacheDisplay(in: rect, to: image)
    func ink(in band: Range<Int>) -> Bool {
        for y in stride(from: band.lowerBound, to: band.upperBound, by: 6) {
            for x in stride(from: 0, to: image.pixelsWide, by: 6) {
                if let color = image.colorAt(x: x, y: y), color.alphaComponent > 0.5 {
                    return true
                }
            }
        }
        return false
    }
    let third = image.pixelsHigh / 3
    return ink(in: 0 ..< third) && ink(in: 2 * third ..< image.pixelsHigh)
}

@MainActor @Test(arguments: [false, true])
func `a long composer shows ten whole lines after typing or restoring a draft`(restored: Bool) throws {
    let ui = try DraftWindow(width: 600)
    defer { ui.window.contentView = nil }
    let text = (1 ... 17).map { "Line \($0)" }.joined(separator: "\n")
    if restored {
        ui.draft.text = text
        ui.settle()
    } else {
        ui.type(text)
    }
    ui.type(".")
    let editor = ui.editor
    let first = (text as NSString).range(of: "Line 8")
    let top = editor.firstRect(forCharacterRange: first, actualRange: nil)
    let caret = editor.firstRect(forCharacterRange: editor.selectedRange(), actualRange: nil)
    let visible = ui.window.convertToScreen(ui.field.convert(ui.field.bounds, to: nil))
    #expect(abs(top.maxY - visible.maxY) <= 1)
    #expect(abs(caret.minY - visible.minY) <= 1)
}

@MainActor @Test func `a long composer follows a visible end but leaves a reader at the top`() throws {
    let ui = try DraftWindow(width: 780)
    defer { ui.window.contentView = nil }
    let editor = ui.editor
    ui.type(String(repeating: "The composer should keep the last line in view. ", count: 40) + "Here")
    let end = editor.selectedRange()
    for reading in [false, true] {
        if reading {
            editor.scroll(NSPoint.zero)
            ui.settle()
        }
        for width: CGFloat in [372, 600, 432, 780] {
            ui.window.setContentSize(NSSize(width: width, height: 480))
            ui.settle()
            #expect(editor.selectedRange() == end)
            if reading {
                #expect(editor.visibleRect.minY == 0)
            } else {
                let last = editor.firstRect(forCharacterRange: end, actualRange: nil)
                let visible = ui.window.convertToScreen(ui.field.convert(ui.field.bounds, to: nil))
                #expect(last.height >= 15)
                #expect(abs(last.minY - visible.minY) <= 1)
                #expect(try drawsLines(in: ui.field))
            }
        }
    }
}

@MainActor @Test(arguments: [0, 5])
func `wrapping preserves a visible caret or selection within a long draft`(length: Int) throws {
    let ui = try DraftWindow(width: 780)
    defer { ui.window.contentView = nil }
    let line = "Read this short message with one longer thought, then keep going. "
    let editor = ui.editor
    ui.type(String(repeating: line + "\n", count: 20) + "Typing")
    let selection = NSRange(location: (line.utf16.count + 1) * 13 + 14, length: length)
    editor.setSelectedRange(selection)
    editor.scrollRangeToVisible(selection)
    ui.settle()
    let initial = editor.firstRect(forCharacterRange: selection, actualRange: nil)
    try #require(initial.height >= 15)
    for width: CGFloat in [510, 372, 500, 510, 540, 780] {
        ui.window.setContentSize(NSSize(width: width, height: 480))
        ui.settle()
        #expect(editor.selectedRange() == selection)
        let current = editor.firstRect(forCharacterRange: selection, actualRange: nil)
        #expect(abs(initial.minY - current.minY) <= 1)
    }
}

@MainActor @Test func `the composer paints the lines around the caret after opening a sidebar`() throws {
    let ui = try DraftWindow(width: 780)
    defer { ui.window.contentView = nil }
    let editor = ui.editor
    let text = (1 ... 40).map {
        "Line \($0). Keep this thought in view as it wraps and the window changes size."
    }.joined(separator: "\n")
    ui.type(text + "\nOne last thing.")
    let line = (text as NSString).range(of: "Line 37.")
    let caret = NSRange(location: line.location + 12, length: 0)
    editor.setSelectedRange(caret)
    ui.settle()
    let initial = editor.firstRect(forCharacterRange: caret, actualRange: nil)
    for width: CGFloat in [544, 780, 416, 780] {
        ui.window.setContentSize(NSSize(width: width, height: 480))
        ui.settle()
        // firstRect can report the right position in a blank viewport.
        #expect(editor.accessibilityVisibleCharacterRange().contains(caret.location))
        let current = editor.firstRect(forCharacterRange: caret, actualRange: nil)
        #expect(abs(initial.minY - current.minY) <= 1)
        #expect(try drawsLines(in: ui.field))
    }
}

@MainActor @Test(arguments: [false, true])
func `resizing keeps the line in view when the caret is offscreen`(atEnd: Bool) throws {
    let ui = try DraftWindow(width: 780)
    defer { ui.window.contentView = nil }
    let line = "A thought that wraps differently when toggling a sidebar. "
    let text = (1 ... 60).map { "Line \($0) " + String(repeating: line, count: 1 + $0 % 6) }
    ui.type(text.joined(separator: "\n"))
    let editor = ui.editor
    if !atEnd {
        editor.setSelectedRange(NSRange(location: editor.string.utf16.count / 2, length: 0))
        editor.scrollRangeToVisible(editor.selectedRange())
        ui.settle()
    }
    let selection = editor.selectedRange()
    for top: CGFloat in [600, 1205] {
        editor.scroll(NSPoint(x: 0, y: top))
        ui.settle()
        let point = NSPoint(x: 10, y: editor.visibleRect.minY + 20)
        let location = editor.characterIndexForInsertion(at: point)
        let reading = NSRange(location: location, length: 0)
        let original = editor.firstRect(forCharacterRange: reading, actualRange: nil)
        try #require(original.height >= 15)
        for width: CGFloat in [544, 416, 780, 416, 544, 780] {
            ui.window.setContentSize(NSSize(width: width, height: 480))
            ui.settle()
            editor.needsLayout = true
            ui.settle()
            let current = editor.firstRect(forCharacterRange: reading, actualRange: nil)
            #expect(editor.selectedRange() == selection)
            #expect(abs(current.minY - original.minY) <= 1)
        }
    }
}

@MainActor @Test func `the last draft line stays visible after paging away from the caret`() throws {
    let ui = try DraftWindow(width: 780)
    defer { ui.window.contentView = nil }
    let paragraph = String(repeating: "A thought that wraps when opening a sidebar. ", count: 7)
    let text = String(repeating: paragraph + "\n", count: 50) + "Final thought."
    ui.type(text)
    let editor = ui.editor
    let selection = NSRange(location: text.utf16.count / 2, length: 0)
    editor.setSelectedRange(selection)
    editor.scrollRangeToVisible(selection)
    ui.settle()

    let end = NSRange(location: text.utf16.count, length: 0)
    editor.scrollRangeToVisible(end)
    ui.settle()
    editor.scroll(NSPoint(x: 0, y: editor.bounds.height - editor.visibleRect.height))
    ui.settle()
    try #require(editor.firstRect(forCharacterRange: end, actualRange: nil).height >= 15)
    for width: CGFloat in [544, 780, 416, 780] {
        ui.window.setContentSize(NSSize(width: width, height: 480))
        ui.settle()
        #expect(editor.selectedRange() == selection)
        #expect(abs(editor.bounds.maxY - editor.visibleRect.maxY) <= 1)
        #expect(editor.firstRect(forCharacterRange: end, actualRange: nil).height >= 15)
    }
}

@MainActor @Test func `a block of short lines stays put between long paragraphs`() throws {
    let ui = try DraftWindow(width: 416)
    defer { ui.window.contentView = nil }
    let sentence = "This line narrows when you open the sidebar and grows on closing it. "
    let long = String(repeating: String(repeating: sentence, count: 10) + "\n", count: 20)
    let text = long + String(repeating: "Short.\n", count: 30) + long
    let editor = ui.editor
    ui.type(text)
    let caret = NSRange(location: text.utf16.count / 2, length: 0)
    editor.setSelectedRange(caret)
    editor.scrollRangeToVisible(caret)
    ui.settle()
    let start = editor.firstRect(forCharacterRange: caret, actualRange: nil)
    try #require(start.height >= 15)
    for width: CGFloat in [780, 544, 416, 780, 416] {
        ui.window.setContentSize(NSSize(width: width, height: 480))
        ui.settle()
        let current = editor.firstRect(forCharacterRange: caret, actualRange: nil)
        #expect(abs(current.minY - start.minY) <= 1)
    }
}

@MainActor @Test func `a cleared composer keeps its line spacing on the next message`() throws {
    let ui = try DraftWindow(width: 600)
    defer { ui.window.contentView = nil }
    ui.type("An earlier message.")
    ui.draft.text = ""
    ui.settle()
    for part in ["Notes\tStatus", "\n東京", "\nCafé", "\nمرحبا", "\n"] {
        ui.type(part)
        #expect(abs(ui.field.frame.height - ui.editor.frame.height) <= 1)
    }
}

@MainActor @Test(arguments: [false, true])
func `a resize leaves marked text visible and uncommitted`(atEnd: Bool) throws {
    let ui = try DraftWindow(width: 780)
    defer { ui.window.contentView = nil }
    let editor = ui.editor
    ui.type(String(repeating: "A new thought to review and extend with the rest of the team. ", count: 50))
    if !atEnd {
        editor.setSelectedRange(NSRange(location: 800, length: 0))
        editor.scrollRangeToVisible(editor.selectedRange())
        ui.settle()
    }
    editor.setMarkedText(
        "東京かな",
        selectedRange: NSRange(location: 4, length: 0),
        replacementRange: editor.selectedRange(),
    )
    ui.settle()
    let marked = editor.markedRange()
    try #require(marked.length == 4)
    let text = editor.string
    for width: CGFloat in [544, 780, 416, 780] {
        ui.window.setContentSize(NSSize(width: width, height: 480))
        ui.settle()
        #expect(editor.markedRange() == marked)
        #expect(editor.string == text)
        #expect(editor.accessibilityVisibleCharacterRange().contains(marked.location))
        let caret = editor.firstRect(forCharacterRange: editor.selectedRange(), actualRange: nil)
        #expect(caret.height >= 15)
    }
}
