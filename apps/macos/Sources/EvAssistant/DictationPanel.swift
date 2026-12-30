import AppKit

struct DictationPlacement {
    let frame: CGRect
    let compact: Bool

    /// Accessibility uses the top left of the primary display. AppKit uses
    /// its bottom left, even when other screens extend above or below it.
    init(caret: CGRect?, height: CGFloat, displays: [CGRect], fallback: CGRect) {
        if let caret, caret.height > 0, caret.height.isFinite {
            let point = CGPoint(x: caret.minX, y: height - caret.midY)
            if let screen = displays.first(where: { $0.contains(point) }) {
                let room = screen.insetBy(dx: 8, dy: 8)
                let width = min(room.width, 354)
                let x = min(max(point.x - 10, room.minX), room.maxX - width)
                let below = height - caret.maxY - 8 - 44
                let y = below >= room.minY ? below : height - caret.minY + 8
                if width >= 180, y + 44 <= room.maxY {
                    frame = CGRect(x: x, y: y, width: width, height: 44)
                    compact = false
                    return
                }
            }
        }
        frame = CGRect(x: fallback.midX - 47, y: fallback.minY + 16, width: 94, height: 36)
        compact = true
    }
}
