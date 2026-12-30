import AppKit
import SwiftUI
import UniformTypeIdentifiers

/// AppKit supplies a whole image at a time. Check the destination and
/// the item count before asking another application to render anything.
struct ImagePaste {
    static let types: [NSPasteboard.PasteboardType] = [
        .png, .init(UTType.jpeg.identifier), .init(UTType.gif.identifier), .tiff,
    ]
    let items: [NSPasteboardItem]

    func data(at index: Int) -> Data? {
        let item = items[index]
        guard let format = item.availableType(from: Self.types) else { return nil }
        return item.data(forType: format)
    }
}

/// Keep the current insertion point in AppKit, including across a resize.
@MainActor final class DraftInsertion {
    weak var field: DraftText?

    func insert(_ words: String, into draft: String) -> Bool {
        guard let field, field.window != nil, field.isEditable, !field.hasMarkedText(),
              field.string == draft, let range = Range(field.selectedRange(), in: draft) else { return false }
        let before = draft[..<range.lowerBound].last
        let after = draft[range.upperBound...].first
        var text = words
        if let before, !before.isWhitespace, !"([{".contains(before), words.first?.isPunctuation != true {
            text = " " + text
        }
        if let after, !after.isWhitespace, !after.isPunctuation {
            text += " "
        }
        field.breakUndoCoalescing()
        field.insertText(text, replacementRange: field.selectedRange())
        field.breakUndoCoalescing()
        return true
    }
}

/// Preserve the text system's editing, selection, undo and plain text
/// paste. Only image data takes the attachment path.
final class DraftText: NSTextView {
    fileprivate static let lineHeight: CGFloat = 19
    private let history = UndoManager()
    private var replacing = false
    var attach: (ImagePaste) -> Void = { _ in }
    var changed: (String) -> Void = { _ in }
    var submit: () -> Void = {}

    private struct Anchor {
        let selection: NSRange
        let reader: Int?
        let offset: CGFloat
    }

    private var resizeAnchor: Anchor?
    private var reading: (anchor: Anchor, top: CGFloat)?

    /// Reuse the original character across rewraps. Picking a new line on
    /// every resize slowly walks backwards through a paragraph.
    private var stationaryReader: Anchor? {
        guard let reading, reading.top == visibleRect.minY,
              reading.anchor.selection == selectedRange() else { return nil }
        return reading.anchor
    }

    /// firstRect is zero outside the viewport. Get the line in document
    /// coordinates so we can find it even after a large width change.
    private func lineY(at index: Int) -> CGFloat? {
        guard let manager = textLayoutManager, let content = manager.textContentManager,
              let start = content.location(content.documentRange.location, offsetBy: index) else { return nil }
        let caret = NSTextRange(location: start)
        // The clip view scrolls in pixels. Align both readings so a half
        // pixel never turns into a full pixel on the next resize.
        let scale = window?.backingScaleFactor ?? 1
        var y: CGFloat?
        manager.enumerateTextSegments(in: caret, type: .selection, options: .rangeNotRequired) { _, rect, _, _ in
            y = (rect.midY * scale).rounded() / scale
            return false
        }
        return y
    }

    private var visibleCaret: Anchor? {
        let selection = selectedRange()
        guard window != nil, let length = textStorage?.length, selection.location < length,
              let y = lineY(at: selection.location), visibleRect.minY ... visibleRect.maxY ~= y else { return nil }
        return Anchor(selection: selection, reader: nil, offset: y - visibleRect.minY)
    }

    private var readingLine: Anchor? {
        let rect = visibleRect
        guard window != nil, rect.minY > 0 else { return nil }
        // Paging to the bottom leaves the caret behind. Hold the last
        // line as the rest of the draft wraps above it.
        if rect.maxY >= bounds.maxY - 0.5 {
            let selection = selectedRange()
            guard let end = textStorage?.length, selection.location < end, let y = lineY(at: end) else { return nil }
            return Anchor(selection: selection, reader: end, offset: y - rect.minY)
        }
        // Read the logical line start one line down. The left edge can
        // give the wrong line for bidirectional text.
        let point = NSPoint(x: rect.midX, y: rect.minY + Self.lineHeight)
        guard let manager = textLayoutManager, let content = manager.textContentManager,
              let block = manager.textLayoutFragment(for: point),
              let line = block.textLineFragment(
                  forVerticalOffset: point.y - block.layoutFragmentFrame.minY, requiresExactMatch: false,
              ) else { return nil }
        let start = content.offset(from: content.documentRange.location, to: block.rangeInElement.location)
        guard start != NSNotFound, line.characterRange.location != NSNotFound else { return nil }
        let index = start + line.characterRange.location
        guard let y = lineY(at: index), rect.minY ... rect.maxY ~= y else { return nil }
        return Anchor(selection: selectedRange(), reader: index, offset: y - rect.minY)
    }

    override func setFrameSize(_ size: NSSize) {
        if size.width != frame.width {
            resizeAnchor = resizeAnchor ?? stationaryReader ?? visibleCaret ?? readingLine
        }
        // TextKit can grow the document after revealing the insertion
        // point. Follow that growth only while editing at the visible end.
        let follow = size.height > frame.height && abs(visibleRect.maxY - bounds.maxY) <= 0.5
        super.setFrameSize(size)
        if follow, window != nil, selectedRange().location == textStorage?.length,
           let clip = enclosingScrollView?.contentView, clip.bounds.height > 0, clip.bounds.maxY < bounds.height - 0.5
        {
            scroll(NSPoint(x: 0, y: bounds.height - clip.bounds.height))
        }
    }

    override func layout() {
        // Later passes can revise estimated heights above the visible line.
        let anchor = resizeAnchor ?? stationaryReader ?? (frame.height > visibleRect.height ? visibleCaret : nil)
        resizeAnchor = nil
        super.layout()
        reading = nil
        guard let anchor, selectedRange() == anchor.selection else { return }
        defer {
            if anchor.reader != nil {
                reading = (anchor, visibleRect.minY)
            }
        }
        // Revealing short lines between long paragraphs can revise
        // heights above the caret twice. Bound the corrections and let
        // NSTextView resize its drawing area after each scroll.
        for _ in 0 ..< 3 {
            let index = anchor.reader ?? anchor.selection.location
            guard let y = lineY(at: index), y - anchor.offset != visibleRect.minY else { return }
            let before = visibleRect.minY
            scroll(NSPoint(x: 0, y: y - anchor.offset))
            guard before != visibleRect.minY else { return }
            super.layout()
        }
    }

    override var undoManager: UndoManager? {
        history
    }

    override var readablePasteboardTypes: [NSPasteboard.PasteboardType] {
        // A spreadsheet selection can come with a rendered preview.
        super.readablePasteboardTypes + ImagePaste.types
    }

    override func readSelection(from board: NSPasteboard, type: NSPasteboard.PasteboardType) -> Bool {
        guard isEditable else { return false }
        guard ImagePaste.types.contains(type) else { return super.readSelection(from: board, type: type) }
        guard let items = board.pasteboardItems, !items.isEmpty else { return false }
        attach(ImagePaste(items: items))
        return true
    }

    override func didChangeText() {
        super.didChangeText()
        syncDraft()
    }

    /// TextKit can undo an insertion directly in storage, without
    /// calling didChangeText. Keep the draft in sync before the next send.
    func observeHistory() {
        for event: Notification.Name in [.NSUndoManagerDidUndoChange, .NSUndoManagerDidRedoChange] {
            NotificationCenter.default.addObserver(self, selector: #selector(syncDraft), name: event, object: history)
        }
    }

    @objc private func syncDraft() {
        reading = nil
        resizeAnchor = nil
        if !replacing {
            changed(string)
        }
    }

    func replace(_ text: String) {
        // Selection and storage ranges count UTF-16 code units. Canonically
        // equivalent strings can still have different code units and lengths.
        guard !(text as NSString).isEqual(to: string) else { return }
        // Unmarking can call didChangeText with the old draft.
        reading = nil
        resizeAnchor = nil
        replacing = true
        defer { replacing = false }
        if hasMarkedText() {
            inputContext?.discardMarkedText()
            unmarkText()
        }
        history.removeAllActions()
        string = text
        let end = NSRange(location: text.utf16.count, length: 0)
        setSelectedRange(end)
        scrollRangeToVisible(end)
    }

    override func keyDown(with event: NSEvent) {
        guard event.keyCode == 36 || event.keyCode == 76,
              event.modifierFlags.isDisjoint(with: [.shift, .option]), !hasMarkedText()
        else { return super.keyDown(with: event) }
        if isEditable, !event.isARepeat {
            submit()
        }
    }
}

struct DraftEditor: NSViewRepresentable {
    @Binding var text: String
    let title: String
    let insertion: DraftInsertion
    let attach: (ImagePaste) -> Void
    let submit: () -> Void

    func makeNSView(context _: Context) -> NSScrollView {
        let field = DraftText(usingTextLayoutManager: true)
        field.isRichText = false
        field.importsGraphics = false
        field.allowsUndo = true
        field.observeHistory()
        field.isAutomaticQuoteSubstitutionEnabled = false
        field.isAutomaticDashSubstitutionEnabled = false
        field.drawsBackground = false
        field.font = .systemFont(ofSize: 15)
        field.textColor = .labelColor
        let paragraph = NSMutableParagraphStyle()
        // The composer's 15 pt SwiftUI text measures 19 pt per line.
        // AppKit uses the default style for restored strings and
        // typing attributes for the first edit in an empty field.
        paragraph.minimumLineHeight = DraftText.lineHeight
        paragraph.lineSpacing = 3
        field.defaultParagraphStyle = paragraph
        field.typingAttributes[.paragraphStyle] = paragraph
        field.textContainerInset = .zero
        field.isVerticallyResizable = true
        field.isHorizontallyResizable = false
        field.autoresizingMask = .width
        field.textContainer?.widthTracksTextView = true
        field.textContainer?.containerSize.height = .greatestFiniteMagnitude
        field.setAccessibilityIdentifier("composer")
        let scroll = NSScrollView()
        scroll.drawsBackground = false
        scroll.documentView = field
        return scroll
    }

    func updateNSView(_ scroll: NSScrollView, context: Context) {
        guard let field = scroll.documentView as? DraftText else { return }
        insertion.field = field
        field.setAccessibilityLabel("Message \(title)")
        field.isEditable = context.environment.isEnabled
        field.changed = { text = $0 }
        field.attach = attach
        field.submit = submit
        field.replace(text)
    }
}
