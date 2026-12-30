import AppKit
@testable import EvAssistant
import Testing

/// Accessibility calls back into the app synchronously for a local field.
/// Exercise that callback on the destination's executor without requesting
/// permissions, recording audio or changing the user's focused window.
private func replaceSelection(in _: isolated FocusedText) throws {
    try #require(Thread.isMainThread)
    try MainActor.assumeIsolated {
        let ui = try DraftWindow(width: 440)
        defer { ui.window.contentView = nil }
        let editor = try #require(ui.editor as? DraftText)
        let undo = try #require(editor.undoManager)
        let initial = "Review the café today"
        ui.draft.text = initial
        ui.settle()
        editor.setSelectedRange((initial as NSString).range(of: "café"))
        editor.setAccessibilitySelectedText("report")
        ui.settle()
        #expect(ui.draft.text == "Review the report today")
        undo.undo()
        ui.settle()
        #expect(ui.draft.text == initial)
    }
}

@Test func `local dictation replaces text in one undo step`() async throws {
    try await replaceSelection(in: FocusedText(pid: getpid()))
}

@Test func `external dictation stays off the main thread`() async {
    func onMainThread(_: isolated FocusedText) -> Bool {
        Thread.isMainThread
    }
    #expect(await !onMainThread(FocusedText(pid: getppid())))
}
