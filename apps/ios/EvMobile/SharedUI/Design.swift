import SwiftUI

// The app's design system: the few numbers and roles every screen draws
// from. A view names what it is (a panel, a card, an aside) and gets its
// shape here, so a change of mind is made once.

/// Distances, on one scale. The feed's rhythm between rows of different
/// kinds is built on it in `FeedLines.swift`.
enum Space {
    /// Between a glyph and its label's second line; hairline gaps.
    static let hair: CGFloat = 2
    /// Between lines of one small block: a title and its caption.
    static let tight: CGFloat = 4
    /// Between the items of a list.
    static let item: CGFloat = 6
    /// Between an icon and its text; between parts of one control.
    static let close: CGFloat = 8
    /// Between the blocks of an answer, and inside a card.
    static let block: CGFloat = 12
    /// The page's side inset, and around a card that asks for something.
    static let card: CGFloat = 16
    /// Around a message and the end of a turn: a new passage.
    static let passage: CGFloat = 24
}

/// Corner radii, by what is rounded.
enum Radius {
    /// Glass panels of the bottom bar, the composer among them.
    static let panel: CGFloat = 22
    /// A message's bubble.
    static let bubble: CGFloat = 20
    /// Cards inside the feed and sheets: code, output, questions.
    static let card: CGFloat = 12
}

extension Theme {
    /// The wash behind something that waits for a person.
    static let waitingWash = waiting.opacity(0.12)
    /// The tint of glass that waits for a person.
    static let waitingGlass = waiting.opacity(0.15)
}

/// Type, by role. Body prose sets no font and is the system's body.
extension Font {
    /// A quiet line about what the session does or did: its status, a
    /// summary of tool calls, a notice. One size, so steps share a shape.
    static let aside = Font.subheadline
    /// Small print attached to something: under a bubble, on a turn's end.
    static let meta = Font.caption
    /// A label above a block: "Question", a code block's language.
    static let eyebrow = Font.caption.weight(.semibold)
}

/// Motion, by what moves. Each is nil for someone who asked the system to
/// reduce motion, so a call site cannot forget.
enum Motion {
    /// Something arrives or leaves: a row, a panel of the bottom bar.
    static func arrive(_ reduced: Bool) -> Animation? {
        reduced ? nil : .smooth(duration: 0.22)
    }

    /// Something a finger opened or closed: a group of steps, a control.
    static func toggle(_ reduced: Bool) -> Animation? {
        reduced ? nil : .snappy(duration: 0.25)
    }
}
