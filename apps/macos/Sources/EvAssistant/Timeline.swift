import AppKit
import AssistantKit
import EvKit
import SwiftUI

struct Timeline: NSViewRepresentable {
    let view: Conversation
    let book: Notebook
    let page: Page
    @Binding var selection: CardSheet.Selection?
    @Binding var following: Bool

    private var start: Int {
        page.chapter.previous == nil ? 0 : 1
    }

    private var work: Bool {
        view.turn != nil && view.question == nil
    }

    private var extra: Bool {
        view.parts == 0 && view.turn == nil || work
    }

    fileprivate var count: Int {
        start + view.parts + (extra ? 1 : 0)
    }

    fileprivate func edits(from old: Timeline) -> (removed: Range<Int>, added: Range<Int>) {
        let first = start + view.unchangedRows(from: old.view)
        // Leave a running progress indicator in place as the answer grows.
        let footer = extra && old.extra && work == old.work && view.activity == old.view.activity ? 1 : 0
        return (first ..< old.count - footer, first ..< count - footer)
    }

    func makeNSView(context _: Context) -> MessageScroll {
        let scroll = MessageScroll()
        scroll.configure()
        return scroll
    }

    func updateNSView(_ scroll: MessageScroll, context _: Context) {
        scroll.apply(self)
    }

    fileprivate func row(_ number: Int, width: CGFloat) -> some View {
        VStack(spacing: 10) {
            content(number)
        }
        .frame(maxWidth: 740)
        .padding(.horizontal, 26)
        .padding(.vertical, 5)
        .frame(width: width)
    }

    @ViewBuilder private func content(_ number: Int) -> some View {
        let index = number - start
        if index < 0 {
            Earlier(book: book)
        } else if index < view.rows.count {
            let row = view.rows[index]
            if row.first, let date = row.date, showDate(date, at: index) {
                Stamp(date: date)
            }
            Bubble(row: row, daemon: book.daemon, target: view.target) { [selection = $selection] card in
                selection.wrappedValue = CardSheet.Selection(card: card)
            }
        } else if let reply = view.reply, index < view.parts {
            let part = index - view.rows.count
            Prose(block: reply.blocks[part], streaming: true)
                .reply(first: part == 0, last: part == reply.blocks.count - 1)
        } else if work {
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text(view.activity.isEmpty ? "Working…" : view.activity)
                    .foregroundStyle(.secondary).lineLimit(2)
                Spacer()
            }.font(.callout).padding(.horizontal, 10)
        } else {
            Greeting(book: book, draft: page.draft)
        }
    }

    private func showDate(_ date: Date, at index: Int) -> Bool {
        guard index > 0, let last = view.rows[index - 1].date else { return true }
        return date.timeIntervalSince(last) >= 600 || !Calendar.current.isDate(date, inSameDayAs: last)
    }
}

private struct Earlier: View {
    let book: Notebook

    var body: some View {
        Button("Show Earlier Messages") { Task { await book.previous() } }
            .buttonStyle(.link)
            .disabled(book.opening).padding(.vertical, 6)
    }
}

final class MessageScroll: NSScrollView, NSTableViewDataSource, NSTableViewDelegate {
    private let table = NSTableView()
    private let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("message"))
    private var source: Timeline?
    private var pinned = true
    private var resizing: [Int: NSView] = [:]
    private var width: CGFloat = 0
    private var pendingLayout = false

    /// Code and tables pan sideways. Let the conversation handle the
    /// vertical part of a gesture that starts over either one.
    override func wantsForwardedScrollEvents(for axis: NSEvent.GestureAxis) -> Bool {
        axis == .vertical
    }

    func configure() {
        drawsBackground = false
        hasVerticalScroller = true
        autohidesScrollers = true
        borderType = .noBorder
        table.headerView = nil
        table.backgroundColor = .clear
        table.style = .plain
        table.intercellSpacing = .zero
        table.allowsEmptySelection = true
        table.selectionHighlightStyle = .none
        table.allowsTypeSelect = false
        table.refusesFirstResponder = true
        table.setAccessibilityLabel("Conversation")
        table.usesAutomaticRowHeights = true
        table.rowHeight = 56
        table.columnAutoresizingStyle = .lastColumnOnlyAutoresizingStyle
        column.resizingMask = .autoresizingMask
        table.addTableColumn(column)
        table.delegate = self
        table.dataSource = self
        documentView = table
        NotificationCenter.default.addObserver(
            self,
            selector: #selector(scrolled),
            name: NSScrollView.didLiveScrollNotification,
            object: self,
        )
        table.postsFrameChangedNotifications = true
        NotificationCenter.default.addObserver(
            self,
            selector: #selector(resized),
            name: NSView.frameDidChangeNotification,
            object: table,
        )
    }

    func apply(_ next: Timeline) {
        let old = source
        source = next
        pinned = next.following
        let anchor = anchor()
        if let old {
            let (removed, added) = next.edits(from: old)
            if !removed.isEmpty || !added.isEmpty {
                // Swapping the live row invalidates its measured height.
                // A cell reload clips the text to the previous height.
                NSAnimationContext.runAnimationGroup { context in
                    context.duration = 0
                    table.beginUpdates()
                    table.removeRows(at: IndexSet(integersIn: removed))
                    table.insertRows(at: IndexSet(integersIn: added))
                    table.endUpdates()
                }
                if let anchor {
                    restore(anchor)
                }
            }
        } else {
            table.reloadData()
        }
        if pinned {
            pin()
        }
    }

    override func layout() {
        let anchor = anchor()
        super.layout()
        if contentSize.width > 0, width != contentSize.width {
            width = contentSize.width
            column.width = width
            // Invalidate the old heights without rebuilding the visible
            // SwiftUI trees. Only a width change keeps row indexes stable.
            table.enumerateAvailableRowViews { row, index in
                self.resizing[index] = row.view(atColumn: 0) as? NSView
            }
            table.reloadData()
            table.layoutSubtreeIfNeeded()
            resizing.removeAll(keepingCapacity: true)
            if let anchor {
                restore(anchor)
            }
        }
        if pinned {
            pin()
        }
    }

    private func anchor() -> (row: Int, offset: CGFloat)? {
        guard !pinned else { return nil }
        let row = table.rows(in: contentView.bounds).location
        guard row != NSNotFound, row < table.numberOfRows else { return nil }
        return (row, contentView.bounds.minY - table.rect(ofRow: row).minY)
    }

    private func restore(_ anchor: (row: Int, offset: CGFloat)) {
        guard !pinned, anchor.row < table.numberOfRows else { return }
        table.layoutSubtreeIfNeeded()
        let rect = table.rect(ofRow: anchor.row)
        let y = rect.minY + min(anchor.offset, max(0, rect.height - 1))
        scroll(to: y)
    }

    private func pin() {
        guard table.numberOfRows > 0 else { return }
        table.layoutSubtreeIfNeeded()
        let bottom = max(0, table.rect(ofRow: table.numberOfRows - 1).maxY - contentView.bounds.height)
        if abs(bottom - contentView.bounds.minY) > 0.5 {
            scroll(to: bottom)
        }
    }

    private func scroll(to y: CGFloat) {
        contentView.scroll(to: CGPoint(x: 0, y: y))
        reflectScrolledClipView(contentView)
    }

    /// Measuring a row also moves the clip view. Only a user scroll
    /// should stop a reader from following the next reply.
    @objc private func scrolled(_: Notification) {
        pinned = table.frame.height - contentView.bounds.maxY <= 0.5
        source?.following = pinned
    }

    @objc private func resized(_: Notification) {
        // AppKit can replace estimated heights during layout. Recheck
        // the bottom once it has applied the new measurements.
        guard pinned, !pendingLayout else { return }
        pendingLayout = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            pendingLayout = false
            if pinned {
                needsLayout = true
            }
        }
    }

    func numberOfRows(in _: NSTableView) -> Int {
        source?.count ?? 0
    }

    func tableView(_: NSTableView, shouldSelectRow _: Int) -> Bool {
        false
    }

    func tableView(_: NSTableView, viewFor _: NSTableColumn?, row: Int) -> NSView? {
        guard let source, row < source.count else { return nil }
        return host(content: source.row(row, width: contentSize.width), row: row)
    }

    private func host<Content: View>(content: Content, row: Int) -> NSView {
        if let reused = resizing.removeValue(forKey: row) as? NSHostingView<Content> {
            reused.rootView = content
            return reused
        }
        let view = NSHostingView(rootView: content)
        view.sizingOptions = [.intrinsicContentSize]
        return view
    }
}
