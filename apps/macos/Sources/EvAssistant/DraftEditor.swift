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

/// Preserve the text system's editing, selection, undo and plain text
/// paste. Only image data takes the attachment path.
final class DraftText: NSTextView {
    private let history = UndoManager()
    private var replacing = false
    var attach: (ImagePaste) -> Void = { _ in }
    var changed: (String) -> Void = { _ in }
    var submit: () -> Void = {}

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
    let attach: (ImagePaste) -> Void
    let submit: () -> Void

    func makeNSView(context _: Context) -> NSScrollView {
        let field = DraftText(usingTextLayoutManager: true)
        field.isRichText = false
        field.importsGraphics = false
        field.allowsUndo = true
        field.isAutomaticQuoteSubstitutionEnabled = false
        field.isAutomaticDashSubstitutionEnabled = false
        field.drawsBackground = false
        field.font = .systemFont(ofSize: 15)
        field.textColor = .labelColor
        let paragraph = NSMutableParagraphStyle()
        paragraph.lineSpacing = 3
        field.defaultParagraphStyle = paragraph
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
        field.setAccessibilityLabel("Message \(title)")
        field.isEditable = context.environment.isEnabled
        field.changed = { text = $0 }
        field.attach = attach
        field.submit = submit
        field.replace(text)
    }
}
