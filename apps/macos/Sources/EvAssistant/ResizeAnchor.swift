import Foundation

/// Where the reader was before reflow pushed that position out of reach.
struct ResizeAnchor {
    typealias Position = (row: Int, offset: CGFloat)

    var position: Position
    let before: CGSize
    let after: CGSize
    var held: Position?

    /// A reply can grow below a clamped reader. Keep the visible line
    /// through unrelated resizes, even if they hit the end again.
    func hold(from old: CGSize, to new: CGSize) -> Position? {
        guard let held else { return nil }
        func crosses(_ prior: CGFloat, _ current: CGFloat, _ start: CGFloat, _ end: CGFloat) -> Bool {
            if end > start {
                return prior > start && current <= start
            }
            return end < start && prior < start && current >= start
        }
        if crosses(old.width, new.width, before.width, after.width)
            || crosses(old.height, new.height, before.height, after.height)
        {
            return nil
        }
        return held
    }

    func applying(_ edits: Timeline.Edits) -> Self? {
        if edits.added.isEmpty,
           edits.removed.contains(position.row) || held.map({ edits.removed.contains($0.row) }) == true
        {
            return nil
        }
        var copy = self
        copy.position.row = edits.position(of: position.row)
        if let held {
            copy.held?.row = edits.position(of: held.row)
        }
        return copy
    }
}
