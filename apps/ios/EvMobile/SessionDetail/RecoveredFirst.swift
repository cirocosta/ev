import SwiftUI

/// A session's first message that an earlier launch kept and never sent
/// (#1566), offered above the composer: the person sends it or lets it
/// go. It stays on disk until one of those.
struct RecoveredFirst: View {
    let model: SessionModel

    var body: some View {
        if let input = model.recovered {
            HStack(alignment: .firstTextBaseline, spacing: Space.block) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Not sent")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(Theme.inkDim)
                    Text(input.text)
                        .font(.callout)
                        .foregroundStyle(Theme.ink)
                        .lineLimit(3)
                }
                Spacer(minLength: 0)
                Button("Discard") { Task { await model.discardRecovered() } }
                    .accessibilityIdentifier("recovered-discard")
                Button("Send") { model.sendRecovered() }
                    .fontWeight(.semibold)
                    .accessibilityIdentifier("recovered-send")
            }
            .padding(Space.block)
            .background(Theme.raised, in: .rect(cornerRadius: 14))
            .padding(.horizontal, Space.block)
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("recovered-first")
        }
    }
}
