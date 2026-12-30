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
    var captions: [VoiceCaption] = []
    var workspace: Workspace?
    var outline = ActivityOutline()
    var disclose: (ChatRow.Key, String?) -> Void = { _, _ in }

    func sizeThatFits(_ proposal: ProposedViewSize, nsView _: MessageScroll, context _: Context) -> CGSize? {
        guard let width = proposal.width, let height = proposal.height,
              width.isFinite, height.isFinite else { return nil }
        return CGSize(width: width, height: height)
    }

    func makeNSView(context _: Context) -> MessageScroll {
        let scroll = MessageScroll()
        scroll.configure()
        return scroll
    }

    func updateNSView(_ scroll: MessageScroll, context _: Context) {
        scroll.apply(self)
    }

    private static let maximumContentWidth: CGFloat = 740
    private static let horizontalPadding: CGFloat = 26

    /// Beyond this width the row moves, but its content does not rewrap.
    fileprivate static func measurementWidth(_ width: CGFloat) -> CGFloat {
        min(width, maximumContentWidth + 2 * horizontalPadding)
    }

    fileprivate func row(_ number: Int, width: CGFloat) -> some View {
        VStack(spacing: 10) {
            content(number)
        }
        .frame(maxWidth: Self.maximumContentWidth)
        .padding(.horizontal, Self.horizontalPadding)
        .padding(.vertical, 5)
        .frame(width: Self.measurementWidth(width))
    }

    @ViewBuilder private func content(_ number: Int) -> some View {
        let location = outline.locate(number - start)
        let index = location.index
        if index < 0 {
            Earlier(book: book)
        } else if index < view.rows.count {
            let row = view.rows[index]
            if location.line == nil, let date = stamp(at: index) {
                Stamp(date: date)
            }
            if let run = row.run {
                let id = row.id
                ActivityRow(
                    title: run.title, failures: run.failures,
                    line: location.line, expanded: location.expanded, preview: preview(location.line),
                ) { [disclose] section in
                    disclose(id, section)
                }
            } else {
                Bubble(
                    row: row, daemon: book.daemon, key: WorkspaceKey(view), workspace: workspace,
                ) { [selection = $selection] card in
                    selection.wrappedValue = CardSheet.Selection(card: card)
                }
            }
        } else if let reply = view.reply, index < view.parts {
            let part = index - view.rows.count
            Prose(block: reply.blocks[part], streaming: true)
                .reply(
                    first: part == 0,
                    last: part == reply.blocks.count - 1,
                    workspace: workspace,
                    key: WorkspaceKey(view),
                )
        } else if let caption = caption(at: number) {
            SpokenBubble(text: caption.text, mine: caption.mine)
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

    private func preview(_ line: ActivityRun.Line?) -> (() -> Void)? {
        guard let file = line?.file, let workspace,
              let path = FileReference.relative(file, root: view.cwd) else { return nil }
        let key = WorkspaceKey(view)
        return { workspace.preview(FileReference(path), for: key) }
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

final class MessageScroll: NSScrollView {
    /// An estimated row above the viewport can change height mid-gesture.
    /// Keep the new height and the matching scroll offset in one frame.
    override static var isCompatibleWithResponsiveScrolling: Bool {
        false
    }

    private let table = NSTableView()
    private let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("message"))
    private var source: Timeline?
    private var pinned = true
    private var measuredBounds = NSRect.zero
    private var measuredGap: CGFloat = 0
    private typealias Anchor = ResizeAnchor.Position
    private var resizeAnchor: ResizeAnchor?
    private var width: CGFloat = 0
    private var updating = false
    private var attachedPending = false
    private struct Measurement: Equatable {
        let width: CGFloat
        let scale: CGFloat
        let appearance: NSAppearance.Name
    }

    /// A stale height remains useful as an estimate until the row
    /// comes into view. Clear just the key when its text changes.
    private struct RowHeight {
        var key: Measurement?
        let height: CGFloat
        let attached: Bool
    }

    private var measurement: Measurement?
    private var heights: [Int: RowHeight] = [:]
    private var prepared: [Int: NSView] = [:]
    private var recent = RecentRows()

    override func viewWillMove(toWindow newWindow: NSWindow?) {
        recent = RecentRows()
        super.viewWillMove(toWindow: newWindow)
    }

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
        table.usesAutomaticRowHeights = false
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
        contentView.postsBoundsChangedNotifications = true
        NotificationCenter.default.addObserver(
            self,
            selector: #selector(moved),
            name: NSView.boundsDidChangeNotification,
            object: contentView,
        )
    }

    func apply(_ input: Timeline) {
        var next = input
        next.disclose = { [weak self] id, section in self?.toggle(id, section: section) }
        let old = source
        let stable = old.map { next.view.unchangedRows(from: $0.view) } ?? 0
        if let old, next.view.target == old.view.target, next.view.lineage == old.view.lineage {
            next.outline = old.outline
            next.outline.update(next.view.rows, from: stable)
        } else {
            resizeAnchor = nil
        }
        let jump = next.following && !pinned
        pinned = next.following
        if pinned {
            resizeAnchor = nil
        }
        source = next
        updating = true
        defer { updating = false }
        if let old {
            let edits = next.edits(from: old, stable: stable)
            let (removed, added) = (edits.removed, edits.added)
            if removed.isEmpty, added.isEmpty, edits.revised.isEmpty, !jump {
                return
            }
            var anchor = pinned ? nil : top()
            let bounce = jump ? 0 : stretch
            if added.count == 1, added == removed,
               let caption = next.caption(at: added.lowerBound),
               old.caption(at: added.lowerBound)?.key == caption.key
            {
                revise(added.lowerBound, next)
            } else if !removed.isEmpty || !added.isEmpty {
                if let row = anchor?.row {
                    anchor?.row = edits.position(of: row)
                }
                resizeAnchor = resizeAnchor?.applying(edits)
                replace(removed, with: added, previousCount: old.count)
            }
            for row in edits.revised {
                revise(row, next)
            }
            let atEdge = abs(measuredGap) <= 0.5
            measure(around: anchor, bounce: bounce)
            if atEdge, measuredGap > 0.5, resizeAnchor?.held == nil {
                resizeAnchor?.held = top()
            }
        } else {
            table.reloadData()
            measure(around: nil)
        }
    }

    /// Changing words within one line does not require a table edit.
    /// Keep the prior height for comparison so only a wrap moves rows.
    private func revise(_ row: Int, _ next: Timeline) {
        heights[row]?.key = nil
        if let cell = prepared[row] ?? table.view(atColumn: 0, row: row, makeIfNecessary: false) {
            rewrap(cell, content: next.row(row, width: width))
        }
    }

    private func replace(_ removed: Range<Int>, with added: Range<Int>, previousCount: Int) {
        // new replies below the reader leave earlier row numbers intact.
        recent.discard(from: removed.lowerBound)
        for index in removed {
            heights[index] = nil
            prepared[index] = nil
        }
        // Move from the far end on insertion so overlapping keys survive.
        let shift = added.count - removed.count
        if shift != 0, removed.upperBound != previousCount {
            Self.shiftCaches(&heights, &prepared, tail: removed.upperBound ..< previousCount, by: shift)
        }
        NSAnimationContext.runAnimationGroup { context in
            context.duration = 0
            table.beginUpdates()
            table.removeRows(at: IndexSet(integersIn: removed))
            table.insertRows(at: IndexSet(integersIn: added))
            table.endUpdates()
        }
    }

    /// Move both row caches after the removed range has been cleared.
    /// Keep the dense fallback if a stale key could intersect the destination.
    static func shiftCaches<Height, Host>(
        _ heights: inout [Int: Height], _ prepared: inout [Int: Host], tail: Range<Int>, by shift: Int,
    ) {
        if tail.count / 4 > max(heights.count, prepared.count),
           heights.keys.allSatisfy({ $0 < tail.upperBound }),
           prepared.keys.allSatisfy({ $0 < tail.upperBound })
        {
            shiftCachedRows(&heights, from: tail.lowerBound, by: shift)
            shiftCachedRows(&prepared, from: tail.lowerBound, by: shift)
        } else {
            for offset in 0 ..< tail.count {
                let row = shift > 0 ? tail.upperBound - offset - 1 : tail.lowerBound + offset
                heights[row + shift] = heights.removeValue(forKey: row)
                prepared[row + shift] = prepared.removeValue(forKey: row)
            }
        }
    }

    /// Sparse visited rows don't require walking every absent key in a
    /// long retained suffix. Keep the same directional move order.
    static func shiftCachedRows<Value>(_ cache: inout [Int: Value], from first: Int, by shift: Int) {
        let keys = cache.keys.filter { $0 >= first }.sorted(by: shift > 0 ? (>) : (<))
        for row in keys {
            cache[row + shift] = cache.removeValue(forKey: row)
        }
    }

    override func layout() {
        guard !updating else { return super.layout() }
        updating = true
        defer { updating = false }
        let anchor = pinned ? nil : top()
        let bounce = stretch
        super.layout()
        if contentSize.width > 0, width != contentSize.width {
            let previous = Timeline.measurementWidth(width)
            let next = Timeline.measurementWidth(contentSize.width)
            recent = RecentRows()
            width = contentSize.width
            column.width = width
            if previous != next, let source {
                for (index, cell) in prepared where index < source.count {
                    rewrap(cell, content: source.row(index, width: width))
                }
                // Keep the existing hosts and the selection in this window.
                table.enumerateAvailableRowViews { row, index in
                    guard index >= 0, index < source.count, let host = row.view(atColumn: 0) as? NSView else { return }
                    self.rewrap(host, content: source.row(index, width: self.width))
                }
            }
        }
        reflow(around: anchor, bounce: bounce)
    }

    private func rewrap<Content: View>(_ host: NSView, content: Content) {
        (host as? CappedRowHost<Content>)?.hosting.rootView = content
    }
}

extension MessageScroll {
    private func reflow(around current: Anchor?, bounce: CGFloat) {
        let old = NSSize(width: measurement?.width ?? 0, height: measuredBounds.height)
        let size = NSSize(width: Timeline.measurementWidth(width), height: contentView.bounds.height)
        guard !pinned, bounce == 0, old != size, size.height > 0, contentView.bounds.width > 0 else {
            return measure(around: current, bounce: bounce)
        }
        // AppKit can clamp the origin before delivering a resize.
        let saved = resizeAnchor
        let held = saved?.hold(from: old, to: size)
        let anchor = held ?? saved?.position ?? top(in: measuredBounds) ?? current
        measure(around: anchor)
        guard let anchor, held == nil, anchor.row < table.numberOfRows else { return }
        let rect = table.rect(ofRow: anchor.row)
        // At the exact end of a shortened paragraph top() would pick
        // the next row, losing the original in-paragraph offset.
        if anchor.offset >= rect.height || abs(contentView.bounds.minY - rect.minY - anchor.offset) > 0.5 {
            resizeAnchor = ResizeAnchor(position: anchor, before: saved?.before ?? old, after: size)
        } else {
            resizeAnchor = nil
        }
    }

    private func top(in viewport: NSRect? = nil) -> Anchor? {
        // An empty rect returns no rows, which would tell measure to
        // follow the end. Keep looking up the same y while collapsed.
        var bounds = viewport ?? contentView.bounds
        bounds.size.width = max(1, bounds.width)
        let rows = table.rows(in: bounds)
        guard rows.location != NSNotFound, rows.length > 0 else { return nil }
        // During an upward fling the first row can still have an estimated
        // height. Anchor to a measured row that was already on screen.
        let row = (rows.location ..< NSMaxRange(rows)).first { heights[$0]?.key == measurement } ?? rows.location
        return (row, bounds.minY - table.rect(ofRow: row).minY)
    }

    /// AppKit owns the elastic part of a trackpad gesture. Capture it
    /// before changing row heights. Clamping each frame of the bounce
    /// makes the feed alternate sides of its resting position.
    private var stretch: CGFloat {
        let bounds = contentView.bounds
        let end = max(0, table.frame.height - bounds.height)
        return bounds.minY - min(end, max(0, bounds.minY))
    }

    @objc private func moved(_: Notification) {
        guard !updating, let anchor = top() else { return }
        updating = true
        defer { updating = false }
        // Keyboard and accessibility scrolling can skip didLiveScroll.
        // A resize also moves the clip. Ignore it.
        let bounds = contentView.bounds
        // A jump to an estimated row can change the document height
        // too. Check whether we moved relative to both edges.
        let gap = table.frame.height - bounds.maxY
        let scrolled = bounds.size == measuredBounds.size && abs(bounds.minY - measuredBounds.minY) > 0.5
            && abs(gap - measuredGap) > 0.5
        if scrolled {
            resizeAnchor = nil
        }
        reflow(around: anchor, bounce: stretch)
        if scrolled {
            updateFollowing()
        }
    }

    private func prepareMeasurement(in hostWindow: NSWindow?) -> Measurement {
        let appearance = if hostWindow == nil, let measurement {
            measurement.appearance
        } else {
            effectiveAppearance.name
        }
        let key = Measurement(
            width: Timeline.measurementWidth(width),
            scale: hostWindow?.backingScaleFactor ?? measurement?.scale ?? 1,
            appearance: appearance,
        )
        if measurement != key {
            recent = RecentRows()
            measurement = key
        }
        return key
    }

    /// Measure just the viewport and a small margin. A nil anchor means
    /// follow the last message. Correct the origin in the same layout pass
    /// that changes heights, before the new rows can move the text.
    private func measure(around anchor: Anchor?, bounce: CGFloat = 0, settle: Bool = true) {
        let count = table.numberOfRows
        let viewport = contentView.bounds
        guard width > 0, viewport.height > 0, count > 0, count == source?.count else { return }
        let hostWindow = window
        let key = prepareMeasurement(in: hostWindow)
        var changes = IndexSet()
        let row = min(anchor?.row ?? count - 1, count - 1)
        let current = height(row, key: key, changes: &changes)
        let offset = min(anchor?.offset ?? current, current)
        let margin: CGFloat = 128
        var first = row
        var before = offset
        while first > 0, before < (anchor == nil ? viewport.height : 0) + margin {
            first -= 1
            before += height(first, key: key, changes: &changes)
        }
        var last = row
        var after = current - offset
        while last + 1 < count, after < viewport.height + margin {
            last += 1
            after += height(last, key: key, changes: &changes)
        }

        // AppKit revises its estimate in groups of rows. Ask for a
        // position ahead of the reader in each direction while we can
        // still restore the anchor. This asks for no text or cell views.
        let lookahead = 64
        _ = table.rect(ofRow: max(0, first - lookahead))
        _ = table.rect(ofRow: min(count - 1, last + lookahead))
        if !changes.isEmpty {
            NSAnimationContext.runAnimationGroup { context in
                context.duration = 0
                table.noteHeightOfRows(withIndexesChanged: changes)
            }
        }
        recent.trim(to: first ... last)
        prepared = prepared.filter { (first ... last).contains($0.key) }
        restore(anchor, row: row, offset: offset, bounce: bounce)
        if settle, hostWindow != nil {
            if !changes.isEmpty {
                attachVisibleRows()
            }
            if attachedPending {
                attachedPending = false
                measure(around: anchor, bounce: bounce, settle: false)
            }
        }
    }

    private func restore(_ anchor: Anchor?, row: Int, offset: CGFloat, bounce: CGFloat) {
        let rect = table.rect(ofRow: row)
        let height = contentView.bounds.height
        let bottom = max(0, table.frame.height - height)
        let position = anchor == nil ? max(0, rect.maxY - height) : min(bottom, max(0, rect.minY + offset))
        let y = position + bounce
        if abs(y - contentView.bounds.minY) > 0.5 {
            contentView.scroll(to: CGPoint(x: 0, y: y))
            reflectScrolledClipView(contentView)
        }
        measuredBounds = contentView.bounds
        measuredGap = table.frame.height - measuredBounds.maxY
    }

    /// Only settle prepared hosts inside the actual viewport. AppKit
    /// decides which row views to materialize.
    private func attachVisibleRows() {
        guard !prepared.isEmpty else { return }
        let visible = table.rows(in: contentView.bounds)
        if visible.location != NSNotFound, prepared.keys.contains(where: { NSLocationInRange($0, visible) }) {
            table.layoutSubtreeIfNeeded()
        }
    }

    private func height(_ row: Int, key: Measurement, changes: inout IndexSet) -> CGFloat {
        if let cached = heights[row], cached.key == key,
           cached.attached || !isAttached(table.view(atColumn: 0, row: row, makeIfNecessary: false))
        {
            return cached.height
        }
        let cell: NSView
        if let existing = table.view(atColumn: 0, row: row, makeIfNecessary: false) {
            cell = existing
        } else if let source {
            cell = prepared[row] ?? recent.take(row, in: source) ?? host(source.row(row, width: width))
            prepared[row] = cell
        } else {
            return table.rowHeight
        }
        let value = max(1, ceil(cell.fittingSize.height))
        if value != heights[row]?.height ?? table.rowHeight {
            changes.insert(row)
        }
        heights[row] = RowHeight(key: key, height: value, attached: isAttached(cell))
        return value
    }

    private func isAttached(_ cell: NSView?) -> Bool {
        guard let window = table.window else { return false }
        return cell?.window === window
    }

    @objc private func scrolled(_: Notification) {
        resizeAnchor = nil
        updateFollowing()
    }

    private func updateFollowing() {
        let bottom = table.frame.height - contentView.bounds.maxY <= 0.5
        guard pinned != bottom else { return }
        pinned = bottom
        source?.following = pinned
    }
}

extension MessageScroll: NSTableViewDataSource, NSTableViewDelegate {
    func tableView(_: NSTableView, heightOfRow row: Int) -> CGFloat {
        heights[row]?.height ?? table.rowHeight
    }

    func numberOfRows(in _: NSTableView) -> Int {
        source?.count ?? 0
    }

    func tableView(_: NSTableView, shouldSelectRow _: Int) -> Bool {
        false
    }

    func tableView(_: NSTableView, didRemove view: NSTableRowView, forRow row: Int) {
        // AppKit can evict visible hosts while the clip is zero points
        // wide. Reuse them on restore. Ordinary edits discard stale hosts.
        guard !updating, row >= 0,
              let cell = view.view(atColumn: 0) as? NSView else { return }
        if contentView.bounds.width == 0 {
            prepared[row] = cell
        } else if let source, heights[row]?.attached == true, heights[row]?.key == measurement {
            recent.keep(cell, row: row, in: source)
        }
    }

    func tableView(_: NSTableView, didAdd _: NSTableRowView, forRow row: Int) {
        // A prepared host can measure differently before it joins the
        // window. Revisit that provisional height once it is attached.
        if heights[row]?.attached == false {
            attachedPending = true
            needsLayout = true
        }
    }

    func tableView(_: NSTableView, viewFor _: NSTableColumn?, row: Int) -> NSView? {
        guard let source, row < source.count else { return nil }
        if let cell = prepared.removeValue(forKey: row) ?? recent.take(row, in: source) {
            return cell
        }
        // Keep new hosts at the same width as measured rows until
        // layout publishes and rewraps to the next positive width.
        let rowWidth = width > 0 ? width : contentSize.width
        return host(source.row(row, width: rowWidth))
    }

    private func host(_ content: some View) -> NSView {
        CappedRowHost(content)
    }
}

/// Keep the SwiftUI subtree's physical width capped as the table cell moves.
private final class CappedRowHost<Content: View>: NSView {
    let hosting: NSHostingView<Content>

    init(_ content: Content) {
        hosting = NSHostingView(rootView: content)
        super.init(frame: .zero)
        hosting.sizingOptions = [.intrinsicContentSize]
        hosting.safeAreaRegions = []
        addSubview(hosting)
    }

    required init?(coder: NSCoder) { nil }

    override var fittingSize: NSSize { hosting.fittingSize }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        needsLayout = true
    }

    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        needsLayout = true
    }

    override func layout() {
        super.layout()
        guard bounds.width > 0, bounds.height > 0 else { return }
        let width = Timeline.measurementWidth(bounds.width)
        let scale = window?.backingScaleFactor ?? 1
        // Match SwiftUI's centering on the backing pixel grid, not on
        // half-points that can blur glyphs on a 1x display.
        let x = ((bounds.width - width) / 2 * scale).rounded() / scale
        let frame = NSRect(x: x, y: 0, width: width, height: bounds.height)
        if hosting.frame != frame { hosting.frame = frame }
    }
}

extension MessageScroll {
    func toggle(_ key: ChatRow.Key, section: String? = nil) {
        guard !updating, var next = source else { return }
        let count = next.count
        guard let header = next.outline.toggle(key, section: section, rows: next.view.rows) else { return }
        resizeAnchor = nil
        var anchor = top()
        let bounce = stretch
        let row = next.start + header
        let delta = next.count - count
        // A keyboard action can fold a section above the viewport.
        if let current = anchor, current.row > row {
            anchor = current.row + delta <= row ? (row, 0) : (current.row + delta, current.offset)
        }
        updating = true
        defer { updating = false }
        source = next
        revise(row, next)
        let first = row + 1
        replace(first ..< (first + max(0, -delta)), with: first ..< (first + max(0, delta)), previousCount: count)
        // Even at the bottom, leave the disclosure under the pointer.
        measure(around: anchor, bounce: bounce)
        updateFollowing()
    }
}
