import AppKit
@testable import EvAssistant
import SwiftUI
import Testing

@Test func `composer sizing keeps whole paragraphs and bounds the scan`() {
    let tail = String(repeating: "東京 العربية 🧑🏽‍💻 words\n", count: 1000)
    let head = String(repeating: "Café 東 🦊\r\n", count: 11)
    #expect(ComposerSizing.prefix(head + tail) == head)
    #expect(ComposerSizing.prefix(head) == head)
    let eleven = String(repeating: "a\n", count: ComposerSizing.lineLimit + 1)
    let small = eleven + String(repeating: "x", count: 4096 - eleven.utf8.count)
    #expect(ComposerSizing.prefix(small) == small)
    #expect(ComposerSizing.prefix(small + "x") == eleven)
    let ten = String(repeating: "line\n", count: 10) + String(repeating: "x", count: 20000)
    #expect(ComposerSizing.prefix(ten) == ten)
    let boundary = String(repeating: "a\n", count: 10) + String(repeating: "x", count: 16363) + "\n"
    #expect(boundary.utf8.count == 16384)
    #expect(ComposerSizing.prefix(boundary + tail) == boundary)
    let beyond = String(repeating: "a\n", count: 10) + String(repeating: "x", count: 16364) + "\n" + tail
    #expect(ComposerSizing.prefix(beyond) == beyond)
    let noBreak = String(repeating: "Café العربية 𐐷", count: 2000)
    #expect(ComposerSizing.prefix(noBreak) == noBreak)
    let gap = String(repeating: "\r\n", count: 12) + "first paragraph\r\n"
    #expect(ComposerSizing.prefix(gap + tail) == gap)
    let blanks = String(repeating: "\n", count: 16384) + tail
    #expect(ComposerSizing.prefix(blanks) == blanks)
    for separator in ["\u{0B}", "\u{0C}", "\u{0085}", "\u{2028}", "\u{2029}"] {
        let start = String(repeating: "\n", count: 10) + separator + "\nfirst paragraph\n"
        #expect(ComposerSizing.prefix(start + tail) == start)
    }
}

private let multilingualDraftHead = """
ASCII
🦊🧑🏽‍💻
देवनागरी
ภาษาไทย
བོད་སྐད་
שלום العربية
日本語
A longer thought
Café
10th line
11th line\n
"""

@MainActor @Test(arguments: [320.0, 780.0])
func `composer sizing preserves the complete editable draft`(width: Double) throws {
    let ui = try DraftWindow(width: width)
    defer { ui.window.contentView = nil }
    let head = multilingualDraftHead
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
    #expect(editor.accessibilityValue() == text)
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

@MainActor @Test func `composer sizing preserves marked text in large draft`() throws {
    let ui = try DraftWindow(width: 780)
    defer { ui.window.contentView = nil }
    let text = String(repeating: "Line 🧑🏽‍💻 東京\n", count: 1000)
    try #require(ComposerSizing.prefix(text) != text)
    ui.type(text)
    let editor = ui.editor
    editor.setMarkedText(
        "東京かな",
        selectedRange: NSRange(location: 4, length: 0),
        replacementRange: editor.selectedRange(),
    )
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

@MainActor @Test func `composer sizing does not expose truncated proxy to accessibility`() throws {
    let ui = try DraftWindow(width: 600)
    defer { ui.window.contentView = nil }
    let marker = "Sizing proxy must stay hidden"
    let text = marker + "\n" + String(repeating: "Another visible line 東京\n", count: 500)
    try #require(ComposerSizing.prefix(text) != text)
    ui.draft.text = text
    ui.settle()
    let root = try #require(ui.window.contentView)
    let sentinelText = "Known visible accessibility label"
    let sentinel = NSTextField(labelWithString: sentinelText)
    root.addSubview(sentinel)
    defer { sentinel.removeFromSuperview() }
    var pending: [Any] = [root]
    var visited = Set<ObjectIdentifier>()
    var sawEditor = false
    var sawSentinel = false
    while let item = pending.popLast(), visited.count < 1000 {
        let object = item as AnyObject
        guard visited.insert(ObjectIdentifier(object)).inserted else { continue }
        let role: NSAccessibility.Role?
        let value: Any?
        let children: [Any]?
        if let view = item as? NSView {
            role = view.accessibilityRole()
            value = view.accessibilityValue()
            children = view.accessibilityChildren()
            // A never-ordered test window can omit accessibility children
            // from the host. Also inspect its native subviews directly.
            pending.append(contentsOf: view.subviews)
        } else if let element = item as? any NSAccessibilityProtocol {
            role = element.accessibilityRole()
            value = element.accessibilityValue()
            children = element.accessibilityChildren()
        } else {
            continue
        }
        if role == .textArea, (value as? String) == text {
            sawEditor = true
        }
        if role == .staticText, let value = value as? String {
            if value == sentinelText {
                sawSentinel = true
            }
            #expect(!value.contains(marker), "The invisible sizing copy must not expose truncated draft content")
        }
        pending.append(contentsOf: children ?? [])
    }
    #expect(sawEditor, "The native editor still exposes the full accessible value")
    #expect(sawSentinel, "A known static label is detectable by the accessibility walk")
}

@MainActor private func hiddenSizingHeight(_ text: String, width: CGFloat, direction: LayoutDirection) -> CGFloat {
    let view = Text(text + "\u{200B}")
        .lineLimit(1 ... ComposerSizing.lineLimit)
        .fixedSize(horizontal: false, vertical: true)
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 5)
        .font(.system(size: 15))
        .lineSpacing(3)
        .frame(width: width)
        .environment(\.layoutDirection, direction)
    let host = NSHostingView(rootView: view)
    host.layoutSubtreeIfNeeded()
    return host.fittingSize.height
}

@MainActor @Test func `composer sizing matches full proxy at explicit widths`() throws {
    let lines = [
        "ASCII words",
        "🧑🏽‍💻🦊",
        "देवनागरी",
        "ภาษาไทย",
        "བོད་སྐད་",
        "שלום العربية",
        "日本語",
        "Café\u{0301}",
        "longer words",
        "tenth line 🦊",
        "eleventh line",
    ]
    let tail = String(repeating: "東京 ภาษาไทย 한글 words\n", count: 400)
    let fixtures = [
        lines.joined(separator: "\n") + "\n" + tail,
        lines.joined(separator: "\r\n") + "\r\n" + tail,
        String(repeating: "W", count: 180) + " " + lines.joined(separator: "\n") + "\n" + tail,
        String(repeating: "\n", count: 11) + "\u{2069}\u{200D}\u{FE0F}\u{0301}" + tail,
        String(repeating: "\r\n", count: 12) + tail,
        "\nA" + String(repeating: "\n", count: 10) + tail,
        String(repeating: "\n", count: 10) + "\u{2028}\n" + tail,
        String(repeating: "\n", count: 10) + "\u{2029}\n" + tail,
        String(repeating: "123. - ?\n", count: 11) + String(repeating: "العربية שלום\n", count: 700),
        String(repeating: "漢字\n", count: 11) + String(repeating: "かな中文\n", count: 1000),
    ]
    for (index, text) in fixtures.enumerated() {
        let prefix = ComposerSizing.prefix(text)
        try #require(prefix != text)
        for direction: LayoutDirection in [.leftToRight, .rightToLeft] {
            for width: CGFloat in [80, 140, 175.5, 176, 280, 372, 510, 780, 1020] {
                let full = hiddenSizingHeight(text, width: width, direction: direction)
                let bounded = hiddenSizingHeight(prefix, width: width, direction: direction)
                #expect(
                    abs(full - bounded) <= 0.01,
                    "fixture \(index), \(direction), width \(width), full \(full), prefix \(bounded)",
                )
            }
        }
    }
}
