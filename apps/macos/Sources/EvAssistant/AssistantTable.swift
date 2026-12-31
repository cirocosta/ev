import AppKit
import AssistantKit
import SwiftUI

struct AssistantTable: NSViewRepresentable {
    let catalog: Catalog?
    let selected: ConversationID
    let filter: SidebarFilter
    var drafts: Set<ConversationID> = []
    var revealRequest = 0
    let select: (ConversationID) -> Void
    let action: (SidebarAction) -> Void

    func makeNSView(context _: Context) -> AssistantScroll {
        AssistantScroll(frame: .zero)
    }

    func updateNSView(_ scroll: AssistantScroll, context _: Context) {
        scroll.update(self)
    }
}

final class AssistantScroll: NSScrollView {
    let table = ConversationTable()
    private(set) var list = ConversationList()
    private(set) var source: AssistantTable?
    private(set) var preparing: Task<Void, Never>?
    private var lastReveal = 0
    private var updating = false
    private weak var menuCell: SidebarCell?
    var dragging: ConversationItem? {
        didSet { refreshVisible() }
    }

    var destination: ConversationGroup? {
        didSet {
            if oldValue != destination {
                table.needsDisplay = true
            }
        }
    }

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
        table.intercellSpacing = NSSize(width: 0, height: 0)
        table.setAccessibilityLabel("Sidebar")
        table.columnAutoresizingStyle = .lastColumnOnlyAutoresizingStyle
        let column = NSTableColumn(identifier: .init("conversation"))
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
            table.cancelTracking()
        }
        super.viewWillMove(toWindow: newWindow)
    }

    func update(_ next: AssistantTable) {
        let old = source
        source = next
        guard old?.catalog !== next.catalog || old?.filter != next.filter else {
            if old?.selected != next.selected || (preparing == nil && lastReveal != next.revealRequest) {
                select(next.selected, reveal: true)
                if preparing == nil {
                    lastReveal = next.revealRequest
                }
            }
            if old?.drafts != next.drafts {
                refreshVisible()
            }
            return
        }
        let filtering = old?.catalog === next.catalog && old?.filter.key == next.filter.key
        preparing?.cancel()
        preparing = nil
        invalidateMenu()
        if dragging != nil || old?.filter != next.filter || old?.catalog?.host.owner != next.catalog?.host.owner {
            table.cancelTracking()
        }
        guard let catalog = next.catalog else {
            replace(with: ConversationList(), filtering: false)
            return
        }
        if catalog.items.count < 256 {
            replace(with: ConversationList(catalog, filter: next.filter), filtering: filtering)
        } else {
            let filter = next.filter
            preparing = Task { [weak self] in
                let items = await ConversationList.prepare(catalog, filter: filter)
                guard !Task.isCancelled, let self else { return }
                preparing = nil
                replace(with: items, filtering: filtering)
            }
        }
    }

    private func select(_ id: ConversationID, reveal: Bool) {
        updating = true
        defer { updating = false }
        if let target = list.positions[id] {
            if table.selectedRow != target {
                table.selectRowIndexes(IndexSet(integer: target), byExtendingSelection: false)
            }
            if reveal {
                table.scrollRowToVisible(target)
            }
        } else {
            table.deselectAll(nil)
        }
    }

    private func replace(with next: ConversationList, filtering: Bool) {
        guard let source else { return }
        table.willReplaceRows(with: next)
        invalidateMenu()
        updating = true
        let anchor = anchor(in: next)
        // Only rebuild visible cells. A single keystroke can otherwise
        // ask AppKit to remove hundreds of offscreen rows in one batch.
        list = next
        table.reloadData()
        let target = anchor.map { table.rect(ofRow: $0.row).minY + $0.offset } ?? 0
        let end = table.frame.height - contentView.bounds.height
        let point = NSPoint(x: 0, y: max(0, min(target, end)))
        if point != contentView.bounds.origin {
            contentView.scroll(to: point)
            reflectScrolledClipView(contentView)
        }
        updating = false
        // Consume the request only after installing the final rows. Another
        // catalog refresh may have superseded a background filter operation.
        let reveal = lastReveal != source.revealRequest || (!filtering && anchor == nil && source.filter.text.isEmpty)
        lastReveal = source.revealRequest
        select(source.selected, reveal: reveal)
        let empty = source.filter.archived ? "No archived sessions" : "No matches"
        table.emptyMessage = next.rows.isEmpty && source.catalog != nil ? empty : nil
    }

    /// Keep the first surviving conversation at exactly the same offset.
    private func anchor(in next: ConversationList) -> (row: Int, offset: CGFloat)? {
        let visible = contentView.bounds
        let range = table.rows(in: visible)
        guard list.rows.indices.contains(range.location) else { return nil }
        for row in range.location ..< min(list.rows.count, NSMaxRange(range)) {
            guard let id = list.rows[row].id, let index = next.positions[id] else { continue }
            return (index, visible.minY - table.rect(ofRow: row).minY)
        }
        return nil
    }

    private func refreshVisible() {
        let range = table.rows(in: contentView.bounds)
        guard list.rows.indices.contains(range.location) else { return }
        for index in range.location ..< min(list.rows.count, NSMaxRange(range)) {
            if let cell = table.view(atColumn: 0, row: index, makeIfNecessary: false) as? SidebarCell {
                configure(cell, at: index)
            }
        }
    }

    private func configure(_ cell: SidebarCell, at index: Int) {
        let row = list.rows[index]
        cell.alphaValue = dragging != nil && dragging?.id == row.id ? 0.5 : 1
        cell.show(
            row,
            draft: row.id.map { source?.drafts.contains($0) == true } ?? false,
            archived: source?.filter.archived == true,
            searching: source?.filter.text.isEmpty == false,
        )
    }
}

extension AssistantScroll: NSTableViewDataSource, NSTableViewDelegate {
    func numberOfRows(in _: NSTableView) -> Int {
        list.rows.count
    }

    func tableView(_ table: NSTableView, selectionIndexesForProposedSelection proposed: IndexSet) -> IndexSet {
        guard let row = proposed.first, list.rows.indices.contains(row), list.rows[row].id != nil else {
            return table.selectedRowIndexes
        }
        return proposed
    }

    func tableView(_: NSTableView, isGroupRow row: Int) -> Bool {
        list.rows[row].id == nil
    }

    func tableView(_: NSTableView, typeSelectStringFor _: NSTableColumn?, row: Int) -> String? {
        list.rows[row].item?.name
    }

    func tableViewSelectionDidChange(_: Notification) {
        guard !updating, let source else { return }
        guard window != nil, list.rows.indices.contains(table.selectedRow),
              let id = list.rows[table.selectedRow].id, source.catalog?[id] != nil
        else {
            select(source.selected, reveal: false)
            return
        }
        source.select(id)
    }

    func tableView(_: NSTableView, heightOfRow row: Int) -> CGFloat {
        list.rows[row].height
    }

    func tableView(_ table: NSTableView, viewFor _: NSTableColumn?, row: Int) -> NSView? {
        let key = NSUserInterfaceItemIdentifier(list.rows[row].id == nil ? "group" : "conversation")
        let cell = table.makeView(withIdentifier: key, owner: self) as? SidebarCell ?? SidebarCell()
        cell.identifier = key
        configure(cell, at: row)
        return cell
    }
}

extension AssistantScroll: NSMenuDelegate {
    func showMenu(for cell: SidebarCell) -> Bool {
        let row = table.row(for: cell)
        guard window != nil, list.rows.indices.contains(row), source?.filter.archived == false else { return false }
        menuCell = cell
        // Return the accessibility reply before entering menu tracking.
        DispatchQueue.main.async { [weak self, weak cell] in
            guard let self, let cell, menuCell === cell else { return }
            defer { menuCell = nil }
            guard window != nil, table.row(for: cell) == row else { return }
            table.menu?.popUp(positioning: nil, at: NSPoint(x: cell.bounds.maxX - 25, y: cell.bounds.midY), in: cell)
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
        guard let source, let catalog = source.catalog, window != nil, !source.filter.archived else { return }
        let index: Int = if let menuCell {
            table.row(for: menuCell)
        } else {
            switch NSApp.currentEvent?.type {
            case .leftMouseDown, .rightMouseDown: table.clickedRow
            default: table.selectedRow
            }
        }
        guard list.rows.indices.contains(index) else { return }
        let row = list.rows[index]
        guard let item = row.item else {
            add(menu, "New Session…", .organize(.session(row.group.label)), symbol: "apple.terminal")
            add(menu, "New Assistant…", .edit(.create(row.group.label)), symbol: "bubble.left")
            return
        }
        guard catalog[item.id]?.target == item.target else { return }
        guard item.canEditLabels else {
            menu.addItem(withTitle: "Labels unavailable", action: nil, keyEquivalent: "").isEnabled = false
            return
        }
        if let profile = catalog.profile(for: item.id) {
            for edit in [ProfileEdit.rename(profile), .instructions(profile)] {
                add(menu, edit.title + "…", .edit(edit), symbol: edit == .rename(profile) ? "pencil" : "doc.text")
            }
            menu.addItem(.separator())
        }
        let key = source.filter.key
        let parent = menu.addItem(withTitle: "Move to \(key)", action: nil, keyEquivalent: "")
        parent.image = NSImage(systemSymbolName: "tag", accessibilityDescription: nil)
        let moves = NSMenu()
        moves.autoenablesItems = false
        parent.submenu = moves
        for group in source.filter.groups(in: catalog) {
            let option = add(
                moves,
                group.name,
                .move(item, group),
                symbol: group.label == nil ? "circle.dashed" : "tag",
            )
            if group.contains(item) {
                option.state = .on
            }
            option.isEnabled = group.replacement(for: item) != nil
        }
        moves.addItem(.separator())
        add(moves, "New \(key)…", .organize(.value(key, moving: item)), symbol: "plus")
        add(menu, "Edit Labels…", .organize(.labels(item)), symbol: "tag.square")
    }

    @discardableResult private func add(
        _ menu: NSMenu, _ title: String, _ action: SidebarAction, symbol: String,
    ) -> NSMenuItem {
        let item = menu.addItem(withTitle: title, action: #selector(performAction), keyEquivalent: "")
        item.target = self
        item.representedObject = action
        item.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)
        return item
    }

    @objc private func performAction(_ sender: NSMenuItem) {
        guard window != nil, let menu = sender.menu, menu === table.menu || menu.supermenu === table.menu,
              let action = sender.representedObject as? SidebarAction else { return }
        source?.action(action)
    }
}
