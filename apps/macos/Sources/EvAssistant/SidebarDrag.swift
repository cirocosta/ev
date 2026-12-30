import AppKit
import AssistantKit
import SwiftUI

/// Delay selection until mouse-up. A move never opens the dragged conversation
/// or offers its contents to other windows through the pasteboard.
final class ConversationTable: NSTableView {
    static let groupBarHeight: CGFloat = 30
    private struct Press {
        let row: Int
        let point: NSPoint
        let accessory: Bool
    }

    private var press: Press?
    private var sidebar: AssistantScroll? {
        enclosingScrollView as? AssistantScroll
    }

    private var preview: MovePreview?
    private var keys: Any?
    private var clock: CADisplayLink?
    private var pointer = NSPoint.zero
    private var velocity: CGFloat = 0

    var emptyMessage: String? {
        didSet {
            if oldValue != emptyMessage {
                needsDisplay = true
            }
        }
    }

    @objc private func windowResigned(_: Notification) {
        cancelTracking()
    }

    /// A background refresh can finish between mouse-down and mouse-up.
    /// Keep the press only if the same item is still under the pointer.
    func willReplaceRows(with next: ConversationList) {
        if let row = press?.row, let current = sidebar?.list,
           current.rows.indices.contains(row), next.rows.indices.contains(row),
           current.rows[row] == next.rows[row]
        {
            return
        }
        cancelTracking()
    }

    func cancelTracking() {
        press = nil
        guard let sidebar, sidebar.dragging != nil else { return }
        clock?.invalidate()
        clock = nil
        if let keys {
            NSEvent.removeMonitor(keys)
        }
        keys = nil
        NotificationCenter.default.removeObserver(self, name: NSWindow.didResignKeyNotification, object: window)
        preview?.removeFromSuperview()
        preview = nil
        sidebar.destination = nil
        sidebar.dragging = nil
        sidebar.source?.action(.drag(nil))
    }

    override func mouseDown(with event: NSEvent) {
        cancelTracking()
        let point = convert(event.locationInWindow, from: nil)
        let row = row(at: point)
        guard !event.modifierFlags.contains(.control), row >= 0,
              let cell = view(atColumn: 0, row: row, makeIfNecessary: false) as? SidebarCell
        else {
            super.mouseDown(with: event)
            return
        }
        press = Press(row: row, point: point, accessory: cell.inAccessory(cell.convert(point, from: self)))
    }

    override func mouseDragged(with event: NSEvent) {
        if let press {
            let point = convert(event.locationInWindow, from: nil)
            guard hypot(point.x - press.point.x, point.y - press.point.y) >= 4 else { return }
            self.press = nil
            guard !press.accessory, window != nil, let sidebar,
                  sidebar.list.rows.indices.contains(press.row), let item = sidebar.list.rows[press.row].item,
                  item.canEditLabels, sidebar.source?.catalog?[item.id]?.target == item.target else { return }
            sidebar.dragging = item
            let badge = MovePreview(item)
            preview = badge
            sidebar.source?.action(.drag(badge))
            keys = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
                self?.cancelTracking()
                return event.keyCode == 53 ? nil : event
            }
            NotificationCenter.default.addObserver(
                self, selector: #selector(windowResigned), name: NSWindow.didResignKeyNotification, object: window,
            )
        }
        guard let preview else { return }
        pointer = event.locationInWindow
        preview.move(to: pointer)
        _ = trackDrop()
    }

    override func mouseUp(with event: NSEvent) {
        guard let sidebar else { return }
        if sidebar.dragging != nil {
            pointer = event.locationInWindow
            let action = trackDrop()
            cancelTracking()
            if let action {
                sidebar.source?.action(action)
            }
            return
        }
        defer { cancelTracking() }
        guard let press, sidebar.list.rows.indices.contains(press.row),
              row(at: convert(event.locationInWindow, from: nil)) == press.row else { return }
        let entry = sidebar.list.rows[press.row]
        if press.accessory {
            if let cell = view(atColumn: 0, row: press.row, makeIfNecessary: false) as? SidebarCell {
                _ = sidebar.showMenu(for: cell)
            }
        } else if entry.item == nil {
            sidebar.source?.action(.toggle(entry.group))
        } else {
            window?.makeFirstResponder(self)
            selectRowIndexes(IndexSet(integer: press.row), byExtendingSelection: false)
        }
    }

    private func trackDrop() -> SidebarAction? {
        guard let sidebar, let item = sidebar.dragging, let source = sidebar.source,
              source.catalog?[item.id]?.target == item.target else { return nil }
        let point = convert(pointer, from: nil)
        let viewport = sidebar.contentView.bounds
        var index = viewport.contains(point) ? row(at: point) : -1
        // The source list leaves a small gutter above and below the rows.
        // At a scroll limit the pointer can be resting in that gutter.
        if index == -1, viewport.contains(point), numberOfRows > 0 {
            let last = numberOfRows - 1
            if point.y < rect(ofRow: 0).minY {
                index = 0
            }
            let padding = point.y - rect(ofRow: last).maxY
            if (0 ... 12).contains(padding) {
                index = last
            }
        }
        autoscroll(at: point, in: viewport)
        sidebar.destination = sidebar.dropTarget(at: index)
        if let group = sidebar.destination {
            preview?.hint(group.label == nil ? "Remove \(group.key)" : "Move to \(group.name)")
            return .move(item, group)
        }
        let bar = NSRect(
            x: viewport.minX + 11,
            y: viewport.minY - Self.groupBarHeight,
            width: viewport.width - 22,
            height: Self.groupBarHeight,
        )
        if bar.contains(point) {
            preview?.hint("New \(source.filter.key)…")
            return .organize(.value(source.filter.key, moving: item))
        }
        let same = sidebar.list.rows.indices.contains(index) && sidebar.list.rows[index].group.contains(item)
        preview?.hint(same ? "Already here" : "Drop on a group")
        return nil
    }

    private func autoscroll(at point: NSPoint, in viewport: NSRect) {
        let edge: CGFloat = 24
        let distance = min(0, point.y - viewport.minY - edge) + max(0, point.y - viewport.maxY + edge)
        velocity = viewport.contains(point) ? distance * 25 : 0
        if velocity != 0, clock == nil {
            let link = displayLink(target: self, selector: #selector(scrollStep(_:)))
            link.add(to: .main, forMode: .common)
            clock = link
        }
        clock?.isPaused = velocity == 0
    }

    @objc private func scrollStep(_ link: CADisplayLink) {
        guard let sidebar, sidebar.dragging != nil else { return }
        let viewport = sidebar.contentView.bounds
        let delta = velocity * (link.targetTimestamp - link.timestamp)
        let next = max(0, min(frame.height - viewport.height, viewport.minY + delta))
        guard next != viewport.minY else {
            link.isPaused = true
            return
        }
        sidebar.contentView.scroll(to: NSPoint(x: 0, y: next))
        sidebar.reflectScrolledClipView(sidebar.contentView)
        _ = trackDrop()
    }

    override func drawBackground(inClipRect rect: NSRect) {
        super.drawBackground(inClipRect: rect)
        if let emptyMessage {
            let message = NSAttributedString(string: emptyMessage, attributes: [
                .font: NSFont.systemFont(ofSize: 12), .foregroundColor: NSColor.secondaryLabelColor,
            ])
            message.draw(at: NSPoint(x: (bounds.midX - message.size().width / 2).rounded(), y: 18))
        }
        guard let sidebar, let group = sidebar.destination, let start = sidebar.list.headings[group] else { return }
        let entry = sidebar.list.rows[start]
        let end = start + (entry.collapsed ? 0 : entry.count)
        let frame = self.rect(ofRow: start).union(self.rect(ofRow: end)).insetBy(dx: 7, dy: 1)
        let path = NSBezierPath(roundedRect: frame, xRadius: 9, yRadius: 9)
        NSColor.controlAccentColor.withAlphaComponent(0.09).setFill()
        path.fill()
        NSColor.controlAccentColor.setStroke()
        path.lineWidth = 1.5
        path.stroke()
    }
}

extension AssistantScroll {
    func dropTarget(at index: Int) -> ConversationGroup? {
        guard let dragging, source?.catalog?[dragging.id]?.target == dragging.target,
              list.rows.indices.contains(index) else { return nil }
        let group = list.rows[index].group
        guard group.key == source?.filter.key, group.replacement(for: dragging) != nil else { return nil }
        return group
    }
}

/// Position the badge above the sidebar glass. Only its layer moves as
/// the pointer travels. The window and the chat keep their layouts.
struct MoveOverlay: NSViewRepresentable {
    let preview: MovePreview

    func makeNSView(context _: Context) -> NSView {
        NSView()
    }

    func updateNSView(_ host: NSView, context _: Context) {
        if preview.superview !== host {
            host.addSubview(preview)
        }
    }
}

final class MovePreview: NSView {
    private let caption = NSTextField(labelWithString: "")
    private var pointer = NSPoint.zero

    init(_ item: ConversationItem) {
        super.init(frame: NSRect(x: 0, y: 0, width: 170, height: 46))
        wantsLayer = true
        layer?.cornerRadius = 11
        layer?.backgroundColor = NSColor.controlBackgroundColor.cgColor
        layer?.borderColor = NSColor.separatorColor.cgColor
        layer?.borderWidth = 0.5
        let shade = NSShadow()
        shade.shadowColor = NSColor.black.withAlphaComponent(0.2)
        shade.shadowBlurRadius = 12
        shade.shadowOffset = NSSize(width: 0, height: -4)
        shadow = shade
        let symbol = NSImageView(frame: NSRect(x: 11, y: 15, width: 16, height: 16))
        symbol.image = NSImage(systemSymbolName: item.symbol, accessibilityDescription: nil)
        addSubview(symbol)
        let title = NSTextField(labelWithString: item.name)
        title.font = .systemFont(ofSize: 13, weight: .medium)
        title.frame = NSRect(x: 33, y: 22, width: 128, height: 17)
        caption.font = .systemFont(ofSize: 11)
        caption.textColor = .controlAccentColor
        caption.frame = NSRect(x: 33, y: 7, width: 128, height: 15)
        for field in [title, caption] {
            field.lineBreakMode = .byTruncatingTail
            addSubview(field)
        }
        setAccessibilityElement(false)
    }

    @available(*, unavailable)
    required init?(coder _: NSCoder) {
        fatalError()
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if window != nil {
            move(to: pointer)
        }
    }

    func move(to point: NSPoint) {
        pointer = point
        guard let host = superview else { return }
        let local = host.convert(point, from: nil)
        let x = min(local.x + 15, host.bounds.maxX - frame.width - 5)
        setFrameOrigin(NSPoint(x: max(5, x.rounded()), y: local.y.rounded() - frame.height / 2))
    }

    func hint(_ text: String) {
        if caption.stringValue != text {
            caption.stringValue = text
        }
    }

    override func hitTest(_: NSPoint) -> NSView? {
        nil
    }
}
