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

extension View {
    /// Grows what a tap reaches to 44 points without growing the layout:
    /// the feed keeps its tight rhythm and small controls stay reachable.
    /// It goes on a button's label, which is what the button hit-tests.
    func hitTarget(_ alignment: Alignment = .center) -> some View {
        background(alignment: alignment) {
            Color.clear
                .frame(minWidth: 44, minHeight: 44)
                .contentShape(.rect)
        }
    }
}

/// A small icon button that sits under or beside what it acts on, quiet
/// until looked for: copy, hand on. The glyph follows the text size.
struct GhostButton: View {
    let title: String
    let symbol: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.footnote.weight(.medium))
                .hitTarget()
        }
        .buttonStyle(.borderless)
        .tint(.secondary)
        .accessibilityLabel(title)
    }
}

/// Copies text and says so for a moment: the glyph turns to a check mark
/// and back, with a tap of haptics, so a second copy reads as one too.
struct CopyButton: View {
    /// What it copies, in words: "Copy answer".
    let title: String
    let text: String
    @State private var copied = false

    var body: some View {
        GhostButton(title: copied ? "Copied" : title, symbol: copied ? "checkmark" : "doc.on.doc") {
            UIPasteboard.general.string = text
            copied = true
            Task {
                try? await Task.sleep(for: .seconds(1.6))
                copied = false
            }
        }
        .contentTransition(.symbolEffect(.replace))
        .sensoryFeedback(.success, trigger: copied) { _, now in now }
    }
}
