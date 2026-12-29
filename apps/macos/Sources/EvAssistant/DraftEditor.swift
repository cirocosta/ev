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
    private let history = UndoManager()
    private var replacing = false
    var attach: (ImagePaste) -> Void = { _ in }
    var changed: (String) -> Void = { _ in }
    var submit: () -> Void = {}

    private var resizeAnchor: (location: Int, offset: CGFloat)?

    /// firstRect returns zero when the window already clips the old
    /// line. Ask TextKit for the insertion point in document coordinates.
    private var caretY: CGFloat? {
        guard let manager = textLayoutManager,
              let start = manager.textSelections.first?.textRanges.first?.location else { return nil }
        let caret = NSTextRange(location: start)
        var y: CGFloat?
        manager.enumerateTextSegments(in: caret, type: .selection, options: .rangeNotRequired) { _, rect, _, _ in
            y = rect.midY
            return false
        }
        return y
    }

    private var visibleCaret: (location: Int, offset: CGFloat)? {
        guard let window, !hasMarkedText(), selectedRange().location != textStorage?.length,
              let y = caretY, visibleRect.minY ... visibleRect.maxY ~= y else { return nil }
        // The clip view scrolls in pixels. Avoid accumulating fractional
        // offsets across repeated resizes.
        let scale = window.backingScaleFactor
        return (selectedRange().location, ((y - visibleRect.minY) * scale).rounded() / scale)
    }

    override func setFrameSize(_ size: NSSize) {
        if size.width != frame.width {
            resizeAnchor = resizeAnchor ?? visibleCaret
        }
        // TextKit can grow the document after revealing the insertion
        // point. Follow that growth only while editing at the visible end.
        let follow = size.height > frame.height && abs(visibleRect.maxY - bounds.maxY) <= 0.5
        super.setFrameSize(size)
        if follow, window != nil, !hasMarkedText(), selectedRange().location == textStorage?.length,
           let clip = enclosingScrollView?.contentView, clip.bounds.height > 0, clip.bounds.maxY < bounds.height - 0.5
        {
            scroll(NSPoint(x: 0, y: bounds.height - clip.bounds.height))
        }
    }

    override func layout() {
        // A second pass can refine estimated heights above the caret.
        let anchor = resizeAnchor ?? (frame.height > visibleRect.height ? visibleCaret : nil)
        resizeAnchor = nil
        super.layout()
        guard let anchor, selectedRange().location == anchor.location, !hasMarkedText() else { return }
        // Scrolling here changes which lines TextKit must paint. The first
        // pass can replace estimates above the caret with actual heights.
        for _ in 0 ..< 2 {
            guard let y = caretY, y - anchor.offset != visibleRect.minY else { return }
            let before = visibleRect.minY
            scroll(NSPoint(x: 0, y: y - anchor.offset))
            guard before != visibleRect.minY else { return }
            textLayoutManager?.textViewportLayoutController.layoutViewport()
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
        if !replacing {
            changed(string)
        }
    }

    func replace(_ text: String) {
        guard text != string else { return }
        // Unmarking can call didChangeText with the old draft.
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
        paragraph.minimumLineHeight = 19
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
