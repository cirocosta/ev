import AssistantKit
import Foundation

/// Only saving a position refreshes its age. SwiftUI can read the same
/// position on every reply delta. Keep reads constant time and move keys
/// only when switching between the few dozen places in a window.
struct ReadingHistory<Key: Hashable, Place> {
    private let limit: Int
    private var places: [Key: Place] = [:]
    private var order: [Key] = []

    init(limit: Int) {
        self.limit = limit
    }

    subscript(key: Key) -> Place? {
        get { places[key] }
        set {
            order.removeAll { $0 == key }
            places[key] = newValue
            guard newValue != nil else { return }
            order.append(key)
            if order.count > limit {
                places.removeValue(forKey: order.removeFirst())
            }
        }
    }

    mutating func clear() {
        places.removeAll()
        order.removeAll()
    }
}

/// A small, window-local history. Never retain pages, transcripts or views.
@MainActor final class ReadingPositions {
    struct Anchor {
        let index: Int
        let key: ChatRow.Key?
        let line: String?
        let offset: CGFloat
    }

    struct Place {
        let lineage: String
        let anchor: Anchor?
        let disclosure: ActivityOutline.Disclosure

        @MainActor func position(in timeline: Timeline) -> ResizeAnchor.Position? {
            guard let anchor else { return nil }
            if anchor.index < 0 {
                return (0, anchor.offset)
            }
            let row = timeline.start + timeline.outline.position(anchor.index, line: anchor.line)
            return (row, anchor.offset)
        }
    }

    private var saved = ReadingHistory<Target, Place>(limit: 20)

    func clear() {
        saved.clear()
    }

    subscript(view: Conversation) -> Place? {
        guard let place = saved[view.target], place.lineage == view.lineage else { return nil }
        // Replay can reconstruct an activity group or replace a live reply.
        // Never apply an offset to an unrelated block in a changed history.
        if let anchor = place.anchor, let key = anchor.key,
           !view.rows.indices.contains(anchor.index) || view.rows[anchor.index].id != key
        {
            return nil
        }
        return place
    }

    func save(_ timeline: Timeline, at position: ResizeAnchor.Position?) {
        let view = timeline.view
        var anchor: Anchor?
        if let position {
            let entry = timeline.outline.locate(position.row - timeline.start)
            if entry.index < 0 || view.rows.indices.contains(entry.index) {
                let key = entry.index < 0 ? nil : view.rows[entry.index].id
                anchor = Anchor(index: entry.index, key: key, line: entry.line?.id, offset: position.offset)
            }
        }
        let disclosure = timeline.outline.disclosure
        saved[view.target] = anchor == nil && disclosure.empty
            ? nil : Place(lineage: view.lineage, anchor: anchor, disclosure: disclosure)
    }
}
