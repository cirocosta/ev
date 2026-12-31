import AppKit
@testable import AssistantKit
@testable import EvAssistant
import struct EvKit.SessionLabel
import Testing

private struct Directory {
    let assistant: ConversationID
    let session: ConversationID
    let closed: ConversationID
    let catalog: Catalog

    init() throws {
        let sample = SampleChapter()
        assistant = .named(sample.worker)
        session = .session(id: sample.id, incarnation: sample.life)
        closed = .session(id: sample.log, incarnation: sample.life)
        let profile = Profile(
            id: sample.worker, name: "Work", instructions: "", project: "/Volumes/Client", revision: "v1",
            labels: [SessionLabel(key: "project", value: "ev"), SessionLabel(key: "team", value: "Core")],
        )
        let rows = Data("""
        [{"id":"\(sample.id)","incarnation":"\(sample.life)","status":"idle","title":"Sidebar scrolling",
          "labels":[{"key":"project","value":"ev"},{"key":"team","value":"Mac UI"}],
          "label_revision":7,"cwd":"/tmp/independent"},
         {"id":"\(sample.log)","incarnation":"\(sample.life)","status":"closed","title":"Archived case",
          "labels":[{"key":"project","value":"ev"}],"label_revision":8}]
        """.utf8)
        catalog = try sidebarCatalog([CatalogEntry(config: profile, current: nil)], rows: rows)
    }
}

@Test func `a group holds assistants and sessions regardless of directory`() throws {
    let d = try Directory()
    let project = ConversationGroup("project", value: "ev")
    let missing = ConversationGroup("project")
    var filter = SidebarFilter()
    let list = ConversationList(d.catalog, filter: filter)
    #expect(list.headings == [missing: 0, project: 2])
    #expect(list.rows.map(\.id) == [nil, .primary, nil, d.assistant, d.session])
    #expect(list.rows[2].count == 2)
    #expect(d.catalog[d.session]?.detail == "independent")
    #expect(d.catalog[d.assistant]?.detail == "Client")
    filter.collapsed.insert(project)
    #expect(ConversationList(d.catalog, filter: filter).rows.map(\.id) == [nil, .primary, nil])
    filter.text = "project=ev"
    #expect(ConversationList(d.catalog, filter: filter).rows.map(\.id) == [nil, d.assistant, d.session])
    filter.text = ""
    filter.key = "team"
    let byTeam = ConversationList(d.catalog, filter: filter)
    #expect(byTeam.rows.map(\.id) == [nil, .primary, nil, d.assistant, nil, d.session])
    #expect(byTeam.rows[3].group.name == "Core")
    #expect(byTeam.rows[5].group.name == "Mac UI")
    filter.archived = true
    #expect(ConversationList(d.catalog, filter: filter).rows.map(\.id) == [nil, d.closed])
    let closed = try #require(d.catalog[d.closed])
    #expect(missing.replacement(for: closed) == nil)
}

@Test func `archive labels stay in the move menu without creating active headings`() async throws {
    let life = newID()
    let rows = (0 ..< 2000).map { index in
        let id = String(format: "%032x", index + 1)
        return """
        {"id":"\(id)","incarnation":"\(life)","status":"closed","title":"Case \(index)",
         "labels":[{"key":"project","value":"past\(index)"}],"label_revision":1}
        """
    }
    let catalog = try sidebarCatalog([], rows: Data(("[" + rows.joined(separator: ",") + "]").utf8))
    let missing = ConversationGroup("project")
    let empty = SessionLabel(key: "project", value: "future")
    let shared = SessionLabel(key: "project", value: "past4")
    var filter = SidebarFilter(emptyGroups: [empty, shared, SessionLabel(key: "team", value: "other")])
    #expect(filter.groups(in: catalog).count == 2002)
    let active = ConversationList(catalog, filter: filter)
    #expect(active.headings == [missing: 0, ConversationGroup(empty): 2, ConversationGroup(shared): 3])
    filter.text = "project=past4"
    #expect(ConversationList(catalog, filter: filter).rows.isEmpty)
    filter.archived = true
    let matches = ConversationList(catalog, filter: filter)
    #expect(matches.headings == [ConversationGroup(shared): 0])
    #expect(matches.rows.last?.item?.name == "Case 4")
    let query = SwitchMatches.Query(catalog: catalog, text: filter.text, archived: true)
    let found = try await SwitchMatches.find(query, recent: [.primary])
    #expect(found.items.map(\.id) == matches.rows.compactMap(\.id))
}

@Test(arguments: [0, 100])
func `dense and sparse headings preserve exact labels and collapsed positions`(_ archived: Int) throws {
    let values = ["z", "é", "a", "No project", "e\u{301}", "a"]
    let profiles = values.map { value in
        let label = SessionLabel(key: "project", value: value)
        let profile = Profile(
            id: newID(), name: value, instructions: "", project: nil, revision: "1", labels: [label],
        )
        return CatalogEntry(config: profile, current: nil)
    }
    let history = (0 ..< archived).map { index in
        """
        {"id":"\(newID())","incarnation":"\(newID())","status":"closed",
         "labels":[{"key":"project","value":"past\(index)"}],"label_revision":1}
        """
    }
    let catalog = try sidebarCatalog(profiles, rows: Data(("[" + history.joined(separator: ",") + "]").utf8))
    let missing = ConversationGroup("project")
    let ordered = ["No project", "a", "e\u{301}", "z", "é"].map { ConversationGroup("project", value: $0) }
    var filter = SidebarFilter(collapsed: [ordered[1]])
    let list = ConversationList(catalog, filter: filter)
    #expect(list.rows.filter { $0.id == nil }.map(\.group) == [missing] + ordered)
    #expect(list.rows[4].collapsed && list.rows[4].count == 2)
    #expect(list.positions.count == 5)
    for (id, index) in list.positions {
        #expect(list.rows[index].id == id)
    }

    filter.text = "project="
    let matches = ConversationList(catalog, filter: filter)
    #expect(matches.rows.filter { $0.id == nil }.map(\.group) == ordered)
    #expect(matches.positions.count == values.count)
}

@Test func `moves replace a single key and the missing group removes it`() throws {
    let d = try Directory()
    let missing = ConversationGroup("project")
    let literal = ConversationGroup("project", value: "No project")
    #expect(missing != literal)
    for id in [d.session, d.assistant] {
        let item = try #require(d.catalog[id])
        let team = try #require(item.label("team"))
        #expect(ConversationGroup("project", value: "ev").replacement(for: item) == nil)
        #expect(missing.replacement(for: item) == [team])
        #expect(literal.replacement(for: item)?.map(\.description) == ["project=No project", team.description])
    }
    let full = (0 ..< 32).map { SessionLabel(key: "key\($0)", value: "a") }.sorted()
    let profile = Profile(id: newID(), name: "Full", instructions: "", project: nil, revision: "1", labels: full)
    let catalog = try sidebarCatalog([CatalogEntry(config: profile, current: nil)])
    let item = try #require(catalog[.named(profile.id)])
    #expect(ConversationGroup("project", value: "x").replacement(for: item) == nil)
    #expect(ConversationGroup("key8", value: "x").replacement(for: item)?.count == 32)
    #expect(ConversationGroup("key8").replacement(for: item)?.count == 31)
}

@Test func `selectors combine with name terms and distinguish exact label values`() throws {
    let d = try Directory()
    func results(_ query: String) -> [ConversationID] {
        let search = ConversationSearch(query)
        return d.catalog.items.filter { !$0.archived && search.matches($0) }.map(\.id)
    }
    #expect(results("project=ev team=") == [d.assistant, d.session])
    #expect(results(#"SIDEBAR team="Mac UI" project=ev"#) == [d.session])
    #expect(results("client project=ev") == [d.assistant])
    #expect(results("team=core").isEmpty)
    #expect(results("PROJECT=ev").isEmpty)
    #expect(results("project=ev other=").isEmpty)
    #expect(ConversationGroup("project", value: "é") != ConversationGroup("project", value: "e\u{301}"))
}

@Test func `quoted search terms preserve literal equals signs and escaped quotes`() throws {
    let profile = Profile(
        id: newID(), name: "Prototype x=y", instructions: "", project: nil, revision: "1",
        labels: [SessionLabel(key: "area", value: #"Mac "UI" \ 2"#)],
    )
    let catalog = try sidebarCatalog([CatalogEntry(config: profile, current: nil)])
    let item = try #require(catalog[.named(profile.id)])
    #expect(ConversationSearch(#""x=y""#).matches(item))
    #expect(!ConversationSearch("x=y").matches(item))
    #expect(ConversationSearch(#"area="Mac \"UI\" \\ 2""#).matches(item))
}

@MainActor @Test func `a delayed switch respects search, marked text and keyboard selection`() {
    let sidebar = AssistantScroll(frame: NSRect(x: 0, y: 0, width: 236, height: 480))
    #expect(!ConversationField.acceptsFocus(from: sidebar.table, current: nil, explicit: false))
    #expect(ConversationField.acceptsFocus(from: sidebar.table, current: nil, explicit: true))

    let editor = NSTextView()
    editor.isFieldEditor = true
    #expect(!ConversationField.acceptsFocus(from: editor, current: nil, explicit: true))
    editor.isFieldEditor = false
    #expect(ConversationField.acceptsFocus(from: editor, current: .message, explicit: false))
    editor.setMarkedText("ni", selectedRange: NSRange(location: 2, length: 0), replacementRange: NSRange())
    #expect(!ConversationField.acceptsFocus(from: editor, current: .message, explicit: true))
}

@Test @MainActor func `quick switch returns to the previous chat and excludes archived history by default`(
) async throws {
    let d = try Directory()
    let navigation = SidebarNavigation()
    for id in [d.closed, .primary, d.assistant, d.session, d.assistant] {
        navigation.visited(id)
    }
    var query = SwitchMatches.Query(catalog: d.catalog)
    let recent = try await SwitchMatches.find(query, recent: navigation.recent)
    #expect(recent.items.map(\.id) == [d.session, .primary, d.assistant])
    query.text = "project=ev"
    let found = try await SwitchMatches.find(query, recent: navigation.recent)
    #expect(found.items.map(\.id) == [d.assistant, d.session])
    query.archived = true
    let archived = try await SwitchMatches.find(query, recent: navigation.recent)
    #expect(archived.items.map(\.id) == [d.closed])
    navigation.filter.text = "Other"
    let session = try #require(d.catalog[d.session])
    navigation.toggle(session.group(by: "project"))
    navigation.reveal(session)
    #expect(navigation.filter == SidebarFilter())
    navigation.reset()
    #expect(navigation.recent.isEmpty)
}

@Test func `quick switch finds an exact title beyond a page of matches`() async throws {
    let entries = (0 ..< 600).map { index in
        let name = index == 599 ? "test" : "test \(index)"
        return CatalogEntry(
            config: Profile(id: newID(), name: name, instructions: "", project: nil, revision: "1"),
            current: nil,
        )
    }
    let catalog = try sidebarCatalog(entries)
    let found = try await SwitchMatches.find(.init(catalog: catalog, text: "test"), recent: [])
    #expect(found.items.count == 80)
    #expect(found.items.first?.name == "test")
    #expect(found.more)
    let rows = await ConversationList.prepare(catalog, filter: SidebarFilter(text: "test 523"))
    #expect(rows.rows.last?.item?.name == "test 523")
}

@Test @MainActor func `only a drag within the same catalog snapshot can move a row`() throws {
    let d = try Directory()
    let scroll = AssistantScroll(frame: NSRect(x: 0, y: 0, width: 236, height: 640))
    let window = NSWindow(contentRect: scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
    window.contentView = scroll
    defer { window.contentView = nil }
    func update(_ catalog: Catalog?) {
        scroll.update(AssistantTable(
            catalog: catalog, selected: .primary, filter: SidebarFilter(),
            select: { _ in Issue.record("Drag changed the selection") }, action: { _ in },
        ))
        scroll.layoutSubtreeIfNeeded()
    }
    update(d.catalog)
    scroll.dragging = d.catalog[d.assistant]
    #expect(scroll.dropTarget(at: 1) == ConversationGroup("project"))
    #expect(scroll.dropTarget(at: 3) == nil)
    #expect(scroll.dropTarget(at: 4) == nil)
    #expect(scroll.table.selectedRow == 1)
    scroll.dragging = d.catalog[.primary]
    #expect(scroll.dropTarget(at: 2) == ConversationGroup("project", value: "ev"))
    #expect(scroll.dropTarget(at: 4) == ConversationGroup("project", value: "ev"))
    scroll.dragging = d.catalog[d.session]
    try update(sidebarCatalog([]))
    #expect(scroll.dropTarget(at: 1) == nil)
    update(nil)
    #expect(scroll.dragging == nil)
}

@Test func `a different label byte sequence invalidates the sidebar and Quick Switch`() throws {
    let catalog = try Directory().catalog
    let first = "project=é"
    let second = "project=e\u{301}"
    #expect(SidebarFilter(text: first) != SidebarFilter(text: second))
    #expect(SwitchMatches.Query(catalog: catalog, text: first) != SwitchMatches.Query(catalog: catalog, text: second))
}

@MainActor private func mouse(_ kind: NSEvent.EventType, row: Int, in table: ConversationTable) throws -> NSEvent {
    let y = row < 0 ? -15 : table.rect(ofRow: row).midY
    let location = table.convert(NSPoint(x: 80, y: y), to: nil)
    return try #require(NSEvent.mouseEvent(
        with: kind, location: location, modifierFlags: [], timestamp: 0, windowNumber: table.window?.windowNumber ?? 0,
        context: nil, eventNumber: 0, clickCount: 1, pressure: 0.5,
    ))
}

@Test @MainActor func `a poll between mouse down and release keeps the click only on the same row`() throws {
    let d = try Directory()
    let frame = NSRect(x: 0, y: 0, width: 236, height: 440)
    let scroll = AssistantScroll(frame: frame)
    let window = NSWindow(contentRect: frame, styleMask: .borderless, backing: .buffered, defer: false)
    window.contentView = scroll
    defer { window.contentView = nil }
    var selected: [ConversationID] = []
    func render(_ catalog: Catalog) {
        scroll.update(AssistantTable(
            catalog: catalog, selected: .primary, filter: SidebarFilter(),
            select: { selected.append($0) }, action: { _ in },
        ))
        scroll.layoutSubtreeIfNeeded()
    }
    let table = scroll.table
    render(d.catalog)
    _ = table.view(atColumn: 0, row: 3, makeIfNecessary: true)
    try table.mouseDown(with: mouse(.leftMouseDown, row: 3, in: table))
    try render(sidebarCatalog(d.catalog.named))
    try table.mouseUp(with: mouse(.leftMouseUp, row: 3, in: table))
    #expect(selected == [d.assistant])
    render(d.catalog)
    _ = table.view(atColumn: 0, row: 3, makeIfNecessary: true)
    try table.mouseDown(with: mouse(.leftMouseDown, row: 3, in: table))
    try render(Directory().catalog)
    try table.mouseUp(with: mouse(.leftMouseUp, row: 3, in: table))
    #expect(selected == [d.assistant])
}

@Test @MainActor func `a drag commits only on release and Escape or detaching cancels it`() throws {
    let d = try Directory()
    let frame = NSRect(x: 0, y: 0, width: 236, height: 580)
    let scroll = AssistantScroll(frame: frame)
    let window = NSWindow(contentRect: frame, styleMask: .borderless, backing: .buffered, defer: false)
    window.contentView = scroll
    defer { window.contentView = nil }
    var moves: [ConversationID] = []
    var newGroup: String?
    var visible = false
    scroll.update(AssistantTable(
        catalog: d.catalog, selected: .primary, filter: SidebarFilter(),
        select: { _ in Issue.record("Drag changed selection") },
        action: { change in
            switch change {
            case let .move(item, group):
                #expect(group == ConversationGroup("project"))
                moves.append(item.id)
            case let .drag(badge): visible = badge != nil
            case let .organize(.value(key, _)): newGroup = key
            default: Issue.record("Unexpected action")
            }
        },
    ))
    scroll.layoutSubtreeIfNeeded()
    let table = scroll.table
    _ = table.view(atColumn: 0, row: 3, makeIfNecessary: true)
    func lift() throws {
        try table.mouseDown(with: mouse(.leftMouseDown, row: 3, in: table))
        try table.mouseDragged(with: mouse(.leftMouseDragged, row: 1, in: table))
        #expect(visible)
        #expect(scroll.destination == ConversationGroup("project"))
        #expect(table.selectedRow == 1)
    }
    try lift()
    #expect(moves.isEmpty)
    try table.mouseUp(with: mouse(.leftMouseUp, row: 0, in: table))
    #expect(!visible && scroll.destination == nil)
    #expect(moves == [d.assistant])
    try lift()
    table.cancelTracking()
    try table.mouseUp(with: mouse(.leftMouseUp, row: 1, in: table))
    #expect(moves.count == 1)
    try lift()
    try table.mouseUp(with: mouse(.leftMouseUp, row: -1, in: table))
    #expect(newGroup == "project")
    try lift()
    window.contentView = nil
    #expect(!visible && scroll.dragging == nil)
    #expect(moves.count == 1)
}
