import AppKit
@testable import EvAssistant
import SwiftUI
import Testing

@Test func composerSizingKeepsWholeParagraphsAndBoundsTheScan() {
    let tail = String(repeating: "東京 العربية 🧑🏽‍💻 words\n", count: 1000)
    let head = String(repeating: "Café 東 🦊\r\n", count: 11)
    #expect(ComposerSizing.prefix(head + tail) == head)
    #expect(ComposerSizing.prefix(head) == head)
    let ten = String(repeating: "line\n", count: 10) + String(repeating: "x", count: 20000)
    #expect(ComposerSizing.prefix(ten) == ten)
    let boundary = String(repeating: "a\n", count: 10) + String(repeating: "x", count: 16363) + "\n"
    #expect(boundary.utf8.count == 16384)
    #expect(ComposerSizing.prefix(boundary + tail) == boundary)
    let beyond = String(repeating: "a\n", count: 10) + String(repeating: "x", count: 16364) + "\n" + tail
    #expect(ComposerSizing.prefix(beyond) == beyond)
    let noBreak = String(repeating: "Café العربية 𐐷", count: 2000)
    #expect(ComposerSizing.prefix(noBreak) == noBreak)
}

@MainActor @Test(arguments: [320.0, 780.0])
func composerSizingPreservesTheCompleteEditableDraft(width: Double) throws {
    let ui = try DraftWindow(width: width)
    defer { ui.window.contentView = nil }
    let head = ["ASCII", "🦊🧑🏽‍💻", "देवनागरी", "ภาษาไทย", "བོད་སྐད་", "שלום العربية", "日本語", "A longer thought", "Café", "10th line", "11th line"].joined(separator: "\n") + "\n"
    let tail = String(repeating: "Long tail 🧑🏽‍💻 with actual editable text.\n", count: 500)
    let text = head + tail
    try #require(ComposerSizing.prefix(text) == head)
    ui.draft.text = head
    ui.settle()
    let size = ui.field.frame.size
    ui.draft.text = text
    ui.settle()
    let editor = ui.editor
    #expect(ui.field.frame.size == size)
    #expect(editor.string == text)
    #expect(editor.accessibilityValue() as? String == text)
    let tailRange = NSRange(location: text.utf16.count - 2, length: 1)
    editor.setSelectedRange(tailRange)
    editor.scrollRangeToVisible(tailRange)
    ui.settle()
    for nextWidth: CGFloat in [416, 750, CGFloat(width)] {
        ui.window.setContentSize(NSSize(width: nextWidth, height: 480))
        ui.settle()
        #expect(editor.selectedRange() == tailRange)
        #expect(editor.string == text)
        #expect(ui.draft.text == text)
        #expect(ui.window.firstResponder === editor)
    }
    #expect(ui.field.frame.size == size)
    let undo = try #require(editor.undoManager)
    ui.type("X")
    let changed = (text as NSString).replacingCharacters(in: tailRange, with: "X")
    #expect(editor.string == changed)
    #expect(ui.draft.text == changed)
    undo.undo()
    ui.settle()
    #expect(editor.string == text)
    #expect(ui.draft.text == text)
    undo.redo()
    ui.settle()
    #expect(editor.string == changed)
    #expect(ui.draft.text == changed)
}

@MainActor @Test func composerSizingPreservesMarkedTextInLargeDraft() throws {
    let ui = try DraftWindow(width: 780)
    defer { ui.window.contentView = nil }
    let text = String(repeating: "Line 🧑🏽‍💻 東京\n", count: 1000)
    try #require(ComposerSizing.prefix(text) != text)
    ui.type(text)
    let editor = ui.editor
    editor.setMarkedText("東京かな", selectedRange: NSRange(location: 4, length: 0), replacementRange: editor.selectedRange())
    ui.settle()
    let marked = editor.markedRange()
    let uncommitted = editor.string
    try #require(marked.length == 4)
    for width: CGFloat in [416, 780] {
        ui.window.setContentSize(NSSize(width: width, height: 480))
        ui.settle()
        #expect(editor.markedRange() == marked)
        #expect(editor.string == uncommitted)
        #expect(editor.accessibilityVisibleCharacterRange().contains(marked.location))
    }
}
