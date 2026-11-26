import EvKit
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
    /// The tint of glass that waits for a person.
    static let waitingGlass = waiting.opacity(0.15)
}

/// Type, by role. Body prose sets no font and is the system's body.
extension Font {
    /// A detail heading or setup prompt.
    static let detailTitle = Font.title3.weight(.semibold)
    /// A result in a list of sessions or work items.
    static let summaryTitle = Font.body.weight(.medium)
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

    /// A composer changes its cue and accent without moving the draft.
    static func mode(_ reduced: Bool) -> Animation? {
        reduced ? nil : .smooth(duration: 0.18)
    }
}

enum Measure {
    /// The widest a column of reading may be: about ninety characters of
    /// body text. A phone is narrower and never meets it; a window on a
    /// Mac or an iPad is wider, and lines that run its whole width are
    /// hard to follow from one to the next.
    static let reading: CGFloat = 720
}

extension View {
    /// Keeps a column of reading to `Measure.reading`, centred in whatever
    /// room there is.
    func readingWidth() -> some View {
        frame(maxWidth: Measure.reading).frame(maxWidth: .infinity)
    }

    /// Lines up a reading sheet's text and its pinned action.
    func readingSheetColumn() -> some View {
        frame(maxWidth: Measure.reading, alignment: .leading)
            .frame(maxWidth: .infinity)
            .padding(.horizontal, Space.passage)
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

/// Copy, in a sheet's toolbar. Each tap copies again and is felt again;
/// "Copied" stands for a moment and then gives the word back, so the
/// button never ends up saying what is no longer news.
struct CopyToolbarButton: View {
    let text: () -> String
    @State private var taps = 0
    @State private var copied = false

    var body: some View {
        Button(copied ? "Copied" : "Copy", systemImage: copied ? "checkmark" : "doc.on.doc") {
            UIPasteboard.general.string = text()
            taps += 1
        }
        .contentTransition(.symbolEffect(.replace))
        .sensoryFeedback(.success, trigger: taps)
        .task(id: taps) {
            guard taps > 0 else { return }
            copied = true
            try? await Task.sleep(for: .seconds(1.6))
            if !Task.isCancelled {
                copied = false
            }
        }
    }
}

/// The small text button that opens the whole of something shown in
/// part: a long message, a long output, a long block of code. One look
/// and one wording for all three. It does not say how many lines there
/// are: counting them reads the whole of a long text for each drawing.
struct ShowAllButton: View {
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Text("Show All").hitTarget()
        }
        .font(.meta.weight(.medium))
        .buttonStyle(.borderless)
        .tint(Theme.inkDim)
    }
}

/// A small icon button that sits under or beside what it acts on, quiet
/// until looked for: copy, hand on. The glyph follows the text size, and
/// the button takes the 44 points a finger needs for itself, so two of
/// them side by side never share a target.
struct GhostButton: View {
    let title: String
    let symbol: String
    let action: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.footnote.weight(.medium))
                .contentTransition(reduceMotion ? .identity : .symbolEffect(.replace))
                .frame(minWidth: 44, minHeight: 44)
                .contentShape(.rect)
        }
        .buttonStyle(.borderless)
        .tint(Theme.inkDim)
        .accessibilityLabel(title)
    }
}

/// Copies text and says so for a moment: the glyph turns to a check mark
/// and back, with a tap of haptics. Each tap counts: a second one soon
/// after is felt too, and keeps the check mark its full time.
struct CopyButton: View {
    /// What it copies, in words: "Copy answer".
    let title: String
    let text: String
    /// Goes up with every tap; nonzero while the check mark shows.
    @State private var taps = 0
    @State private var copied = false

    var body: some View {
        GhostButton(title: copied ? "Copied" : title, symbol: copied ? "checkmark" : "doc.on.doc") {
            UIPasteboard.general.string = text
            taps += 1
            copied = true
        }
        .sensoryFeedback(.success, trigger: taps)
        // one reset for the newest tap: an earlier tap's is cancelled.
        .task(id: taps) {
            guard taps > 0, await (try? Task.sleep(for: .seconds(1.6))) != nil else { return }
            copied = false
        }
    }
}

extension View {
    /// The raw text behind an error, for whoever needs it: VoiceOver reads
    /// it as a hint, before `hint`, and a long press copies it with the
    /// sentence. The page shows only the sentence, which says what to do.
    func errorDetail(_ text: ErrorText?, hint: String? = nil) -> some View {
        accessibilityHint([text?.detail, hint].compactMap(\.self).joined(separator: ". "))
            .contextMenu {
                if let text, let detail = text.detail {
                    Button("Copy Details", systemImage: "doc.on.doc") {
                        UIPasteboard.general.string = "\(text.summary)\n\(detail)"
                    }
                }
            }
    }

    /// The app's paper under a list or a form, in place of the system's
    /// grouped gray: every page and sheet sits on the same ground.
    func paper() -> some View {
        scrollContentBackground(.hidden).background(Theme.background.ignoresSafeArea())
    }
}

/// Lays views out in centered lines, starting another when one is full.
struct Flow: Layout {
    var spacing: CGFloat = 8
    /// Between lines; views with a touch region of their own need less.
    var lineSpacing: CGFloat = 8

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache _: inout ()) -> CGSize {
        let lines = lines(of: subviews, in: proposal.width ?? .infinity)
        let width = lines.map(\.width).max() ?? 0
        let height = lines.reduce(0) { $0 + $1.height } + lineSpacing * CGFloat(max(0, lines.count - 1))
        return CGSize(width: proposal.width.map { min($0, max(width, 0)) } ?? width, height: height)
    }

    func placeSubviews(in bounds: CGRect, proposal _: ProposedViewSize, subviews: Subviews, cache _: inout ()) {
        var y = bounds.minY
        for line in lines(of: subviews, in: bounds.width) {
            var x = bounds.midX - line.width / 2
            for (index, size) in line.items {
                subviews[index].place(
                    at: CGPoint(x: x, y: y + (line.height - size.height) / 2), proposal: ProposedViewSize(size)
                )
                x += size.width + spacing
            }
            y += line.height + lineSpacing
        }
    }

    private struct Line {
        var items: [(Int, CGSize)] = []
        var width: CGFloat = 0
        var height: CGFloat = 0
    }

    private func lines(of subviews: Subviews, in width: CGFloat) -> [Line] {
        var lines = [Line()]
        for index in subviews.indices {
            let view = subviews[index]
            let ideal = view.sizeThatFits(.unspecified)
            let size = ideal.width > width
                ? view.sizeThatFits(ProposedViewSize(width: width, height: nil))
                : ideal
            let grown = lines[lines.count - 1].width + (lines[lines.count - 1].items.isEmpty ? 0 : spacing) + size.width
            if grown > width, !lines[lines.count - 1].items.isEmpty {
                lines.append(Line())
            }
            var line = lines[lines.count - 1]
            line.width += (line.items.isEmpty ? 0 : spacing) + size.width
            line.height = max(line.height, size.height)
            line.items.append((index, size))
            lines[lines.count - 1] = line
        }
        return lines
    }
}

/// For the audit's own test only, with `EV_AUDIT_BROKEN` set: controls
/// that are plainly wrong, which the audit has to report. One on the
/// page, away from the bar; one in the bar, a button of the app's beside
/// the system's title.
struct BrokenControls: ViewModifier {
    func body(content: Content) -> some View {
        if ProcessInfo.processInfo.environment["EV_AUDIT_BROKEN"] != nil {
            content
                .overlay(alignment: .top) {
                    Button {} label: { Image(systemName: "circle").frame(width: 12, height: 12) }
                        .padding(.top, 120)
                }
                .toolbar {
                    ToolbarItem(placement: .topBarLeading) {
                        Button {} label: { Color.clear.frame(width: 12, height: 12) }
                            .accessibilityLabel("")
                    }
                }
        } else {
            content
        }
    }
}
