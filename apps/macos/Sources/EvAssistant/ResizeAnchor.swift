import Foundation

/// Where the reader was before reflow pushed that position out of reach.
/// A reply can make it reachable again. Only use it when the viewport
/// returns to or crosses the original size on the affected axis.
struct ResizeAnchor {
    var position: (row: Int, offset: CGFloat)
    let before: CGSize
    let after: CGSize

    func returns(from old: CGSize, to new: CGSize) -> Bool {
        func crosses(_ prior: CGFloat, _ current: CGFloat, _ start: CGFloat, _ end: CGFloat) -> Bool {
            if end > start {
                return prior > start && current <= start
            }
            return end < start && prior < start && current >= start
        }
        return crosses(old.width, new.width, before.width, after.width)
            || crosses(old.height, new.height, before.height, after.height)
    }

    func applying(_ edits: Timeline.Edits) -> Self? {
        if edits.removed.contains(position.row), edits.added.isEmpty {
            return nil
        }
        var copy = self
        copy.position.row = edits.position(of: position.row)
        return copy
    }
}
