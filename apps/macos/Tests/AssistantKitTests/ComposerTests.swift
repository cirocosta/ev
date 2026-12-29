import AppKit
@testable import AssistantKit
@testable import EvAssistant
import EvKit
import SwiftUI
import Synchronization
import Testing

private struct DraftSurface: View {
    let book: Notebook
    let voice: VoiceController
    let page: Page
    let view: Conversation
    @FocusState private var focus: ConversationField?

    var body: some View {
        Color.clear
            .safeAreaBar(edge: .bottom) {
                Composer(book: book, page: page, view: view, draft: page.draft, focus: $focus)
                    .environment(voice)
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

    init(width: CGFloat, voice: VoiceController = VoiceController()) throws {
        let sample = SampleChapter()
        var journal = try sample.journal()
        let view = try #require(try journal.receive(
            lineage: sample.log,
            bytes: sample.line(sample.start + "\n" + sample.live),
        ))
        let book = Notebook(daemon: Daemon(socket: temp.directory.appending(path: "ev.sock").path))
        draft = Draft(target: journal.target, outbox: temp.store)
        let page = try Page(chapter: sample.chapter(), draft: draft)
        let host = NSHostingView(rootView: DraftSurface(book: book, voice: voice, page: page, view: view))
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

@MainActor @Test func `dictation replaces the current selection as one undoable edit`() throws {
    let ui = try DraftWindow(width: 440)
    defer { ui.window.contentView = nil }
    let insertion = DraftInsertion()
    insertion.field = try #require(ui.editor as? DraftText)
    let initial = "Review the café from last week."
    let editor = ui.editor
    let undo = try #require(editor.undoManager)
    ui.draft.text = initial
    ui.settle()
    editor.setSelectedRange((initial as NSString).range(of: "café"))
    #expect(insertion.insert("report", into: ui.draft.text))
    ui.settle()
    #expect(ui.draft.text == "Review the report from last week.")
    undo.undo()
    ui.settle()
    #expect(editor.string == initial)
    #expect(ui.draft.text == initial)
    undo.redo()
    #expect(ui.draft.text == "Review the report from last week.")
    undo.undo()
    editor.setSelectedRange(NSRange(location: initial.utf16.count - 1, length: 0))
    #expect(insertion.insert("again", into: ui.draft.text))
    #expect(ui.draft.text == "Review the café from last week again.")
    #expect(!insertion.insert("stale", into: initial))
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
    editor.attach = { paste += $0.items.indices.compactMap($0.data) }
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

/// A private provider lets us count data requests without inspecting
/// the system clipboard or creating files.
private final class PreviewSource: NSObject, NSPasteboardItemDataProvider {
    private let count = Mutex(0)
    var requests: Int {
        count.withLock { $0 }
    }

    func item() throws -> NSPasteboardItem {
        let item = NSPasteboardItem()
        try #require(item.setDataProvider(self, forTypes: [.png]))
        return item
    }

    func pasteboard(_: NSPasteboard?, item: NSPasteboardItem, provideDataForType type: NSPasteboard.PasteboardType) {
        count.withLock { $0 += 1 }
        item.setData(Data([1, 2, 3]), forType: type)
    }
}

@MainActor @Test(arguments: [true, false])
func `text wins even when the image occupies a separate pasteboard item`(imageFirst: Bool) throws {
    let ui = try DraftWindow(width: 510)
    defer { ui.window.contentView = nil }
    let board = NSPasteboard.withUniqueName()
    defer { board.releaseGlobally() }
    let provider = PreviewSource()
    let image = try provider.item()
    let label = NSPasteboardItem()
    try #require(label.setString("Count\tTime", forType: .string))
    try #require(board.writeObjects(imageFirst ? [image, label] : [label, image]))
    #expect(ui.editor.readSelection(from: board))
    #expect(ui.draft.text == "Count\tTime")
    #expect(provider.requests == 0)
    #expect(ui.draft.notice == nil)
    #expect(!ui.draft.uploading)
}

@MainActor @Test func `an unavailable chapter never requests image data`() throws {
    let ui = try DraftWindow(width: 510)
    defer { ui.window.contentView = nil }
    let board = NSPasteboard.withUniqueName()
    defer { board.releaseGlobally() }
    let provider = PreviewSource()
    try #require(board.writeObjects([provider.item()]))
    ui.type("Keep this")
    let field = ui.editor
    field.isEditable = false
    #expect(field.readablePasteboardTypes.contains(.png))
    #expect(!field.readSelection(from: board))
    #expect(ui.draft.notice == nil)
    field.isEditable = true
    _ = field.readSelection(from: board)
    #expect(ui.draft.notice?.contains("Reconnect") == true)
    #expect(provider.requests == 0)
    #expect(ui.draft.attachments.isEmpty)
    #expect(!ui.draft.uploading)
    #expect(ui.draft.pending == nil)
    #expect(ui.draft.text == "Keep this")
}

@MainActor @Test func `an overfull paste rejects the whole batch without requesting any pixels`() throws {
    let ui = try DraftWindow(width: 510)
    defer { ui.window.contentView = nil }
    let board = NSPasteboard.withUniqueName()
    defer { board.releaseGlobally() }
    let provider = PreviewSource()
    let daemon = Daemon(socket: "/dev/null")
    let editor = try #require(ui.editor as? DraftText)
    editor.attach = { images in
        ui.draft.paste(count: images.items.count, via: daemon, read: images.data)
    }
    try #require(board.writeObjects((0 ..< 9).map { _ in try provider.item() }))
    #expect(editor.readSelection(from: board))
    #expect(provider.requests == 0)
    #expect(ui.draft.notice?.contains("eight") == true)
    #expect(ui.draft.pending == nil)
    #expect(ui.draft.attachments.isEmpty)
    #expect(!ui.draft.uploading)
    board.clearContents()
    try #require(board.writeObjects([provider.item()]))
    // Control. The same provider must get called on an explicit, allowed paste.
    #expect(provider.requests == 0)
    #expect(editor.readSelection(from: board))
    #expect(provider.requests == 1)
    #expect(ui.draft.uploading)
}

@MainActor @Test func `the paste budget includes earlier images still in flight`() throws {
    let temp = TemporaryOutbox()
    let draft = try Draft(target: SampleChapter().view().target, outbox: temp.store)
    let daemon = Daemon(socket: temp.directory.appending(path: "ev.sock").path)
    let data = Data(count: 32 << 20)
    var requests = 0
    draft.paste(count: 1, via: daemon) { _ in data }
    draft.paste(count: 3, via: daemon) { _ in
        requests += 1
        return data
    }
    #expect(requests == 2)
    #expect(draft.notice?.contains("64 MiB") == true)
    #expect(draft.availableSlots == 7)
    #expect(draft.pending == nil)
    #expect(draft.attachments.isEmpty)
}

@MainActor @Test(arguments: [272.0, 510.0, 780.0])
func `dictation keeps the composer anchored until the text is accepted`(width: Double) async throws {
    let speech = Recognition()
    let voice = VoiceController(allow: { true }, make: { _ in speech })
    let ui = try DraftWindow(width: width, voice: voice)
    defer {
        voice.leave()
        ui.window.contentView = nil
    }
    let anchor = ui.field.convert(ui.field.bounds, to: nil)
    let insertion = DraftInsertion()
    insertion.field = try #require(ui.editor as? DraftText)
    var foreground = true
    voice.dictate(.init(
        page: UUID(), draft: ui.draft, link: CallFixture(), check: {},
        insert: { insertion.insert($0, into: ui.draft.text) }, valid: { true },
        foreground: { foreground },
    ))
    try await waitForAudio { voice.stage == .recording }
    let result = try #require(speech.updates.first)
    let words = String(repeating: "Continue testing that long draft. ", count: 8)
    result(words, false, nil)
    ui.settle()
    #expect(ui.draft.text.isEmpty)
    #expect(ui.field.convert(ui.field.bounds, to: nil) == anchor)
    voice.finishDictating()
    foreground = false
    voice.deactivate()
    result(words, true, nil)
    ui.settle()
    #expect(ui.field.frame.height > anchor.height)
    #expect(ui.draft.text == words.trimmingCharacters(in: .whitespaces))
    #expect(ui.draft.pending == nil)
}

@Test @MainActor func `releasing outside the button only finishes the recording the press started`() async throws {
    let speech = Recognition()
    let voice = VoiceController(allow: { true }, make: { _ in speech })
    let ui = try DraftWindow(width: 510, voice: voice)
    defer {
        voice.leave()
        ui.window.contentView = nil
    }
    let mic = MicButton.Press(frame: NSRect(x: 100, y: 180, width: 30, height: 30))
    mic.voice = voice
    mic.start = {
        voice.dictate(.init(
            page: UUID(), draft: ui.draft, link: CallFixture(), check: {},
            insert: { _ in true }, valid: { true }, foreground: { true },
        ))
    }
    func mouse(_ type: NSEvent.EventType, _ x: CGFloat) throws -> NSEvent {
        try #require(NSEvent.mouseEvent(
            with: type, location: NSPoint(x: x, y: 195), modifierFlags: [],
            timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: ui.window.windowNumber,
            context: nil, eventNumber: 1, clickCount: 1, pressure: 1,
        ))
    }
    try mic.mouseDown(with: mouse(.leftMouseDown, 115))
    try await waitForAudio { voice.stage == .recording }
    try mic.mouseUp(with: mouse(.leftMouseUp, 34))
    #expect(voice.stage == .finishing)
    #expect(speech.finished == 1)
    voice.stop()

    try mic.mouseDown(with: mouse(.leftMouseDown, 115))
    try await waitForAudio { voice.stage == .recording }
    voice.deactivate()
    mic.toggle()
    try await waitForAudio { voice.stage == .recording }
    try mic.mouseUp(with: mouse(.leftMouseUp, 34))
    #expect(voice.stage == .recording)
    #expect(speech.finished == 1)
}
