import SwiftUI

/// The room kept under a held message, as a rule on its own: tested apart
/// from the view that measures.
enum HeldPlace {
    /// The least height of the feed's content that puts the held message
    /// `peek` below the top of a feed `visible` tall. Nothing without a
    /// target, or while the only place measured is another message's: a
    /// place measured for one message never sets the room for the next.
    static func floor(
        target: String?,
        measured: (id: String, y: CGFloat)?,
        visible: CGFloat,
        peek: CGFloat
    ) -> CGFloat {
        guard let target, let measured, measured.id == target, visible > 0 else { return 0 }
        return measured.y + visible - peek
    }

    /// A half-point deadband on the held message's place: a measure `y`
    /// is news when it is the first for `target`, or when it lies half a
    /// point or more from `was`, the last one accepted (not the last one
    /// seen, so creeping moves still add up). The floor is made from the
    /// measure, and a floor that changed by a rounding error moved the
    /// row by another, so an exact comparison chased 5203.222222222221
    /// and ...223 for minutes, the main thread at a full core, and Back
    /// could not draw the page under it (#1839).
    static let deadband: CGFloat = 0.5

    static func remeasured(_ was: (id: String, y: CGFloat)?, target: String, y: CGFloat) -> Bool {
        guard let was, was.id == target else { return true }
        return abs(was.y - y) >= deadband
    }

    /// A drag of the feed has ended, as one that puts the keyboard away
    /// does: the reader moved the feed themselves, and the hold gives up
    /// its room. Kept, that room stays under a short reply as a blank
    /// half screen over the composer (#1774). A scroll the app makes,
    /// such as to the end after a send, is not a release.
    static func releases(from old: ScrollPhase, to new: ScrollPhase) -> Bool {
        new == .idle && (old == .interacting || old == .decelerating)
    }

    /// One hold: the message held, and which send of it. A message sent
    /// again keeps its id, so the generation tells the holds apart.
    struct Ticket: Equatable {
        let id: String
        let generation: Int
    }

    /// The hold a drag starting now belongs to: the one in place when the
    /// reader touched the feed, kept until the drag ends.
    static func grabbed(_ held: Ticket?, from old: ScrollPhase, to new: ScrollPhase, was: Ticket?) -> Ticket? {
        new == .interacting && old != .interacting ? held : was
    }

    /// Whether the end of a drag releases `held`: only the hold the drag
    /// began on. A send made during the drag holds its own message, which
    /// that drag's end must not take away.
    static func releases(_ held: Ticket?, grabbed: Ticket?, from old: ScrollPhase, to new: ScrollPhase) -> Bool {
        guard let held, held == grabbed else { return false }
        return releases(from: old, to: new)
    }
}
