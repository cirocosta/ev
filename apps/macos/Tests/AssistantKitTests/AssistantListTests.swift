import AppKit
@testable import AssistantKit
@testable import EvAssistant
import Foundation
import SwiftUI
import Testing

@MainActor @Test(arguments: [0, 10, 100, 195, 499, 500, 501, 1000])
func `assistant duplicate badges use exact unfiltered names`(count: Int) throws {
    let first = ["Default", "ev", "default", "EV", "Cafe\u{301}", "Café", "repeat", "repeat", "Unique"]
    var names = (0 ..< count).map { first.indices.contains($0) ? first[$0] : "Name \($0)" }
    if count >= 20 {
        names[count - 3] = "repeat"
        names[count - 2] = "tail"
        names[count - 1] = "tail"
    }
    let rows = names.enumerated().map { index, name in
        ["config": ["id": String(format: "%032x", index + 1), "name": name, "instructions": "", "revision": "1"]]
    }
    let entries = try JSONDecoder().decode([CatalogEntry].self, from: JSONSerialization.data(withJSONObject: rows))
    let duplicates = AssistantList.duplicateNames(entries)
    for name in names + ["absent", "Default", "ev", "default", "EV"] {
        let expected = name == "Default" || name == "ev" || names.filter { $0 == name }.count > 1
        #expect(duplicates.contains(name) == expected)
    }
    if count >= 6 {
        #expect(entries[4].config.name.unicodeScalars.map(\.value) != entries[5].config.name.unicodeScalars
            .map(\.value))
        #expect(duplicates.contains("Cafe\u{301}"))
        #expect(duplicates.contains("Café"))
    }
    #expect(!duplicates.contains("default"))
    #expect(!duplicates.contains("EV"))
    #expect(entries.map { $0.config.name.unicodeScalars.map(\.value) } == names.map { $0.unicodeScalars.map(\.value) })
}

@MainActor private func control<T: NSView>(_ type: T.Type, in view: NSView) -> T? {
    if let field = view as? T {
        return field
    }
    for child in view.subviews {
        if let field = control(type, in: child) {
            return field
        }
    }
    return nil
}

@MainActor private func closeFromSearch(
    _ host: NSView, in window: NSWindow, close: () -> Void,
) throws -> NSSearchField {
    let field = try #require(control(NSSearchField.self, in: host))
    try #require(field.canBecomeKeyView)
    try #require(window.makeFirstResponder(field))
    let editor = try #require(field.currentEditor())
    try #require(window.firstResponder === editor)
    editor.string = "Notes 1"
    field.sendAction(field.action, to: field.target)
    try #require(field.stringValue == "Notes 1")
    close()
    #expect(window.firstResponder !== editor)
    #expect(field.currentEditor() == nil)
    #expect(field.window == nil)
    #expect(!field.canBecomeKeyView)
    return field
}

@MainActor private func checkReopened(
    _ field: NSSearchField, _ list: NSTableView, in host: NSView, book: Notebook,
) throws {
    let window = try #require(host.window)
    #expect(control(NSSearchField.self, in: host) === field)
    #expect(control(NSTableView.self, in: host) === list)
    let sidebar = try #require(control(NSHostingView<AssistantList>.self, in: host))
    let box = try #require(sidebar.superview)
    #expect(sidebar.frame == box.bounds)
    #expect(abs(sidebar.frame.width - 510 * 0.38) <= 1)
    #expect(list.canBecomeKeyView)
    #expect(list.selectedRow == list.numberOfRows - 1)
    #expect(field.canBecomeKeyView && field.stringValue.isEmpty)

    func settle() {
        host.layoutSubtreeIfNeeded()
        window.displayIfNeeded()
    }

    let selected = book.selection
    list.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
    settle()
    #expect(book.selection == .primary)
    book.select(selected)
    settle()
    #expect(list.selectedRow == list.numberOfRows - 1)

    func rows(matching name: String) -> Int {
        field.stringValue = name
        field.sendAction(field.action, to: field.target)
        settle()
        return list.numberOfRows
    }

    let all = list.numberOfRows
    let old = rows(matching: "Notes 1")
    #expect(rows(matching: "Notes 2") == old)
    #expect(rows(matching: "Notes 3") == old + 1)
    #expect(rows(matching: "") == all)
    #expect(list.selectedRow == all - 1)
}

@MainActor private func installHome(_ book: Notebook, in window: NSWindow) -> (Bool) -> Void {
    let voice = VoiceController(daemon: book.daemon)
    func home(_ showing: Bool) -> some View {
        Home(book: book, editor: .constant(nil), sidebar: .constant(showing), tasks: .constant(false))
            .environment(voice)
            .environment(\.scenePhase, .inactive)
    }

    let host = NSHostingView(rootView: home(false))
    host.sizingOptions = []
    window.contentView = host
    return { showing in
        host.rootView = home(showing)
        host.layoutSubtreeIfNeeded()
        window.displayIfNeeded()
        window.recalculateKeyViewLoop()
    }
}

@MainActor @Test(arguments: [false, true])
func `closing a focused sidebar clears the field editor and restores selection`(insertWhileHidden: Bool) async throws {
    let server = CatalogServer()
    let book = Notebook(daemon: Daemon(http: server))
    await book.refresh()
    let selection = AssistantID.named(insertWhileHidden ? server.second.worker : server.first.worker)
    book.select(insertWhileHidden ? .primary : selection)
    let rect = NSRect(x: 0, y: 0, width: 780, height: 640)
    let window = NSWindow(contentRect: rect, styleMask: .borderless, backing: .buffered, defer: false)
    let show = installHome(book, in: window)
    defer { window.contentView = nil }
    let host = try #require(window.contentView)
    show(false)
    #expect(control(NSSearchField.self, in: host) == nil)
    show(true)
    let list = try #require(control(NSTableView.self, in: host))
    try #require(list.canBecomeKeyView)
    let field = try closeFromSearch(host, in: window) { show(false) }
    #expect(!list.canBecomeKeyView)
    window.setContentSize(NSSize(width: 510, height: 640))
    for _ in 0 ..< 2 {
        await server.rename()
        await book.refresh()
        show(false)
    }
    if insertWhileHidden {
        await server.addAssistant()
        await book.refresh()
        book.select(selection)
    }
    #expect(book.selection == selection)
    #expect(book.title == (insertWhileHidden ? "Travel" : "Notes 3"))
    #expect(!field.canBecomeKeyView)
    show(true)
    try checkReopened(field, list, in: host, book: book)
    #expect(book.selection == selection)
    try #require(window.makeFirstResponder(list))
    show(false)
    #expect(window.firstResponder !== list)
    #expect(!list.canBecomeKeyView)
    #expect(!window.isVisible && !window.isKeyWindow)
}

@MainActor private func checkNarrowing(_ list: NSTableView, row: Int, search: (String) -> Void) {
    search("Assistant 71")
    #expect(list.selectedRow == -1)
    search("")
    #expect(list.selectedRow == row)
    // Too few names follow 71 to keep it at the top.
    #expect(abs(list.visibleRect.maxY - list.frame.maxY) <= 0.5)
    search("Assistant 40")
    #expect(list.selectedRow == 1)
    let resultY = list.rect(ofRow: 1).minY - list.visibleRect.minY
    search("")
    #expect(abs(list.rect(ofRow: row).minY - list.visibleRect.minY - resultY) <= 0.5)
}

@MainActor @Test func `sidebar search keeps the visible assistant and offscreen selection`() throws {
    var entries = (1 ... 80).map { index in
        let profile = Profile(
            id: String(format: "%032x", index), name: "Assistant \(index)",
            instructions: "", project: nil, revision: "1",
        )
        return CatalogEntry(config: profile, current: nil)
    }
    let selected = AssistantID.named(entries[39].config.id)
    let rect = NSRect(x: 0, y: 0, width: 228, height: 433)
    let window = NSWindow(contentRect: rect, styleMask: .borderless, backing: .buffered, defer: false)
    let sidebar = AssistantScroll(frame: rect)
    window.contentView = sidebar
    defer { window.contentView = nil }
    func search(_ filter: String, selected id: AssistantID? = nil) {
        sidebar.update(AssistantTable(
            entries: entries, selected: id ?? selected, suspended: false, filter: filter,
            select: { _ in Issue.record("filtering changed the conversation") }, edit: { _ in },
        ))
        sidebar.layoutSubtreeIfNeeded()
        window.displayIfNeeded()
    }
    search("")
    let list = try #require(control(NSTableView.self, in: sidebar))
    let row = 41 // Default, heading and 39 previous names.
    list.scrollRowToVisible(row + 3)
    let y = list.rect(ofRow: row).minY - list.visibleRect.minY
    try #require(list.visibleRect.minY > 0)

    // Hide just Default, then put it back above the viewport.
    search("s")
    #expect(list.numberOfRows == entries.count + 1)
    #expect(list.selectedRow == row - 1)
    #expect(abs(list.rect(ofRow: row - 1).minY - list.visibleRect.minY - y) <= 0.5)
    search("")
    #expect(abs(list.rect(ofRow: row).minY - list.visibleRect.minY - y) <= 0.5)

    let first = entries.removeFirst()
    entries.append(first)
    search("")
    #expect(list.selectedRow == row - 1)
    #expect(abs(list.rect(ofRow: row - 1).minY - list.visibleRect.minY - y) <= 0.5)
    entries.insert(entries.removeLast(), at: 0)
    search("")
    checkNarrowing(list, row: row) { search($0) }
    search("Assistant 40")
    search("Assistant 40", selected: .primary)
    #expect(list.selectedRow == -1)
    search("No match")
    #expect(list.numberOfRows == 1 && list.selectedRow == -1)
    window.setContentSize(NSSize(width: 206, height: 310))
    search("")
    #expect(list.selectedRow == row)
    #expect(list.visibleRect.minY == 0)
}

@MainActor @Test func `detached sidebar notifications cannot switch assistants`() async throws {
    let server = CatalogServer()
    let book = Notebook(daemon: Daemon(http: server))
    await book.refresh()
    let rect = NSRect(x: 0, y: 0, width: 780, height: 640)
    let window = NSWindow(contentRect: rect, styleMask: .borderless, backing: .buffered, defer: false)
    let show = installHome(book, in: window)
    defer { window.contentView = nil }
    show(true)
    let host = try #require(window.contentView)
    let table = try #require(control(NSTableView.self, in: host))
    show(false)
    try #require(table.window == nil)
    table.selectRowIndexes(IndexSet(integer: 2), byExtendingSelection: false)
    #expect(book.selection == .primary)
    show(true)
    #expect(table.selectedRow == 0)
    #expect(book.selection == .primary)
}

@MainActor @Test func `sidebar commands expire when the menu loses its profile`() throws {
    let id = "a1234567890123456789012345678901"
    let original = Profile(id: id, name: "Notes", instructions: "", project: nil, revision: "1")
    let renamed = Profile(id: id, name: "Notes 2", instructions: "", project: nil, revision: "2")
    let rect = NSRect(x: 0, y: 0, width: 228, height: 520)
    let window = NSWindow(contentRect: rect, styleMask: .borderless, backing: .buffered, defer: false)
    let sidebar = AssistantScroll(frame: rect)
    window.contentView = sidebar
    defer { window.contentView = nil }
    var editor: ProfileEdit?
    func update(_ profile: Profile?, suspended: Bool = false, selected: AssistantID? = nil) {
        sidebar.update(AssistantTable(
            entries: profile.map { [CatalogEntry(config: $0, current: nil)] } ?? [],
            selected: selected ?? .named(id), suspended: suspended, filter: "",
            select: { _ in Issue.record("programmatic selection changed the conversation") },
            edit: { editor = $0 },
        ))
        sidebar.layoutSubtreeIfNeeded()
    }
    let table = try #require(control(NSTableView.self, in: sidebar))
    let menu = try #require(table.menu)
    update(original, selected: .primary)
    sidebar.menuNeedsUpdate(menu)
    #expect(menu.items.isEmpty)
    table.selectRowIndexes(IndexSet(integer: 1), byExtendingSelection: false)
    #expect(table.selectedRow == 0)
    update(original)
    try #require(table.selectedRow == 2)
    sidebar.menuNeedsUpdate(menu)
    #expect(menu.items.map(\.title) == ["Rename Assistant…", "Edit Instructions…"])
    let instructions = try #require(menu.items.last)
    _ = try NSApp.sendAction(#require(instructions.action), to: sidebar, from: instructions)
    #expect(editor == .instructions(original))
    let command = try #require(menu.items.first)
    let action = try #require(command.action)
    func invoke() {
        _ = NSApp.sendAction(action, to: sidebar, from: command)
    }
    invoke()
    #expect(editor == .rename(original))
    editor = nil
    update(renamed)
    invoke()
    #expect(editor == nil)
    update(nil)
    invoke()
    #expect(editor == nil)
    update(nil, suspended: true)
    update(original)
    invoke()
    #expect(editor == nil)
}

@MainActor @Test func `sidebar cells expose duplicate names and activity to accessibility`() throws {
    let sample = SampleChapter()
    let running = try JSONDecoder().decode(Chapter.self, from: Data("{\(sample.identity),\"status\":\"running\"}".utf8))
    let entries = [sample.id, sample.worker].map { id in
        CatalogEntry(
            config: Profile(id: id, name: "Notes", instructions: "", project: nil, revision: "1"),
            current: id == sample.id ? running : nil,
        )
    }
    let rect = NSRect(x: 0, y: 0, width: 228, height: 520)
    let window = NSWindow(contentRect: rect, styleMask: .borderless, backing: .buffered, defer: false)
    let sidebar = AssistantScroll(frame: rect)
    window.contentView = sidebar
    defer { window.contentView = nil }
    sidebar.update(AssistantTable(
        entries: entries, selected: .primary, suspended: false, filter: "", select: { _ in }, edit: { _ in },
    ))
    sidebar.layoutSubtreeIfNeeded()
    let table = try #require(control(NSTableView.self, in: sidebar))
    #expect(table.accessibilityLabel() == "Sidebar")
    func cell(_ row: Int) throws -> NSView {
        try #require(table.view(atColumn: 0, row: row, makeIfNecessary: true))
    }
    #expect(try cell(1).accessibilityRole()?.rawValue == "AXHeading")
    let busy = try cell(2)
    #expect(busy.accessibilityRole() == .staticText)
    #expect(busy.accessibilityChildren()?.isEmpty != false)
    let middle = NSPoint(x: busy.frame.midX, y: busy.frame.midY)
    #expect(busy.hitTest(middle) === busy)
    #expect(busy.accessibilityValue() as? String == "Notes, \(sample.id.prefix(8)), Running")
    #expect(try cell(3).accessibilityValue() as? String == "Notes, \(sample.worker.prefix(8))")
    let showMenu = #selector(NSView.accessibilityPerformShowMenu)
    #expect(busy.isAccessibilitySelectorAllowed(showMenu))
    #expect(try !cell(0).isAccessibilitySelectorAllowed(showMenu))
    let menu = try #require(table.menu)
    #expect(busy.accessibilityPerformShowMenu())
    sidebar.menuNeedsUpdate(menu)
    #expect(menu.items.first?.representedObject as? ProfileEdit == .rename(entries[0].config))
    #expect(table.selectedRow == 0)
    // Detach before AppKit starts tracking the menu.
    window.contentView = nil
    #expect(menu.items.isEmpty)
    #expect(!busy.accessibilityPerformShowMenu())
}

@MainActor @Test func `reopening the sidebar reflects a change of server while hidden`() async throws {
    let server = CatalogServer()
    let book = Notebook(daemon: Daemon(http: server))
    await book.refresh()
    book.select(.named(server.first.worker))
    let rect = NSRect(x: 0, y: 0, width: 780, height: 640)
    let window = NSWindow(contentRect: rect, styleMask: .borderless, backing: .buffered, defer: false)
    let show = installHome(book, in: window)
    defer { window.contentView = nil }
    let host = try #require(window.contentView)
    show(false)
    show(true)
    let list = try #require(control(NSTableView.self, in: host))
    let rows = list.numberOfRows
    #expect(list.selectedRow == rows - 1)
    show(false)

    await server.switchAccount()
    await book.refresh()
    try #require(book.suspended)
    show(true)
    let sidebar = try #require(control(NSHostingView<AssistantList>.self, in: host))
    #expect(sidebar.rootView.suspended && sidebar.rootView.named == nil)
    #expect(list.numberOfRows == 0)
    #expect(list.selectedRow == -1)
    show(false)

    await server.rename()
    await book.refresh(acceptChange: true)
    try #require(!book.suspended && book.selection == .primary)
    show(true)
    #expect(control(NSTableView.self, in: host) === list)
    #expect(list.numberOfRows == rows)
    #expect(list.selectedRow == 0)
    #expect(sidebar.rootView.named?.first?.config.name == "Notes 2")
    #expect(!sidebar.rootView.suspended && !sidebar.rootView.loading)
}
