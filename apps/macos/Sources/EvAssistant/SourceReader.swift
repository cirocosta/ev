import AppKit
import AssistantKit
import SwiftUI

/// Each file and each diff keeps its own reading position. The scroll path
/// only writes an anchor, without publishing every pixel to SwiftUI.
@MainActor @Observable
final class ReadingPlace {
    var selection: ClosedRange<Int>?
    private(set) var jump = 0
    struct Anchor {
        let row: Int
        let offset: CGFloat
        let x: CGFloat
    }

    @ObservationIgnored var top: Anchor?

    func reveal(_ lines: ClosedRange<Int>) {
        top = nil
        selection = lines
        jump += 1
    }
}

struct SourceReader: NSViewRepresentable {
    let source: SourceLines
    let place: ReadingPlace
    let wrap: Bool

    func makeNSView(context _: Context) -> SourceScroll {
        SourceScroll(frame: .zero)
    }

    func updateNSView(_ scroll: SourceScroll, context _: Context) {
        scroll.apply(source, at: place, wrap: wrap, jump: place.jump)
    }

    func sizeThatFits(_ proposed: ProposedViewSize, nsView _: SourceScroll, context _: Context) -> CGSize? {
        guard let width = proposed.width, let height = proposed.height, width.isFinite, height.isFinite else {
            return nil
        }
        return CGSize(width: width, height: height)
    }
}

private final class CodeTable: NSTableView {
    var copyRows: () -> Void = {}

    @objc func copy(_: Any?) {
        copyRows()
    }

    override func menu(for event: NSEvent) -> NSMenu? {
        let row = row(at: convert(event.locationInWindow, from: nil))
        guard row >= 0 else { return nil }
        if !selectedRowIndexes.contains(row) {
            selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
        }
        let menu = NSMenu()
        menu.addItem(withTitle: "Copy", action: #selector(copy(_:)), keyEquivalent: "c").target = self
        return menu
    }
}

final class SourceScroll: NSScrollView, NSTableViewDataSource, NSTableViewDelegate {
    private let table = CodeTable()
    private let column = NSTableColumn(identifier: .init("code"))
    private var source: SourceLines?
    private var place: ReadingPlace?
    private var jump = -1
    private var wrapping = true
    private var changing = false
    private var columns = 0
    private var gutter: CGFloat = 0
    private var numberWidth: CGFloat = 0
    private static let pitch = ("0" as NSString).size(withAttributes: [.font: CodeCell.font]).width
    private static let spacing: CGFloat = 20

    override init(frame: NSRect) {
        super.init(frame: frame)
        autohidesScrollers = true
        hasVerticalScroller = true
        drawsBackground = false
        table.headerView = nil
        table.style = .plain
        table.backgroundColor = .clear
        table.intercellSpacing = .zero
        table.rowHeight = Self.spacing
        table.usesAutomaticRowHeights = false
        table.allowsMultipleSelection = true
        table.columnAutoresizingStyle = .noColumnAutoresizing
        column.resizingMask = []
        column.maxWidth = .greatestFiniteMagnitude
        table.addTableColumn(column)
        table.dataSource = self
        table.delegate = self
        table.setAccessibilityLabel("Source lines")
        table.copyRows = { [weak self] in self?.copySelection() }
        documentView = table
        NotificationCenter.default.addObserver(
            self,
            selector: #selector(remember),
            name: NSView.boundsDidChangeNotification,
            object: contentView,
        )
    }

    @available(*, unavailable)
    required init?(coder _: NSCoder) {
        fatalError()
    }

    func apply(_ lines: SourceLines, at position: ReadingPlace, wrap: Bool, jump: Int) {
        let reload = source !== lines || wrapping != wrap
        guard reload || place !== position || jump != self.jump else { return }
        changing = true
        defer { changing = false }
        source = lines
        place = position
        wrapping = wrap
        self.jump = jump
        hasHorizontalScroller = !wrap
        numberWidth = CGFloat(max(3, lines.numbers)) * Self.pitch + 10
        gutter = (lines.marks.isEmpty ? numberWidth : numberWidth * 2 + 14) + 17
        table.setAccessibilityLabel(lines.marks.isEmpty ? "Source lines" : "Changed lines")
        if reload {
            columns = 0
        }
        resize()
    }

    override func layout() {
        super.layout()
        guard !changing, source != nil, contentSize.width > 1 else { return }
        changing = true
        defer { changing = false }
        resize()
    }

    private func resize() {
        guard let source, let place, contentSize.width > 1 else { return }
        let width = floor(contentSize.width)
        let count = max(8, Int((width - gutter - 12) / Self.pitch))
        let rewrap = wrapping && count != columns && (count < source.widest || columns < source.widest)
        let wanted = wrapping ? width : max(width, ceil(CGFloat(source.widest) * Self.pitch + gutter + 15))
        let first = columns == 0
        columns = count
        if column.width != wanted {
            column.width = wanted
        }
        guard rewrap || first || appliedJump != jump || appliedPlace !== place else { return }
        appliedJump = jump
        appliedPlace = place
        if first || rewrap {
            table.reloadData()
        }
        var focus: ClosedRange<Int>?
        if let selection = place.selection, let lo = source.row(selection.lowerBound),
           let hi = source.row(selection.upperBound), lo <= hi
        {
            table.selectRowIndexes(IndexSet(integersIn: lo ... hi), byExtendingSelection: false)
            focus = lo ... hi
        } else {
            table.deselectAll(nil)
        }
        guard !source.text.isEmpty else { return }
        let y = verticalOrigin(place, count: source.text.count, focus: focus)
        let x = wrapping ? 0 : place.top?.x ?? 0
        let bounds = contentView.constrainBoundsRect(CGRect(origin: CGPoint(x: x, y: y), size: contentSize))
        contentView.scroll(to: bounds.origin)
        reflectScrolledClipView(contentView)
    }

    private func verticalOrigin(_ place: ReadingPlace, count: Int, focus: ClosedRange<Int>?) -> CGFloat {
        if let top = place.top {
            let rect = table.rect(ofRow: min(count - 1, top.row))
            return rect.minY + min(max(0, rect.height - 1), top.offset)
        }
        guard let focus else { return 0 }
        // A few wrapped lines can be taller than the entire preview.
        let first = table.rect(ofRow: focus.lowerBound)
        let height = table.rect(ofRow: focus.upperBound).maxY - first.minY
        let context = min(5 * Self.spacing, max(0, (contentSize.height - height) / 2))
        return max(0, first.minY - context)
    }

    private weak var appliedPlace: ReadingPlace?
    private var appliedJump = -1

    @objc private func remember() {
        guard !changing, let place, contentSize.height > 1 else { return }
        let origin = contentView.bounds.origin
        let row = table.row(at: CGPoint(x: 2, y: max(0, origin.y)))
        guard row >= 0 else { return }
        place.top = .init(row: row, offset: max(0, origin.y - table.rect(ofRow: row).minY), x: max(0, origin.x))
    }

    func numberOfRows(in _: NSTableView) -> Int {
        source?.text.count ?? 0
    }

    func tableView(_: NSTableView, heightOfRow row: Int) -> CGFloat {
        guard wrapping, columns > 0, let source, source.text.indices.contains(row) else { return Self.spacing }
        return CGFloat(1 + source.wraps(row, columns: columns).count) * Self.spacing
    }

    func tableView(_: NSTableView, rowViewForRow _: Int) -> NSTableRowView? {
        let key = NSUserInterfaceItemIdentifier("line")
        let view = table.makeView(withIdentifier: key, owner: nil) as? CodeRow ?? CodeRow()
        view.identifier = key
        return view
    }

    func tableView(_: NSTableView, viewFor _: NSTableColumn?, row: Int) -> NSView? {
        guard let source, source.text.indices.contains(row) else { return nil }
        let key = column.identifier
        let view = table.makeView(withIdentifier: key, owner: nil) as? CodeCell ?? CodeCell()
        view.identifier = key
        view.update(source, row: row, margin: gutter, digits: numberWidth, columns: wrapping ? columns : 0)
        return view
    }

    func tableViewSelectionDidChange(_: Notification) {
        guard !changing, let source, let place else { return }
        place.selection = source.selection(table.selectedRowIndexes)
    }

    private func copySelection() {
        guard let source, !table.selectedRowIndexes.isEmpty else { return }
        let value = source.text.copy(table.selectedRowIndexes)
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(value, forType: .string)
    }
}

private final class CodeRow: NSTableRowView {
    override func drawSelection(in _: NSRect) {
        NSColor.controlAccentColor.withAlphaComponent(0.15).setFill()
        bounds.fill()
        NSColor.controlAccentColor.setFill()
        NSRect(x: 0, y: 0, width: 2, height: bounds.height).fill()
    }
}

private final class CodeCell: NSView {
    override var isFlipped: Bool {
        true
    }

    static let font = NSFont.monospacedSystemFont(ofSize: 12.5, weight: .regular)
    private static let numbers = NSFont.monospacedDigitSystemFont(ofSize: 11, weight: .regular)
    private static let digit = ("0" as NSString).size(withAttributes: [.font: numbers]).width
    private static let paragraph: NSParagraphStyle = {
        let style = NSMutableParagraphStyle()
        style.minimumLineHeight = 20
        style.maximumLineHeight = 20
        style.lineBreakMode = .byClipping
        return style
    }()

    private static let palette: [SourceStyle.Tone: NSColor] = [
        .keyword: ink(0xAD2265, 0xFF83C1),
        .comment: ink(0x606C80, 0xA7B2C5),
        .literal: ink(0xBB3327, 0xFF9284),
        .type: ink(0x783DB4, 0xD9A6FF),
        .name: ink(0x167265, 0x71DCC7),
        .number: ink(0x294FB6, 0x87B9FF),
    ]

    private static func ink(_ light: Int, _ dark: Int) -> NSColor {
        NSColor(name: nil) { appearance in
            let rgb = appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua ? dark : light
            return NSColor(
                srgbRed: CGFloat(rgb >> 16) / 255, green: CGFloat(rgb >> 8 & 255) / 255,
                blue: CGFloat(rgb & 255) / 255, alpha: 1,
            )
        }
    }

    private var line = NSAttributedString()
    private var number = ""
    private var mark: SourceLines.Mark?
    private var margin: CGFloat = 0
    private var digits: CGFloat = 0

    func update(_ source: SourceLines, row: Int, margin: CGFloat, digits: CGFloat, columns: Int) {
        self.margin = margin
        self.digits = digits
        mark = source.marks.isEmpty ? nil : source.marks[row]
        number = source.number(row).map(String.init) ?? ""
        let text = source.text.display(row)
        let header = mark != nil && mark?.after == nil && mark?.before == nil
        let value = NSMutableAttributedString(
            string: text, attributes: [
                .font: Self.font,
                .paragraphStyle: Self.paragraph,
                .foregroundColor: header ? NSColor.secondaryLabelColor : NSColor.labelColor,
            ],
        )
        for run in source.styles[row] ?? [] {
            value.addAttribute(.foregroundColor, value: Self.palette[run.tone] ?? .labelColor, range: run.range)
        }
        for cut in source.wraps(row, columns: columns).reversed() {
            value.mutableString.insert("\n  ", at: cut)
        }
        line = value
        setAccessibilityElement(true)
        setAccessibilityRole(.staticText)
        setAccessibilityLabel([number, mark?.prefix ?? "", text].joined(separator: " "))
        needsDisplay = true
    }

    override func draw(_ dirtyRect: NSRect) {
        let prefix = mark?.prefix ?? ""
        let accent: NSColor = prefix == "+" ? .systemGreen : .systemRed
        if !prefix.isEmpty {
            accent.withAlphaComponent(0.12).setFill()
            dirtyRect.fill()
            accent.setFill()
            NSRect(x: 0, y: 0, width: 2, height: bounds.height).fill()
        } else if mark != nil, mark?.before == nil {
            NSColor.quaternaryLabelColor.withAlphaComponent(0.08).setFill()
            dirtyRect.fill()
        }
        let label: [NSAttributedString.Key: Any] = [.font: Self.numbers, .foregroundColor: NSColor.secondaryLabelColor]
        func draw(_ string: String, end: CGFloat) {
            guard !string.isEmpty else { return }
            let x = end - CGFloat(string.utf8.count) * Self.digit
            (string as NSString).draw(at: NSPoint(x: x, y: 3), withAttributes: label)
        }
        if let before = mark?.before {
            draw(String(before), end: digits)
        }
        draw(number, end: mark == nil ? digits : digits * 2)
        if !prefix.isEmpty {
            (prefix as NSString).draw(
                at: NSPoint(x: margin - 14, y: 2),
                withAttributes: [.font: Self.font, .foregroundColor: accent],
            )
        }
        line.draw(
            with: CGRect(x: margin, y: 0, width: max(1, bounds.width - margin - 5), height: bounds.height),
            options: [.usesLineFragmentOrigin, .usesFontLeading],
        )
    }
}
