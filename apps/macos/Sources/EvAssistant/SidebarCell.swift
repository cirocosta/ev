import AppKit
import AssistantKit

extension ConversationGroup {
    var tint: NSColor {
        guard let label else { return .secondaryLabelColor }
        // Keep the colour stable when groups are added or filtered out.
        let palette: [NSColor] = [
            .systemPurple,
            .systemBlue,
            .systemGreen,
            .systemTeal,
            .systemPink,
            .systemIndigo,
            .systemOrange,
        ]
        let hash = label.value.utf8.reduce(0) { ($0 &* 31) &+ Int($1) }
        return palette[Int(hash.magnitude % UInt(palette.count))]
    }
}

/// Manually laid out reusable views. A collapsed section needs no cells.
final class SidebarCell: NSTableCellView {
    private let chevron = NSImageView()
    private let symbol = NSImageView()
    private let name = NSTextField(labelWithString: "")
    private let subtitle = NSTextField(labelWithString: "")
    private let trailing = NSTextField(labelWithString: "")
    private let accessory = NSImageView()
    private var group: ConversationGroup?
    private var tint = NSColor.labelColor
    private var subtitleColor = NSColor.secondaryLabelColor
    private var hasMenu = false
    private var trailingWidth: CGFloat = 0

    override init(frame: NSRect) {
        super.init(frame: frame)
        for view in [chevron, symbol, name, subtitle, trailing, accessory] {
            addSubview(view)
        }
        imageView = symbol
        textField = name
        for field in [name, subtitle, trailing] {
            field.lineBreakMode = .byTruncatingTail
            field.maximumNumberOfLines = 1
        }
        trailing.alignment = .right
        trailing.font = .monospacedDigitSystemFont(ofSize: 11, weight: .regular)
        subtitle.font = .systemFont(ofSize: 11)
        chevron.symbolConfiguration = .init(pointSize: 9, weight: .medium)
        chevron.contentTintColor = .secondaryLabelColor
        symbol.symbolConfiguration = .init(pointSize: 12, weight: .regular)
        accessory.symbolConfiguration = .init(pointSize: 12, weight: .medium)
        accessory.isHidden = true
        // AppKit tracks the visible rect as rows scroll. Replacing the area
        // during layout loses the matching exit and leaves stale buttons.
        addTrackingArea(NSTrackingArea(
            rect: .zero,
            options: [.activeInKeyWindow, .inVisibleRect, .mouseEnteredAndExited],
            owner: self,
            userInfo: nil,
        ))
        setAccessibilityElement(true)
        setAccessibilityChildren([])
    }

    @available(*, unavailable)
    required init?(coder _: NSCoder) {
        fatalError()
    }

    func show(_ row: SidebarRow, draft: Bool, archived: Bool, searching: Bool) {
        hasMenu = !archived
        if let item = row.item {
            group = nil
            let note = draft ? "Draft" : item.activity
            let session = item.id.isSession
            symbol.image = NSImage(systemSymbolName: item.symbol, accessibilityDescription: nil)
            name.stringValue = item.name
            name.font = .systemFont(ofSize: 13, weight: session ? .regular : .medium)
            subtitle.stringValue = row.badge ?? (session ? note ?? item.detail : "")
            trailing.stringValue = session ? item.age() : note ?? "Assistant"
            tint = item.needsReply ? .systemOrange :
                item.chapter?.status == "running" ? .controlAccentColor : session ? .secondaryLabelColor : .labelColor
            subtitleColor = draft ? .systemOrange :
                note == nil || item.archived || row.badge != nil ? .secondaryLabelColor : tint
            accessory.image = NSImage(systemSymbolName: "ellipsis", accessibilityDescription: nil)
            let description = [item.name, row.badge, session ? "Session" : "Assistant", note, item.detail]
                .compactMap(\.self).joined(separator: ", ")
            toolTip = ([description] + item.labels.map(\.description)).joined(separator: "\n")
            setAccessibilityRole(.staticText)
            setAccessibilityValue(description)
        } else {
            group = row.group
            tint = row.group.tint
            chevron.image = NSImage(
                systemSymbolName: row.collapsed ? "chevron.right" : "chevron.down",
                accessibilityDescription: nil,
            )
            symbol.image = NSImage(
                systemSymbolName: row.group.label == nil ? "circle.dashed" : "tag.fill",
                accessibilityDescription: nil,
            )
            name.stringValue = row.group.name
            name.font = .systemFont(ofSize: 12, weight: .semibold)
            subtitle.stringValue = ""
            trailing.stringValue = String(row.count)
            accessory.image = NSImage(systemSymbolName: "plus", accessibilityDescription: nil)
            toolTip = row.group.label?.description ?? row.group.name
            setAccessibilityRole(.init(rawValue: "AXHeading"))
            setAccessibilityExpanded(!row.collapsed)
            let noun = row.count == 1 ? "conversation" : "conversations"
            setAccessibilityValue("\(row.group.name), \(row.count) \(noun)")
        }
        trailingWidth = min(80, max(24, ceil(trailing.attributedStringValue.size().width) + 5))
        chevron.isHidden = group == nil || searching
        subtitle.isHidden = subtitle.stringValue.isEmpty
        showAccessory(false)
        colors()
        needsLayout = true
    }

    override var backgroundStyle: NSView.BackgroundStyle {
        didSet { colors() }
    }

    private func colors() {
        let selected = backgroundStyle == .emphasized
        let secondary = selected ? NSColor.alternateSelectedControlTextColor : .secondaryLabelColor
        symbol.contentTintColor = selected ? .white : tint
        name.textColor = group != nil ? secondary : selected ? .white : .labelColor
        subtitle.textColor = selected ? secondary : subtitleColor
        trailing.textColor = secondary
        accessory.contentTintColor = secondary
    }

    override func mouseEntered(with _: NSEvent) {
        if (enclosingScrollView as? AssistantScroll)?.dragging == nil {
            showAccessory(true)
        }
    }

    override func mouseExited(with _: NSEvent) {
        showAccessory(false)
    }

    private func showAccessory(_ visible: Bool) {
        accessory.isHidden = !visible || !hasMenu
        trailing.isHidden = !accessory.isHidden
    }

    private var trailingInset: CGFloat {
        group == nil ? 3 : 14
    }

    func inAccessory(_ point: NSPoint) -> Bool {
        hasMenu && point.x > bounds.maxX - trailingInset - 21
    }

    override func layout() {
        super.layout()
        let y = bounds.midY.rounded()
        let first: CGFloat = group == nil ? 14 : 28
        chevron.frame = NSRect(x: 11, y: y - 6, width: 12, height: 12)
        symbol.frame = NSRect(x: first, y: y - 8, width: 16, height: 16)
        let leading = first + (group == nil ? 23 : 21)
        let end = bounds.width - trailingInset
        trailing.frame = NSRect(x: end - trailingWidth, y: y - 7, width: trailingWidth, height: 15)
        accessory.frame = NSRect(x: end - 20, y: y - 8, width: 20, height: 16)
        name.frame = NSRect(
            x: leading,
            y: y - (subtitle.isHidden ? 8 : 2),
            width: max(0, trailing.frame.minX - leading - 4),
            height: 17,
        )
        subtitle.frame = NSRect(x: leading, y: y - 15, width: max(0, bounds.width - leading - 5), height: 14)
    }

    override func hitTest(_ point: NSPoint) -> NSView? {
        super.hitTest(point) == nil ? nil : self
    }

    override func isAccessibilitySelectorAllowed(_ selector: Selector) -> Bool {
        switch selector {
        case #selector(accessibilityPerformPress): !chevron.isHidden
        case #selector(accessibilityPerformShowMenu): hasMenu
        default: super.isAccessibilitySelectorAllowed(selector)
        }
    }

    override func accessibilityPerformPress() -> Bool {
        guard !chevron.isHidden, let group, let sidebar = enclosingScrollView as? AssistantScroll,
              window != nil else { return false }
        sidebar.source?.action(.toggle(group))
        return true
    }

    override func accessibilityPerformShowMenu() -> Bool {
        guard hasMenu, let sidebar = enclosingScrollView as? AssistantScroll else { return false }
        return sidebar.showMenu(for: self)
    }
}
