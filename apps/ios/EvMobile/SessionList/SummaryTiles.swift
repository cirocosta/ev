import SwiftUI

/// One way into the session history, with work that needs attention above it.
struct SessionsSummary: View {
    let model: SessionsModel
    let showSessions: () -> Void
    let open: (SessionRef) -> Void
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        let sessions = model.sessions
        // an assistant that waits or works counts too, though its row is apart.
        let all = sessions + model.assistantSessions.values
        let needs = all.count(where: \.needsAttention)
        let running = all.count(where: \.isAtWork)
        Section("Sessions") {
            if needs > 0 {
                Button {
                    let attention = all.filter(\.needsAttention)
                    if attention.count == 1, let ref = attention.first?.ref {
                        open(ref)
                    } else {
                        showSessions()
                    }
                } label: {
                    count("Needs You", needs, symbol: "hand.raised.fill", tint: Theme.waiting)
                }
                .foregroundStyle(Theme.ink)
                .workItemInsets(top: Space.close, bottom: Space.close)
            }

            Button(action: showSessions) {
                HStack(spacing: Space.close) {
                    count("All Sessions", model.sessions.count, symbol: "tray.full", tint: Theme.inkDim)
                    Image(systemName: "chevron.forward")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(Theme.faint)
                        .accessibilityHidden(true)
                }
                .contentShape(.rect)
            }
            .foregroundStyle(Theme.ink)
            .workItemInsets(top: Space.close, bottom: Space.close)

            let layout = typeSize.isAccessibilitySize
                ? AnyLayout(VStackLayout(alignment: .leading, spacing: Space.close))
                : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: Space.block))
            layout {
                count(
                    "Running",
                    running,
                    symbol: "circle.fill",
                    tint: running == 0 ? Theme.inkDim : Theme.running
                )
                count(
                    "Finished Today",
                    Days().finishedRestingToday(sessions),
                    symbol: "checkmark.circle",
                    tint: Theme.inkDim
                )
            }
            .font(.footnote)
            .foregroundStyle(Theme.inkDim)
            .workItemInsets(top: Space.close, bottom: Space.close)
        }
        .listRowBackground(Color.clear)
    }

    private func count(_ title: String, _ number: Int, symbol: String, tint: Color) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: Space.close) {
            Label {
                Text(title)
            } icon: {
                Image(systemName: symbol).foregroundStyle(tint)
            }
            Spacer(minLength: 0)
            Text(number.formatted())
                .monospacedDigit()
                .foregroundStyle(Theme.inkDim)
                .contentTransition(.numericText())
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(title)
        .accessibilityValue(number.formatted())
    }
}
