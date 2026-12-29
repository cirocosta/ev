import AppKit
import AssistantKit

/// AppKit drops rows as they leave the viewport. Keep a few recent
/// text views for a change of direction, without measuring extra rows.
@MainActor struct RecentRows {
    private struct Entry {
        let row: Int
        let content: ChatRow
        let cell: NSView
    }

    private let limit = 12
    private var entries: [Entry] = []
    private var nearby = 0 ..< 0

    mutating func trim(to rows: ClosedRange<Int>) {
        let band = (rows.lowerBound - limit) ..< (rows.upperBound + limit + 1)
        guard nearby != band else { return }
        nearby = band
        entries.removeAll { !band.contains($0.row) }
    }

    mutating func discard(from row: Int) {
        entries.removeAll { $0.row >= row }
    }

    mutating func keep(_ cell: NSView, row: Int, in source: Timeline) {
        guard nearby.contains(row), let content = source.prose(at: row) else { return }
        if entries.count == limit {
            entries.removeFirst()
        }
        entries.append(Entry(row: row, content: content, cell: cell))
    }

    mutating func take(_ row: Int, in source: Timeline) -> NSView? {
        guard let index = entries.firstIndex(where: { $0.row == row }) else { return nil }
        let entry = entries.remove(at: index)
        return entry.content === source.prose(at: row) ? entry.cell : nil
    }
}

private extension Timeline {
    /// Only saved prose. Other rows can own images, scroll views,
    /// controls or a live reply.
    func prose(at row: Int) -> ChatRow? {
        let index = outline.locate(row - start).index
        guard view.rows.indices.contains(index) else { return nil }
        let item = view.rows[index]
        switch item.block {
        case .heading, .paragraph, .quote, .rule: return item
        case let .list(items) where items.count <= 8: return item
        default: return nil
        }
    }
}
