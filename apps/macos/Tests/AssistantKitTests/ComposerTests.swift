import AppKit
@testable import AssistantKit
@testable import EvAssistant
import EvKit
import SwiftUI
import Testing

private struct DraftSurface: View {
    let book: Notebook
    let page: Page
    let view: Conversation
    @FocusState private var focus: ConversationField?

    var body: some View {
        Color.clear
            .safeAreaBar(edge: .bottom) {
                Composer(book: book, page: page, view: view, draft: page.draft, focus: $focus)
                    .frame(maxWidth: 750)
                    .padding(.horizontal, 18).padding(.bottom, 17).padding(.top, 5)
            }
    }
}

@MainActor private final class DraftWindow {
    let draft: Draft
    private let temp = TemporaryOutbox()
    let window: NSWindow
    let field: NSView
    let editor: NSTextView

    init(width: CGFloat) throws {
        let sample = SampleChapter()
        var journal = try sample.journal()
        let view = try #require(try journal.receive(
            lineage: sample.log,
            bytes: sample.line(sample.start + "\n" + sample.live),
        ))
        let book = Notebook(daemon: Daemon(socket: temp.directory.appending(path: "ev.sock").path))
        draft = Draft(target: journal.target, outbox: temp.store)
        let page = try Page(chapter: sample.chapter(), draft: draft)
        let host = NSHostingView(rootView: DraftSurface(book: book, page: page, view: view))
        let rect = NSRect(x: 0, y: 0, width: width, height: 480)
        window = NSWindow(contentRect: rect, styleMask: .borderless, backing: .buffered, defer: false)
        window.contentView = host
        window.displayIfNeeded()
        func input(_ view: NSView) -> NSTextView? {
            if let field = view as? NSTextView, field.isEditable {
                return field
            }
            for child in view.subviews {
                if let found = input(child) {
                    return found
                }
            }
            return nil
        }
        editor = try #require(input(host))
        field = try #require(editor.enclosingScrollView)
        window.makeFirstResponder(editor)
    }

    func settle() {
        window.contentView?.layoutSubtreeIfNeeded()
        window.displayIfNeeded()
    }

    func type(_ text: String) {
        editor.insertText(text, replacementRange: editor.selectedRange())
        settle()
    }
}

@MainActor @Test(arguments: [320.0, 750.0])
func `the composer expands as a line wraps`(width: Double) throws {
    let ui = try DraftWindow(width: width)
    defer { ui.window.contentView = nil }
    let initial = ui.field.frame
    let sample = "Monday's report shows the same total twice. "
    let short = String(repeating: sample, count: width > 500 ? 2 : 1)
    ui.type(short)
    for text in ["show", " me", " the", " test", " output.", "\n", "more"] {
        ui.type(text)
        let editor = ui.editor
        let first = editor.firstRect(forCharacterRange: NSRange(location: 0, length: 1), actualRange: nil)
        let last = editor.firstRect(forCharacterRange: editor.selectedRange(), actualRange: nil)
        let field = ui.window.convertToScreen(ui.field.convert(ui.field.bounds, to: nil))
        #expect(ui.window.firstResponder === editor)
        #expect(first.height >= 15)
        #expect(first.maxY <= field.maxY + 1)
        #expect(last.minY >= field.minY - 1)
    }
    #expect(ui.field.frame.width > initial.width)
}

@MainActor @Test func `the composer scrolls to the insertion point and shrinks on delete`() throws {
    let ui = try DraftWindow(width: 600)
    defer { ui.window.contentView = nil }
    let initial = ui.field.frame
    let editor = ui.editor
    let text = (1 ... 10).map { "Line \($0)" }.joined(separator: "\n")
    ui.type(text)
    let limit = ui.field.frame.height
    #expect(limit >= 9 * initial.height)
    ui.type("\n" + text + "\n\nLast line")
    #expect(ui.field.frame.height == limit)
    #expect(editor.visibleRect.minY > 0)
    let caret = editor.firstRect(forCharacterRange: editor.selectedRange(), actualRange: nil)
    let visible = ui.window.convertToScreen(ui.field.convert(ui.field.bounds, to: nil))
    #expect(caret.minY >= visible.minY - 1)
    #expect(caret.maxY <= visible.maxY + 1)
    #expect(editor.selectedRange().location == editor.string.utf16.count)

    editor.selectAll(nil)
    ui.type("OK")
    #expect(ui.field.frame.size == initial.size)
    #expect(ui.draft.text == "OK")
    #expect(ui.window.firstResponder === editor)
}

@MainActor @Test func `the composer keeps a selection while the sidebar changes width`() throws {
    let ui = try DraftWindow(width: 780)
    defer { ui.window.contentView = nil }
    ui.type("Review the **literal** text. Keep the selection as the window gets narrower.")
    let editor = ui.editor
    let match = (editor.string as NSString).range(of: "**literal**")
    try #require(match.location != NSNotFound)
    editor.setSelectedRange(match)
    let initial = ui.field.frame.height
    for width: CGFloat in [372, 780] {
        ui.window.setContentSize(NSSize(width: width, height: 480))
        ui.settle()
        #expect(ui.window.firstResponder === editor)
        #expect(editor.selectedRange() == match)
        #expect(ui.field.frame.height >= initial)
        #expect(editor.string == ui.draft.text)
    }
    #expect(ui.field.frame.height == initial)
}

@MainActor @Test func `return leaves a draft intact when send is unavailable`() throws {
    let ui = try DraftWindow(width: 600)
    defer { ui.window.contentView = nil }
    ui.type("Keep this text")
    func press(_ modifiers: NSEvent.ModifierFlags) throws {
        let event = try #require(NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: modifiers,
            timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: ui.window.windowNumber,
            context: nil, characters: "\r", charactersIgnoringModifiers: "\r",
            isARepeat: false, keyCode: 36,
        ))
        ui.window.sendEvent(event)
        ui.settle()
    }
    try press([])
    #expect(ui.draft.text == "Keep this text")
    try press(.shift)
    #expect(ui.draft.text == "Keep this text\n")
    try press(.option)
    #expect(ui.draft.text == "Keep this text\n\n")
}

@MainActor @Test func `a screenshot paste keeps the selected draft text`() throws {
    let ui = try DraftWindow(width: 600)
    defer { ui.window.contentView = nil }
    ui.type("Keep me")
    let board = NSPasteboard.withUniqueName()
    defer { board.releaseGlobally() }
    let image = try #require(Data(
        base64Encoded: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=",
    ))
    let editor = try #require(ui.editor as? DraftText)
    var paste: [Data] = []
    editor.attach = { paste += $0 }
    let range = NSRange(location: 0, length: 4)
    editor.setSelectedRange(range)
    try #require(board.setData(image, forType: .png))
    #expect(editor.readSelection(from: board))
    #expect(paste == [image])
    #expect(ui.draft.text == "Keep me")
    #expect(editor.selectedRange() == range)
    board.clearContents()
    try #require(board.setString("Text for", forType: .string))
    #expect(editor.readSelection(from: board))
    #expect(ui.draft.text == "Text for me")
    #expect(paste == [image])
}

@MainActor @Test func `the last attachment can disappear while SwiftUI still holds the row`() throws {
    let ui = try DraftWindow(width: 600)
    defer { ui.window.contentView = nil }
    ui.type("Keep the draft")
    let draft = ui.draft
    let first = Attachment(ref: "duplicate", name: "Screenshot 1.png")
    let second = Attachment(ref: "duplicate", name: "Screenshot 2.png")
    draft.attachments = [first, second]
    ui.settle()
    draft.remove(first, at: 0)
    ui.settle()
    draft.remove(first, at: 0)
    #expect(draft.attachments == [second])
    draft.remove(second, at: 0)
    ui.settle()
    draft.remove(second, at: 0)
    #expect(draft.attachments.isEmpty)
    #expect(ui.editor.string == "Keep the draft")
}

@MainActor @Test func `a TIFF screenshot becomes PNG without a temporary file`() throws {
    let pixel = NSBitmapImageRep(
        bitmapDataPlanes: nil,
        pixelsWide: 3000,
        pixelsHigh: 3,
        bitsPerSample: 8,
        samplesPerPixel: 4,
        hasAlpha: true,
        isPlanar: false,
        colorSpaceName: .deviceRGB,
        bytesPerRow: 0,
        bitsPerPixel: 0,
    )
    let tiff = try #require(pixel?.tiffRepresentation)
    let png = try PasteImage(tiff)
    #expect(png.suffix == "png")
    #expect(png.bytes.starts(with: [137, 80, 78, 71]))
    let result = try #require(NSBitmapImageRep(data: png.bytes))
    #expect(result.pixelsWide == 3000)
    #expect(result.pixelsHigh == 3)
    #expect(throws: DaemonError.self) { try PasteImage(Data("wrong".utf8)) }
}

@MainActor @Test func `a spreadsheet paste prefers the copied text over its preview`() throws {
    let ui = try DraftWindow(width: 510)
    defer { ui.window.contentView = nil }
    let board = NSPasteboard.withUniqueName()
    defer { board.releaseGlobally() }
    try #require(board.setData(Data([1]), forType: .png))
    try #require(board.setString("Count\tTime", forType: .string))
    #expect(ui.editor.readSelection(from: board))
    #expect(ui.draft.text == "Count\tTime")
    #expect(ui.draft.notice == nil)
}

@MainActor @Test func `a cleared draft removes marked text and the last undo group`() throws {
    let ui = try DraftWindow(width: 600)
    defer { ui.window.contentView = nil }
    ui.type("Draft ")
    let field = ui.editor
    field.setMarkedText(
        "入力",
        selectedRange: NSRange(location: 2, length: 0),
        replacementRange: NSRange(location: NSNotFound, length: 0),
    )
    try #require(field.hasMarkedText())
    ui.draft.text = ""
    ui.settle()
    #expect(!field.hasMarkedText())
    #expect(field.string.isEmpty)
    #expect(field.undoManager?.canUndo == false)
    ui.type("OK")
    #expect(ui.draft.text == "OK")
}

@MainActor @Test func `discarding a draft cancels unsent image work`() async throws {
    let sample = SampleChapter()
    let temp = TemporaryOutbox()
    let draft = try Draft(target: sample.view().target, outbox: temp.store)
    let daemon = Daemon(socket: temp.directory.appending(path: "ev.sock").path)
    draft.text = "Discard this draft"
    draft.attach([.screenshot(Data())], via: daemon)
    try #require(draft.uploading)
    await draft.edit(discard: true)
    #expect(!draft.uploading)
    try await Task.sleep(for: .milliseconds(20))
    #expect(draft.notice == nil)
    #expect(!draft.hasContent)
}
