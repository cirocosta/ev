import EvKit
import EvVoice
import SwiftUI

/// What a room says that the rows do not have yet, at the end of the
/// feed: the person's words as they say them, then the voice's lines, the
/// last growing as it is said. A finished line stays after its room ends,
/// until its own row shows.
struct VoiceTail: View {
    let model: SessionModel
    let live: LiveVoice

    var body: some View {
        let before = model.lines.last.map(Space.kind(of:))
        // what the person said comes before what the voice answered.
        let said = LiveVoice.speaking(tail: model.spoken, said: live.said, named: model.settledCaption)
        let lines = LiveVoice.arriving(live.said, tail: model.spoken, named: model.settledCaption)
        ForEach(said, id: \.key) { line in
            SpokenRow(line: SpokenItem(mine: true, text: line.text))
                .padding(.top, Space.between(line.key == said.first?.key ? before : .prose, .prose))
                .transition(.opacity)
        }
        ForEach(lines, id: \.id) { line in
            SpokenRow(line: SpokenItem(mine: false, text: line.text))
                .padding(.top, Space.between(line.id == lines.first?.id && said.isEmpty ? before : .prose, .prose))
                .transition(.opacity)
        }
        if let warning = model.spoken.warning {
            HStack {
                Label(warning.rawValue, systemImage: "exclamationmark.circle")
                    .frame(maxWidth: .infinity, alignment: .leading)
                Button("Dismiss", systemImage: "xmark", action: model.dismissCaptionWarning)
                    .labelStyle(.iconOnly).hitTarget().buttonStyle(.plain)
            }
            .font(.meta).foregroundStyle(Theme.inkDim)
            .padding(.top, Space.block)
        }
    }
}
