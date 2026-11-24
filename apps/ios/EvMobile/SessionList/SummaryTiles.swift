import EvKit
import SwiftUI

/// The first thing on the first page: what the sessions across every
/// machine are doing, as four counts. Each is a way in: the one session
/// that needs you opens directly, the rest open the list, where sessions
/// that need you and that run come first.
struct SummaryTiles: View {
    let model: SessionsModel
    /// Opens the list of sessions, or one session.
    let showSessions: () -> Void
    let open: (SessionRef) -> Void
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        // two questions to the calendar for each redraw, not one per row.
        let today = Days().finishedToday(model.rest)
        let needs = tile("Needs You", model.attention.count, "hand.raised.fill", Theme.waiting, to: needsYou)
        let runs = tile("Running", model.running.count, "circle.fill", Theme.running)
        let done = tile("Finished Today", today, "checkmark.circle.fill", Theme.inkDim)
        let all = tile("All", model.sessions.count, "tray.full.fill", Theme.inkDim)
        if typeSize.isAccessibilitySize {
            // one to a row: two across leave no room for a word.
            VStack(spacing: Space.block) { needs; runs; done; all }
        } else {
            Grid(horizontalSpacing: Space.block, verticalSpacing: Space.block) {
                GridRow { needs; runs }
                GridRow { done; all }
            }
        }
    }

    /// With exactly one session waiting, the tile is that session.
    private var needsYou: SessionRef? {
        model.attention.count == 1 ? model.attention[0].ref : nil
    }

    private func tile(
        _ title: String, _ count: Int, _ symbol: String, _ color: Color, to session: SessionRef? = nil
    ) -> some View {
        // buttons, not links: a link in a list brings a chevron and takes
        // its width from the tile.
        Button {
            if let session {
                open(session)
            } else {
                showSessions()
            }
        } label: {
            Tile(title: title, number: count, symbol: symbol, color: color)
        }
        .buttonStyle(.plain)
    }
}

/// One count: its glyph in the colour of its kind, the number large, and
/// what it counts under them. Quiet at zero.
private struct Tile: View {
    let title: String
    let number: Int
    let symbol: String
    let color: Color

    var body: some View {
        VStack(alignment: .leading, spacing: Space.close) {
            HStack(alignment: .firstTextBaseline) {
                Image(systemName: symbol)
                    .font(.title3)
                    .foregroundStyle(number > 0 ? color : Theme.faint)
                Spacer()
                Text("\(number)")
                    .font(.title2.weight(.semibold))
                    .fontDesign(.rounded)
                    .monospacedDigit()
                    .foregroundStyle(number > 0 ? Theme.ink : Theme.faint)
                    .contentTransition(.numericText())
            }
            Text(title)
                .font(.subheadline.weight(.medium))
                .foregroundStyle(Theme.inkDim)
                .lineLimit(1)
                .minimumScaleFactor(0.8)
        }
        .padding(Space.card)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Theme.raised, in: .rect(cornerRadius: Radius.bubble))
        .contentShape(.rect(cornerRadius: Radius.bubble))
        .animation(.snappy, value: number)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(title), \(number)")
        .accessibilityAddTraits(.isButton)
    }
}
