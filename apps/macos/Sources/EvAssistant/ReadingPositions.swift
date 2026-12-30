import AssistantKit
import Foundation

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

    private var saved: [Target: Place] = [:]
    private var order: [Target] = []

    func clear() {
        saved.removeAll()
        order.removeAll()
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
        let target = view.target
        saved.removeValue(forKey: target)
        order.removeAll { $0 == target }
        var anchor: Anchor?
        if let position {
            let entry = timeline.outline.locate(position.row - timeline.start)
            if entry.index < 0 || view.rows.indices.contains(entry.index) {
                let key = entry.index < 0 ? nil : view.rows[entry.index].id
                anchor = Anchor(index: entry.index, key: key, line: entry.line?.id, offset: position.offset)
            }
        }
        let disclosure = timeline.outline.disclosure
        guard anchor != nil || !disclosure.empty else { return }
        saved[target] = Place(lineage: view.lineage, anchor: anchor, disclosure: disclosure)
        order.append(target)
        if order.count > 20 {
            saved.removeValue(forKey: order.removeFirst())
        }
    }
}
