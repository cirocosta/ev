import AppKit
import AssistantKit
import SwiftUI

/// Keep selection tied to the assistant ID, even when the selected
/// row is filtered out or hasn't been drawn yet.
struct AssistantTable: NSViewRepresentable {
    let entries: [CatalogEntry]
    let selected: AssistantID
    let suspended: Bool
    let filter: String
    let select: (AssistantID) -> Void
    let edit: (ProfileEdit) -> Void

    func makeNSView(context _: Context) -> AssistantScroll {
        AssistantScroll(frame: .zero)
    }

    func updateNSView(_ scroll: AssistantScroll, context _: Context) {
        scroll.update(self)
    }
}

private struct AssistantItem: Equatable {
    let id: AssistantID?
    let name: String
    var profile: Profile?
    var badge: String?
    var running = false
}

private extension AssistantTable {
    var items: [AssistantItem] {
        guard !suspended else { return [] }
        var rows: [AssistantItem] = []
        func matches(_ name: String) -> Bool {
            filter.isEmpty || name.localizedStandardContains(filter)
        }
        if matches("ev Default") {
            rows.append(AssistantItem(id: .primary, name: "Default"))
        }
        rows.append(AssistantItem(id: nil, name: "Assistants"))
        let duplicates = AssistantList.duplicateNames(entries)
        for entry in entries where matches(entry.config.name) {
            let config = entry.config
            rows.append(AssistantItem(
                id: .named(config.id), name: config.name, profile: config,
                badge: duplicates.contains(config.name) ? String(config.id.prefix(8)) : nil,
                running: entry.current?.status == "running",
            ))
        }
        return rows
    }
}

final class AssistantScroll: NSScrollView {
    private let table = NSTableView()
    private var rows: [AssistantItem] = []
    private var source: AssistantTable?
    private var updating = false
    private weak var menuCell: AssistantCell?

    override init(frame: NSRect) {
        super.init(frame: frame)
        drawsBackground = false
        hasVerticalScroller = true
        autohidesScrollers = true
        borderType = .noBorder
        table.style = .sourceList
        table.backgroundColor = .clear
        table.headerView = nil
        table.floatsGroupRows = false
        table.allowsEmptySelection = true
        table.usesAutomaticRowHeights = false
        table.setAccessibilityLabel("Sidebar")
        table.columnAutoresizingStyle = .lastColumnOnlyAutoresizingStyle
        let column = NSTableColumn(identifier: .init("assistant"))
        column.resizingMask = .autoresizingMask
        table.addTableColumn(column)
        table.dataSource = self
        table.delegate = self
        table.menu = NSMenu()
        table.menu?.delegate = self
        documentView = table
    }

    @available(*, unavailable)
    required init?(coder _: NSCoder) {
        fatalError()
    }

    override func viewWillMove(toWindow newWindow: NSWindow?) {
        if newWindow == nil {
            invalidateMenu()
        }
        super.viewWillMove(toWindow: newWindow)
    }

    func update(_ next: AssistantTable) {
        let old = source
        source = next
        let catalogChanged = old?.suspended != next.suspended || old?.entries != next.entries
        let changed = catalogChanged || old?.filter != next.filter
        guard changed || old?.selected != next.selected else { return }
        updating = true
        defer { updating = false }
        if changed {
            replace(with: next.items, filterOnly: !catalogChanged)
        }
        select(next.selected)
    }

    private func select(_ id: AssistantID) {
        if let target = rows.firstIndex(where: { $0.id == id }) {
            if table.selectedRow != target {
                table.selectRowIndexes(IndexSet(integer: target), byExtendingSelection: false)
            }
        } else {
            table.deselectAll(nil)
        }
    }

    private func replace(with items: [AssistantItem], filterOnly: Bool) {
        guard rows != items else { return }
        invalidateMenu()
        let anchor = anchor(in: items)
        if filterOnly {
            filter(to: items)
        } else {
            rows = items
            table.reloadData()
        }
        let target = anchor.map { table.rect(ofRow: $0.row).minY + $0.offset } ?? 0
        let end = table.frame.height - contentView.bounds.height
        let point = NSPoint(x: 0, y: max(0, min(target, end)))
        if point != contentView.bounds.origin {
            contentView.scroll(to: point)
            reflectScrolledClipView(contentView)
        }
    }

    /// Keep the first visible name that still matches at its current y.
    /// Without a shared row the next result set starts at the top.
    private func anchor(in items: [AssistantItem]) -> (row: Int, offset: CGFloat)? {
        let visible = contentView.bounds
        let range = table.rows(in: visible)
        guard rows.indices.contains(range.location) else { return nil }
        for row in range.location ..< min(rows.count, NSMaxRange(range)) {
            guard let id = rows[row].id, let index = items.firstIndex(where: { $0.id == id }) else { continue }
            return (index, visible.minY - table.rect(ofRow: row).minY)
        }
        return nil
    }

    /// A search can only hide or reveal rows. Keep the other cells
    /// and their heights instead of reloading the list on each key.
    private func filter(to items: [AssistantItem]) {
        let old = Set(rows.map(\.id))
        let new = Set(items.map(\.id))
        let remove = IndexSet(rows.indices.filter { !new.contains(rows[$0].id) })
        let insert = IndexSet(items.indices.filter { !old.contains(items[$0].id) })
        table.beginUpdates()
        rows = items
        table.removeRows(at: remove, withAnimation: [])
        table.insertRows(at: insert, withAnimation: [])
        table.endUpdates()
    }
}

extension AssistantScroll: NSTableViewDataSource, NSTableViewDelegate {
    func numberOfRows(in _: NSTableView) -> Int {
        rows.count
    }

    func tableView(_ table: NSTableView, selectionIndexesForProposedSelection proposed: IndexSet) -> IndexSet {
        guard let row = proposed.first, rows.indices.contains(row), rows[row].id != nil else {
            return table.selectedRowIndexes
        }
        return proposed
    }

    func tableView(_: NSTableView, isGroupRow row: Int) -> Bool {
        rows[row].id == nil
    }

    func tableView(_: NSTableView, typeSelectStringFor _: NSTableColumn?, row: Int) -> String? {
        rows[row].id == nil ? nil : rows[row].name
    }

    func tableViewSelectionDidChange(_: Notification) {
        guard !updating, let source else { return }
        guard window != nil, !source.suspended, rows.indices.contains(table.selectedRow),
              let id = rows[table.selectedRow].id
        else {
            // Ignore a late notification from the detached table. The
            // same snapshot can be attached again without an update.
            updating = true
            select(source.selected)
            updating = false
            return
        }
        source.select(id)
    }

    func tableView(_ table: NSTableView, heightOfRow row: Int) -> CGFloat {
        max(table.rowHeight, rows[row].badge == nil ? 30 : 38)
    }

    func tableView(_ table: NSTableView, viewFor _: NSTableColumn?, row: Int) -> NSView? {
        let item = rows[row]
        if item.id == nil {
            let label = NSTextField(labelWithString: item.name)
            label.setAccessibilityRole(.init(rawValue: "AXHeading"))
            return label
        }
        let key = NSUserInterfaceItemIdentifier("assistantCell")
        let cell = table.makeView(withIdentifier: key, owner: self) as? AssistantCell ?? AssistantCell()
        cell.identifier = key
        cell.show(item)
        return cell
    }
}

extension AssistantScroll: NSMenuDelegate {
    /// VoiceOver can ask for the menu of an unselected assistant.
    /// AppKit does not set clickedRow for this action.
    fileprivate func showMenu(for cell: AssistantCell) -> Bool {
        let row = table.row(for: cell)
        guard window != nil, rows.indices.contains(row), rows[row].profile != nil else { return false }
        menuCell = cell
        // Return the AX reply before entering AppKit's menu tracking loop.
        DispatchQueue.main.async { [weak self, weak cell] in
            guard let self, let cell, menuCell === cell else { return }
            defer { menuCell = nil }
            guard window != nil, table.row(for: cell) == row else { return }
            table.menu?.popUp(positioning: nil, at: NSPoint(x: 28, y: cell.bounds.midY), in: cell)
        }
        return true
    }

    private func invalidateMenu() {
        menuCell = nil
        guard let menu = table.menu, !menu.items.isEmpty else { return }
        menu.cancelTrackingWithoutAnimation()
        menu.removeAllItems()
    }

    func menuNeedsUpdate(_ menu: NSMenu) {
        menu.removeAllItems()
        guard window != nil else { return }
        let row: Int = if let menuCell {
            table.row(for: menuCell)
        } else {
            switch NSApp.currentEvent?.type {
            case .leftMouseDown, .rightMouseDown: table.clickedRow
            default: table.selectedRow
            }
        }
        guard rows.indices.contains(row), let profile = rows[row].profile else { return }
        for action in [ProfileEdit.rename(profile), .instructions(profile)] {
            let item = menu.addItem(withTitle: action.title + "…", action: #selector(edit), keyEquivalent: "")
            item.target = self
            item.representedObject = action
        }
    }

    @objc private func edit(_ sender: NSMenuItem) {
        guard window != nil, sender.menu === table.menu, let action = sender.representedObject as? ProfileEdit,
              let profile = action.profile, rows.contains(where: { $0.profile == profile }) else { return }
        source?.edit(action)
    }
}

private final class AssistantCell: NSTableCellView {
    private let symbol = NSImageView()
    private let name = NSTextField(labelWithString: "")
    private let badge = NSTextField(labelWithString: "")
    private var canEdit = false
    private static let idle = NSImage(systemSymbolName: "bubble.left", accessibilityDescription: nil)
    private static let busy = NSImage(systemSymbolName: "ellipsis.bubble.fill", accessibilityDescription: nil)

    override init(frame: NSRect) {
        super.init(frame: frame)
        for view in [symbol, name, badge] {
            addSubview(view)
        }
        imageView = symbol
        textField = name
        name.lineBreakMode = .byTruncatingTail
        badge.lineBreakMode = .byTruncatingTail
        badge.font = .monospacedSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        badge.textColor = .secondaryLabelColor
        // Expose one name, badge and running state per row.
        setAccessibilityElement(true)
        setAccessibilityRole(.staticText)
        setAccessibilityChildren([])
    }

    @available(*, unavailable)
    required init?(coder _: NSCoder) {
        fatalError()
    }

    override var backgroundStyle: NSView.BackgroundStyle {
        didSet {
            badge.textColor = backgroundStyle == .emphasized ? .alternateSelectedControlTextColor : .secondaryLabelColor
        }
    }

    /// Hit testing must find the accessible row, including over its
    /// icon and labels. The individual subviews have no AX children.
    override func hitTest(_ point: NSPoint) -> NSView? {
        super.hitTest(point) == nil ? nil : self
    }

    override func isAccessibilitySelectorAllowed(_ selector: Selector) -> Bool {
        if selector == #selector(accessibilityPerformShowMenu) {
            return canEdit
        }
        return super.isAccessibilitySelectorAllowed(selector)
    }

    override func accessibilityPerformShowMenu() -> Bool {
        guard canEdit, let sidebar = enclosingScrollView as? AssistantScroll else { return false }
        return sidebar.showMenu(for: self)
    }

    func show(_ row: AssistantItem) {
        symbol.image = row.running ? Self.busy : Self.idle
        name.stringValue = row.name
        badge.stringValue = row.badge ?? ""
        badge.isHidden = row.badge == nil
        canEdit = row.profile != nil
        toolTip = row.profile?.id
        setAccessibilityValue([row.name, row.badge, row.running ? "Running" : nil].compactMap(\.self)
            .joined(separator: ", "))
        needsLayout = true
    }

    /// These rows have fixed heights. No text measurement or per-row
    /// constraint graph is needed while scrolling or opening the sidebar.
    override func layout() {
        super.layout()
        symbol.frame = NSRect(x: 4, y: bounds.midY - 8, width: 18, height: 16)
        let bottom = bounds.midY.rounded() - (badge.isHidden ? 8 : 1)
        let width = max(0, bounds.width - 28)
        name.frame = NSRect(x: 27, y: bottom, width: width, height: 17)
        badge.frame = NSRect(x: 27, y: bottom - 15, width: width, height: 14)
    }
}
