import AppKit
@testable import AssistantKit
@testable import EvAssistant
import Foundation
import SwiftUI
import Testing

func sidebarCatalog(_ entries: [CatalogEntry], rows: Data = Data("[]".utf8)) throws -> Catalog {
    let domain = DaemonInfo.Owner(server: "local", account: "me")
    return try Catalog(
        host: DaemonInfo(api: 1, build: "test", capabilities: [], owner: domain),
        profiles: ProfileCatalog(primary: .init(revision: "1", labels: []), named: entries),
        sessions: Sessions(data: rows, tag: nil, domain: domain), socket: "unused",
    )
}

@MainActor @Test(arguments: [0, 10, 100, 195, 499, 500, 501, 1000])
func `assistant duplicate badges use exact unfiltered names`(count: Int) throws {
    let first = ["Default", "ev", "default", "EV", "Cafe\u{301}", "Café", "repeat", "repeat", "Unique"]
    var names = (0 ..< count).map { first.indices.contains($0) ? first[$0] : "Name \($0)" }
    if count >= 20 {
        names[count - 3] = "repeat"
        names[count - 2] = "tail"
        names[count - 1] = "tail"
    }
    let rows: [[String: [String: Any]]] = names.enumerated().map { index, name in
        ["config": [
            "id": String(format: "%032x", index + 1),
            "name": name,
            "instructions": "",
            "revision": "1",
            "labels": [],
        ]]
    }
    let entries = try JSONDecoder().decode([CatalogEntry].self, from: JSONSerialization.data(withJSONObject: rows))
    let duplicates = try sidebarCatalog(entries).duplicateNames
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
    list.selectRowIndexes(IndexSet(integer: 1), byExtendingSelection: false)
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
    #expect(old == 0)
    #expect(rows(matching: "Notes 3") == 2) // Group heading and one match.
    #expect(rows(matching: "") == all)
    #expect(list.selectedRow == all - 1)
}

@MainActor private func installHome(_ book: Notebook, in window: NSWindow) -> (Bool) -> Void {
    let voice = VoiceController(daemon: book.daemon)
    let navigation = SidebarNavigation()
    func home(_ showing: Bool) -> some View {
        Home(
            book: book,
            editor: .constant(nil),
            sidebar: .constant(showing),
            tasks: .constant(false),
            navigation: navigation,
        )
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
    let selection = ConversationID.named(insertWhileHidden ? server.second.worker : server.first.worker)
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

private func numberedAssistants(_ count: Int) -> [CatalogEntry] {
    (1 ... count).map { index in
        let profile = Profile(
            id: String(format: "%032x", index), name: "Assistant \(index)",
            instructions: "", project: nil, revision: "1",
        )
        return CatalogEntry(config: profile, current: nil)
    }
}

@MainActor @Test func `sidebar search keeps the visible assistant and offscreen selection`() throws {
    var entries = numberedAssistants(80)
    let selected = ConversationID.named(entries[39].config.id)
    var catalog = try sidebarCatalog(entries)
    let rect = NSRect(x: 0, y: 0, width: 228, height: 433)
    let window = NSWindow(contentRect: rect, styleMask: .borderless, backing: .buffered, defer: false)
    let sidebar = AssistantScroll(frame: rect)
    window.contentView = sidebar
    defer { window.contentView = nil }
    func search(_ filter: String, selected id: ConversationID? = nil) {
        sidebar.update(AssistantTable(
            catalog: catalog, selected: id ?? selected, filter: SidebarFilter(text: filter),
            select: { _ in Issue.record("filtering changed the conversation") }, action: { _ in },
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
    search("Ass")
    #expect(list.numberOfRows == entries.count + 1)
    #expect(list.selectedRow == row - 1)
    #expect(abs(list.rect(ofRow: row - 1).minY - list.visibleRect.minY - y) <= 0.5)
    search("")
    #expect(abs(list.rect(ofRow: row).minY - list.visibleRect.minY - y) <= 0.5)

    let first = entries.removeFirst()
    entries.append(first)
    catalog = try sidebarCatalog(entries)
    search("")
    #expect(list.selectedRow == row - 1)
    #expect(abs(list.rect(ofRow: row - 1).minY - list.visibleRect.minY - y) <= 0.5)
    entries.insert(entries.removeLast(), at: 0)
    catalog = try sidebarCatalog(entries)
    search("")
    checkNarrowing(list, row: row) { search($0) }
    search("Assistant 40")
    search("Assistant 40", selected: .primary)
    #expect(list.selectedRow == -1)
    search("No match")
    #expect(list.numberOfRows == 0 && list.selectedRow == -1)
    #expect(sidebar.table.emptyMessage == "No matches")
    window.setContentSize(NSSize(width: 206, height: 310))
    search("")
    #expect(list.selectedRow == row)
    #expect(list.visibleRect.minY == 0)
}

@MainActor @Test(arguments: [80, 460])
func `quick switch reveals a destination hidden by a sidebar filter`(count: Int) async throws {
    let entries = numberedAssistants(count)
    let catalog = try sidebarCatalog(entries)
    let destination = try #require(catalog[.named(entries[count - 1].config.id)])
    let navigation = SidebarNavigation()
    let sidebar = AssistantScroll(frame: NSRect(x: 0, y: 0, width: 236, height: 420))
    let window = NSWindow(contentRect: sidebar.frame, styleMask: .borderless, backing: .buffered, defer: false)
    window.contentView = sidebar
    defer { window.contentView = nil }
    let table = sidebar.table
    func render(_ selection: ConversationID, rows: Int) async throws {
        sidebar.update(AssistantTable(
            catalog: catalog, selected: selection, filter: navigation.filter, revealRequest: navigation.revealRequest,
            select: { _ in Issue.record("unexpected navigation") }, action: { _ in },
        ))
        await sidebar.preparing?.value
        sidebar.layoutSubtreeIfNeeded()
        try #require(table.numberOfRows == rows)
    }
    navigation.filter.text = "Default"
    try await render(.primary, rows: 2)
    navigation.reveal(destination)
    try await render(destination.id, rows: count + 2)
    try #require(table.selectedRow == count + 1)
    #expect(table.visibleRect.intersects(table.rect(ofRow: table.selectedRow)))
    table.scrollRowToVisible(0)
    try await render(destination.id, rows: count + 2)
    #expect(table.visibleRect.minY == 0)
    navigation.reveal(destination)
    try await render(destination.id, rows: count + 2)
    #expect(table.visibleRect.intersects(table.rect(ofRow: table.selectedRow)))
}

@MainActor @Test func `a newer sidebar search supersedes pending results`() async throws {
    // Observe every reload, including a stale result immediately replaced
    // by the right one. NSTableView reads its row count synchronously.
    final class Reloads: NSObject, NSTableViewDataSource {
        let sidebar: AssistantScroll
        var counts: [Int] = []

        init(_ sidebar: AssistantScroll) {
            self.sidebar = sidebar
        }

        func numberOfRows(in table: NSTableView) -> Int {
            let count = sidebar.numberOfRows(in: table)
            counts.append(count)
            return count
        }
    }
    let catalog = try sidebarCatalog(numberedAssistants(460))
    let sidebar = AssistantScroll(frame: NSRect(x: 0, y: 0, width: 236, height: 420))
    func search(_ text: String) {
        sidebar.update(AssistantTable(
            catalog: catalog, selected: .primary, filter: SidebarFilter(text: text),
            select: { _ in Issue.record("unexpected navigation") }, action: { _ in },
        ))
    }
    search("Default")
    await sidebar.preparing?.value
    let reloads = Reloads(sidebar)
    sidebar.table.dataSource = reloads
    // Submit both searches before the main actor can install either result.
    search("Assistant")
    let first = try #require(sidebar.preparing)
    search("Default")
    let latest = try #require(sidebar.preparing)
    #expect(first.isCancelled)
    await latest.value
    await first.value
    #expect(Set(reloads.counts) == [2])
    #expect(sidebar.table.numberOfRows == 2)
    #expect(sidebar.list.positions == [.primary: 1])
    #expect(sidebar.table.selectedRow == 1)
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
    #expect(table.selectedRow == 1)
    #expect(book.selection == .primary)
}

@MainActor private func checkDefaultMenu(_ menu: NSMenu, sidebar: AssistantScroll) {
    sidebar.menuNeedsUpdate(menu)
    #expect(menu.items.map(\.title) == ["Move to project", "Edit Labels…"])
    sidebar.table.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
    #expect(sidebar.table.selectedRow == 1)
}

@MainActor private func openInstructions(_ menu: NSMenu, sidebar: AssistantScroll) throws {
    sidebar.menuNeedsUpdate(menu)
    #expect(menu.items.map(\.title) == [
        "Rename Assistant…", "Edit Instructions…", "", "Move to project", "Edit Labels…",
    ])
    let instructions = try #require(menu.item(withTitle: "Edit Instructions…"))
    _ = try NSApp.sendAction(#require(instructions.action), to: sidebar, from: instructions)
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
    func update(_ profile: Profile?, suspended: Bool = false, selected: ConversationID? = nil) throws {
        let entries = profile.map { [CatalogEntry(config: $0, current: nil)] } ?? []
        try sidebar.update(AssistantTable(
            catalog: suspended ? nil : sidebarCatalog(entries), selected: selected ?? .named(id),
            filter: SidebarFilter(),
            select: { _ in Issue.record("programmatic selection changed the conversation") },
            action: {
                if case let .edit(change) = $0 {
                    editor = change
                }
            },
        ))
        sidebar.layoutSubtreeIfNeeded()
    }
    let menu = try #require(sidebar.table.menu)
    try update(original, selected: .primary)
    checkDefaultMenu(menu, sidebar: sidebar)
    try update(original)
    try #require(sidebar.table.selectedRow == 2)
    try openInstructions(menu, sidebar: sidebar)
    #expect(editor == .instructions(original))
    let command = try #require(menu.items.first)
    let action = try #require(command.action)
    func invoke() {
        _ = NSApp.sendAction(action, to: sidebar, from: command)
    }
    invoke()
    #expect(editor == .rename(original))
    editor = nil
    try update(renamed)
    invoke()
    #expect(editor == nil)
    try update(nil)
    invoke()
    #expect(editor == nil)
    try update(nil, suspended: true)
    try update(original)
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
    try sidebar.update(AssistantTable(
        catalog: sidebarCatalog(entries), selected: .primary, filter: SidebarFilter(),
        select: { _ in }, action: { _ in },
    ))
    sidebar.layoutSubtreeIfNeeded()
    let table = try #require(control(NSTableView.self, in: sidebar))
    #expect(table.accessibilityLabel() == "Sidebar")
    func cell(_ row: Int) throws -> NSView {
        try #require(table.view(atColumn: 0, row: row, makeIfNecessary: true))
    }
    #expect(try cell(0).accessibilityRole()?.rawValue == "AXHeading")
    let busy = try cell(2)
    #expect(busy.accessibilityRole() == .staticText)
    #expect(busy.accessibilityChildren()?.isEmpty != false)
    let middle = NSPoint(x: busy.frame.midX, y: busy.frame.midY)
    #expect(busy.hitTest(middle) === busy)
    #expect(busy.accessibilityValue() as? String == "Notes, \(sample.id.prefix(8)), Assistant, Running, On this Mac")
    #expect(try cell(3).accessibilityValue() as? String == "Notes, \(sample.worker.prefix(8)), Assistant, On this Mac")
    let showMenu = #selector(NSView.accessibilityPerformShowMenu)
    #expect(busy.isAccessibilitySelectorAllowed(showMenu))
    #expect(try cell(0).isAccessibilitySelectorAllowed(showMenu))
    let menu = try #require(table.menu)
    #expect(busy.accessibilityPerformShowMenu())
    sidebar.menuNeedsUpdate(menu)
    guard case let .edit(change) = menu.items.first?.representedObject as? SidebarAction else {
        Issue.record("The assistant menu lost its edit target.")
        return
    }
    #expect(change == .rename(entries[0].config))
    #expect(table.selectedRow == 1)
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
    #expect(sidebar.rootView.suspended && sidebar.rootView.catalog == nil)
    #expect(list.numberOfRows == 0)
    #expect(list.selectedRow == -1)
    show(false)

    await server.rename()
    await book.refresh(acceptChange: true)
    try #require(!book.suspended && book.selection == .primary)
    show(true)
    #expect(control(NSTableView.self, in: host) === list)
    #expect(list.numberOfRows == rows)
    #expect(list.selectedRow == 1)
    #expect(sidebar.rootView.catalog?.named.first?.config.name == "Notes 2")
    #expect(!sidebar.rootView.suspended && !book.loading)
}
