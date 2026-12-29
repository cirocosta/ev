import Foundation

/// Where the reader was before reflow pushed that position out of reach.
struct ResizeAnchor {
    var position: (row: Int, offset: CGFloat)
    let before: CGSize
    let after: CGSize

    /// Follow the edge back on each step of a live drag. If a reply
    /// has grown below us, wait for the affected dimension to return
    /// to or cross its original size.
    func shouldRestore(from old: CGSize, to new: CGSize, gap: CGFloat) -> Bool {
        if abs(gap) <= 0.5 {
            return true
        }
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
