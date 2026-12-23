import EvKit
import SwiftUI

/// What a merge does, before it is sent: the commit, the branch it goes
/// into and the way, which is remembered.
struct MergeFields: View {
    let offer: GitHub.MergeOffer
    @Binding var method: GitHub.MergeMethod

    var body: some View {
        Section {
            Text("Merge #\(String(offer.number)) into \(offer.base)?")
            LabeledContent("Commit") {
                Text(offer.head.prefix(9)).font(.footnote.monospaced())
            }
            .accessibilityValue(offer.head)
            if offer.methods.count > 1 {
                Picker("Method", selection: $method) {
                    ForEach(offer.methods) { Text($0.title).tag($0) }
                }
                .accessibilityIdentifier("merge-method")
            } else {
                LabeledContent("Method", value: method.title)
            }
        } footer: {
            VStack(alignment: .leading, spacing: Space.tight) {
                if let text = offer.standing.text {
                    Label(text, systemImage: offer.standing.symbol).foregroundStyle(offer.standing.color)
                }
                Text("This can’t be undone. A commit pushed since you read it stops the merge.")
            }
        }
        .listRowBackground(Theme.raised)
    }
}

extension GitHub.MergeStanding {
    var color: Color {
        switch self {
        case .ready: Theme.running
        case .held: Theme.failed
        case .checksNotPassed, .unknown: Theme.inkDim
        }
    }

    var symbol: String {
        switch self {
        case .ready: "checkmark.circle"
        case .held: "exclamationmark.triangle"
        case .checksNotPassed, .unknown: "exclamationmark.circle"
        }
    }
}
