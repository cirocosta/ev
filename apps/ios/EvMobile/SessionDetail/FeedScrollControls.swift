import SwiftUI

/// Whether the feed is near its end, with the heights that decided it.
/// The heights are part of the value on purpose. As a session opens, its
/// content is measured in steps, and "near" alone went true, false, true
/// within them: the false was delivered and the true after it was not, so
/// the way to the end stayed on screen over a feed that was at its end.
/// A value that also changes with each step is delivered at the last one.
struct EndReach: Equatable {
    /// How far short of the end the reader may stop and still follow
    /// along: about two lines, so the way back shows once the newest text
    /// is out of sight.
    static let slack: CGFloat = 60

    var near: Bool
    var content: CGFloat
    var visible: CGFloat
    var under: CGFloat

    /// `visible` is the scroll view's visible rect, and `under` its bottom
    /// content inset: the composer and, when it is up, the keyboard. the
    /// visible rect runs on under both, so without taking it off, rows
    /// hidden behind the keyboard counted as seen and the way to the end
    /// never showed (#1774 qa).
    nonisolated init(visible: CGRect, content: CGFloat, under: CGFloat) {
        near = Self.near(shownTo: visible.maxY - under, content: content)
        self.content = content
        self.visible = visible.height
        self.under = under
    }

    /// Whether what shows, down to `shownTo` in the content, reaches
    /// within `slack` of the content's end.
    nonisolated static func near(shownTo: CGFloat, content: CGFloat) -> Bool {
        shownTo >= content - slack
    }
}

/// Reports where a message sits in the feed, when it is the one held. On
/// every message row, so that a row keeps its identity whether or not it
/// is held; and what is measured includes whether it is, so a row that
/// becomes the held one without moving still reports.
struct AnchorMark: ViewModifier {
    static let space = "feed"
    let held: Bool
    let at: (CGFloat) -> Void

    /// A row's measured place in the feed's stack, or nil when it cannot
    /// be one: it lies outside the stack. A row is inside the stack it is
    /// a row of. (A stack that is not found gives no place either.)
    ///
    /// On a phone, right after the first message of a new session, a row
    /// was measured thousands of points down a stack a few lines tall,
    /// while the page was still arriving. The room kept under the message
    /// is made from this number, so the room grew, the next measurement
    /// was as wild, and the two chased each other for minutes with the
    /// app frozen. A number that cannot be true is not acted on.
    nonisolated static func place(_ y: CGFloat, inStackOf height: CGFloat) -> CGFloat? {
        y >= -1 && y <= height ? y : nil
    }

    func body(content: Content) -> some View {
        content
            .onGeometryChange(for: CGFloat?.self) { row in
                guard held, let stack = row.bounds(of: .named(Self.space)) else { return nil }
                return Self.place(row.frame(in: .named(Self.space)).minY, inStackOf: stack.height)
            } action: { y in
                if let y {
                    at(y)
                }
            }
    }
}

/// Returns to the end of the feed. It is always in the hierarchy and only
/// fades: inserting a glass button builds its effect on the spot, which
/// dropped frames the first time a feed was scrolled away from its end.
struct ScrollToEnd: View {
    let hidden: Bool
    let action: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Button("Scroll to the end", systemImage: "arrow.down", action: action)
            .labelStyle(.iconOnly)
            .font(.body.weight(.semibold))
            .buttonStyle(.glass)
            .buttonBorderShape(.circle)
            .controlSize(.large)
            .padding(16)
            .opacity(hidden ? 0 : 1)
            .scaleEffect(hidden && !reduceMotion ? 0.6 : 1)
            .allowsHitTesting(!hidden)
            .accessibilityHidden(hidden)
            .animation(.smooth, value: hidden)
    }
}
