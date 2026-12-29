import AppKit
import AssistantKit
import SwiftUI

/// Expanded folders load independently of which rows AppKit has on screen.
/// A jump to a citation can therefore reach a previously collapsed subtree.
struct FileOutline: NSViewRepresentable {
    let browser: WorkspaceBrowser
    let revision: Int
    let reveal: Int
    let selected: String?

    func makeNSView(context _: Context) -> FileTree {
        FileTree(frame: .zero)
    }

    func updateNSView(_ tree: FileTree, context _: Context) {
        tree.update(self)
    }

    static func dismantleNSView(_ tree: FileTree, coordinator _: ()) {
        tree.disconnect()
    }
}

@MainActor
private final class FileNode: NSObject {
    enum Kind { case file, folder, info, retry }

    let path: String
    let name: String
    let kind: Kind
    var status = ""
    var children = [FileNode]()
    var revision: Int?
    var request: Task<Void, Never>?

    init(_ path: String, _ name: String, _ kind: Kind) {
        self.path = path
        self.name = name
        self.kind = kind
        if kind == .folder {
            children = [FileNode(path, "Loading…", .info)]
        }
    }

    func replace(_ folder: FolderContents) -> Bool {
        var items = [FileNode]()
        var previous = [String: FileNode]()
        for node in children where node.kind == .folder || node.kind == .file {
            previous[node.name] = node
        }
        for entry in folder.entries {
            let child = path.isEmpty ? entry.name : path + "/" + entry.name
            let kind: Kind = entry.directory ? .folder : .file
            if let node = previous[entry.name], node.kind == kind, node.path.utf8.elementsEqual(child.utf8) {
                items.append(node)
            } else {
                items.append(FileNode(child, entry.name, kind))
            }
            if folder.gitDeferred != true {
                items.last?.status = entry.gitStatus ?? ""
            }
        }
        if items.isEmpty {
            items.append(FileNode(path, "Empty folder", .info))
        }
        if folder.truncated {
            items.append(FileNode(path, "First \(items.count) items only. Try ⌘P.", .info))
        }
        guard items != children else { return false }
        let kept = Set(items)
        for node in children where !kept.contains(node) {
            node.cancel()
        }
        children = items
        return true
    }

    func cancel() {
        request?.cancel()
        request = nil
        revision = nil
        for child in children where child.kind == .folder {
            child.cancel()
        }
    }
}

final class FileTree: NSScrollView, NSOutlineViewDataSource, NSOutlineViewDelegate {
    private let tree = NSOutlineView()
    private var source: FileOutline?
    private var root: FileNode?
    private var reveal = false
    private var updating = false

    override init(frame: NSRect) {
        super.init(frame: frame)
        drawsBackground = false
        hasVerticalScroller = true
        autohidesScrollers = true
        tree.style = .sourceList
        tree.headerView = nil
        tree.backgroundColor = .clear
        tree.columnAutoresizingStyle = .lastColumnOnlyAutoresizingStyle
        tree.usesAutomaticRowHeights = false
        tree.rowSizeStyle = .custom
        tree.rowHeight = 22
        tree.intercellSpacing = NSSize(width: 0, height: 2)
        tree.indentationPerLevel = 11
        tree.indentationMarkerFollowsCell = true
        tree.setAccessibilityLabel("Workspace Files")
        let column = NSTableColumn(identifier: .init("File"))
        column.resizingMask = .autoresizingMask
        tree.addTableColumn(column)
        tree.outlineTableColumn = column
        tree.dataSource = self
        tree.delegate = self
        tree.target = self
        tree.action = #selector(clicked)
        documentView = tree
    }

    @available(*, unavailable)
    required init?(coder _: NSCoder) {
        fatalError()
    }

    func disconnect() {
        root?.cancel()
        root = nil
        source = nil
    }

    func update(_ next: FileOutline) {
        let old = source
        let replaced = old?.browser !== next.browser
        guard replaced || old?.revision != next.revision || old?.reveal != next.reveal ||
            old?.selected != next.selected else { return }
        updating = true
        defer { updating = false }
        if replaced {
            disconnect()
            let name = (next.browser.files.key.root as NSString).lastPathComponent
            root = FileNode("", name, .folder)
        }
        source = next
        if replaced {
            tree.reloadData()
        }
        if replaced || old?.reveal != next.reveal {
            reveal = next.selected != nil
        }
        guard let root else { return }
        if replaced || old?.revision != next.revision {
            expand(root)
        } else if let path = next.selected {
            // An ordinary click already has the correct row. A citation
            // only needs its ancestors, even in a large expanded tree.
            if let item = tree.item(atRow: tree.selectedRow) as? FileNode,
               item.kind == .file, item.path == path
            {
                reveal = false
                return
            }
            var node = root
            for part in path.split(separator: "/").dropLast() {
                expandFolder(node)
                guard let child = node.children.first(where: { $0.kind == .folder && $0.name == part })
                else { break }
                node = child
            }
            expandFolder(node)
        }
        syncSelection()
    }

    private func expandFolder(_ node: FileNode) {
        if !tree.isItemExpanded(node) {
            tree.expandItem(node)
        }
        load(node)
    }

    private func expand(_ node: FileNode) {
        guard let source, source.browser.expanded.contains(node.path) else { return }
        expandFolder(node)
        for child in node.children where child.kind == .folder {
            expand(child)
        }
    }

    private func load(_ node: FileNode) {
        guard let source, node.revision != source.revision else { return }
        node.request?.cancel()
        node.revision = source.revision
        let files = source.browser.files
        let path = node.path
        node.request = Task { [weak self, weak node] in
            do {
                let listing = try await files.directory(path)
                guard !Task.isCancelled, let node else { return }
                self?.show(listing, in: node)
                if listing.gitDeferred == true {
                    let badges = await (try? files.status(path)) ?? [:]
                    if !Task.isCancelled {
                        self?.updateStatus(badges, in: node)
                    }
                }
            } catch {
                guard !Task.isCancelled, let node else { return }
                node.cancel()
                node.children = [FileNode(path, "Retry · " + error.localizedDescription, .retry)]
                self?.reload(node)
            }
        }
    }

    private func show(_ listing: FolderContents, in node: FileNode) {
        if node.replace(listing) {
            reload(node)
        }
    }

    private func reload(_ node: FileNode) {
        updating = true
        defer { updating = false }
        tree.reloadItem(node, reloadChildren: true)
        for child in node.children where child.kind == .folder {
            expand(child)
        }
        syncSelection()
    }

    private func updateStatus(_ badges: [String: String], in node: FileNode) {
        for child in node.children {
            let status = badges[child.name] ?? ""
            guard child.status != status else { continue }
            child.status = status
            let row = tree.row(forItem: child)
            if row >= 0, let cell = tree.view(atColumn: 0, row: row, makeIfNecessary: false) as? FileCell {
                cell.set(child)
            }
        }
    }

    private var selectedFile: FileNode? {
        guard let path = source?.selected, var node = root else { return nil }
        for part in path.split(separator: "/") {
            guard let child = node.children.first(where: { $0.name == part }) else { return nil }
            node = child
        }
        return node.kind == .file ? node : nil
    }

    private func syncSelection() {
        if !reveal, let item = tree.item(atRow: tree.selectedRow) as? FileNode, item.kind == .folder {
            return
        }
        guard let node = selectedFile, case let row = tree.row(forItem: node), row >= 0 else {
            tree.deselectAll(nil)
            return
        }
        if row != tree.selectedRow {
            tree.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
        }
        if reveal {
            tree.scrollRowToVisible(row)
            reveal = false
        }
    }

    func outlineView(_: NSOutlineView, numberOfChildrenOfItem item: Any?) -> Int {
        (item as? FileNode)?.children.count ?? (root == nil ? 0 : 1)
    }

    func outlineView(_: NSOutlineView, child index: Int, ofItem item: Any?) -> Any {
        if let node = item as? FileNode {
            return node.children[index]
        }
        return root as Any
    }

    func outlineView(_: NSOutlineView, isItemExpandable item: Any) -> Bool {
        (item as? FileNode)?.kind == .folder
    }

    func outlineView(_: NSOutlineView, shouldSelectItem item: Any) -> Bool {
        (item as? FileNode)?.kind != .info
    }

    func outlineViewItemDidExpand(_ notification: Notification) {
        guard !updating, let node = notification.userInfo?["NSObject"] as? FileNode else { return }
        source?.browser.expanded.insert(node.path)
        expand(node)
    }

    func outlineViewItemDidCollapse(_ notification: Notification) {
        guard !updating, let node = notification.userInfo?["NSObject"] as? FileNode else { return }
        source?.browser.expanded.remove(node.path)
        node.cancel()
    }

    func outlineViewSelectionDidChange(_: Notification) {
        guard !updating, let node = tree.item(atRow: tree.selectedRow) as? FileNode, node.kind == .file else { return }
        source?.browser.choose(FileReference(node.path), in: .files)
    }

    @objc private func clicked() {
        guard let node = tree.item(atRow: tree.clickedRow) as? FileNode else { return }
        switch node.kind {
        case .folder:
            if tree.isItemExpanded(node) {
                tree.collapseItem(node)
            } else {
                tree.expandItem(node)
            }
        case .retry:
            if let folder = tree.parent(forItem: node) as? FileNode {
                load(folder)
            }
        case .file, .info: break
        }
    }

    func outlineView(_: NSOutlineView, viewFor _: NSTableColumn?, item: Any) -> NSView? {
        guard let node = item as? FileNode else { return nil }
        let id = NSUserInterfaceItemIdentifier("Entry")
        let cell = tree.makeView(withIdentifier: id, owner: self) as? FileCell ?? FileCell(frame: .zero)
        cell.identifier = id
        cell.set(node)
        return cell
    }
}

private final class FileCell: NSTableCellView {
    private let icon = NSImageView()
    private let name = NSTextField(labelWithString: "")
    private let status = NSTextField(labelWithString: "")
    private var tone = NSColor.labelColor

    override init(frame: NSRect) {
        super.init(frame: frame)
        name.lineBreakMode = .byTruncatingMiddle
        status.font = .monospacedSystemFont(ofSize: 10, weight: .semibold)
        status.alignment = .right
        for view in [icon, name, status] {
            addSubview(view)
        }
        imageView = icon
        textField = name
    }

    @available(*, unavailable)
    required init?(coder _: NSCoder) {
        fatalError()
    }

    func set(_ node: FileNode) {
        let (symbol, tint) = FileLabel.symbol(node.name, directory: node.kind == .folder)
        let info = node.kind == .info || node.kind == .retry
        icon.image = info ? nil : NSImage(systemSymbolName: symbol, accessibilityDescription: nil)
        tone = tint
        name.stringValue = node.name
        name.font = .systemFont(ofSize: info ? 11 : 13, weight: node.path.isEmpty ? .semibold : .regular)
        status.stringValue = node.status == "??" ? "U" : node.status
        toolTip = info ? node.name : node.path
        updateColors()
        needsLayout = true
    }

    override var backgroundStyle: NSView.BackgroundStyle {
        didSet { updateColors() }
    }

    private func updateColors() {
        let selected = backgroundStyle == .emphasized
        icon.contentTintColor = selected ? .white : tone
        name.textColor = selected ? .white : (icon.image == nil ? .secondaryLabelColor : .labelColor)
        let added = ["A", "U"].contains(status.stringValue)
        status.textColor = selected ? .white : (added ? .systemGreen : .systemBlue)
    }

    override func layout() {
        super.layout()
        let mid = bounds.midY
        let left: CGFloat = icon.image == nil ? 0 : 19
        let right: CGFloat = status.stringValue.isEmpty ? 0 : 17
        icon.frame = NSRect(x: 0, y: floor(mid - 8), width: 16, height: 16)
        name.frame = NSRect(x: left, y: floor(mid - 8), width: max(0, bounds.width - left - right), height: 17)
        status.frame = NSRect(x: bounds.width - right, y: floor(mid - 6), width: right, height: 13)
    }
}
