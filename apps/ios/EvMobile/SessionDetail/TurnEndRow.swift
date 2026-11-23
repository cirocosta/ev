import EvKit
import SwiftUI

/// The line that closes a turn that did not end well: stopped, or failed
/// and why. A turn that ended well has no line; see `FeedLine.stamp`.
struct TurnEndRow: View {
    let summary: TurnSummary
    /// The session the turn belongs to, on its server.
    var session: SessionRef?
    /// Asks for the failed turn again; set only on the failure a session
    /// stopped at, where trying again is the next thing to do.
    var retry: (() -> Void)?

    var body: some View {
        HStack(alignment: .center, spacing: 0) {
            Spacer(minLength: Space.close)
            VStack(alignment: .trailing, spacing: Space.close) {
                outcome
                    .font(.meta)
                    .foregroundStyle(Theme.inkDim)
                    .multilineTextAlignment(.trailing)
                if let retry, summary.end.status == "error" {
                    Button("Try Again", action: retry)
                        .font(.meta.weight(.semibold))
                        .foregroundStyle(.tint)
                        // a full finger's target that takes no more room.
                        .padding(.vertical, 14)
                        .padding(.leading, Space.item)
                        .contentShape(.rect)
                        .padding(.vertical, -14)
                }
            }
        }
        // found by tests as the end of this turn.
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("turn-end-\(summary.end.id)")
    }

    @ViewBuilder
    private var outcome: some View {
        switch summary.end.status {
        case "error":
            Label(
                summary.end.error.isEmpty ? "Turn failed" : summary.end.error,
                systemImage: "exclamationmark.triangle.fill"
            )
            .foregroundStyle(Theme.failed)
            .lineLimit(3)
        case "interrupted":
            Label("Stopped", systemImage: "stop.circle")
        default:
            Text(done)
        }
    }

    /// What a person asks of a finished turn: how long, and what changed.
    private var done: String {
        var parts = [summary.seconds.map { "Worked for \(Self.duration($0))" } ?? "Done"]
        switch summary.editedFiles {
        case 0: break
        case 1: parts.append("edited 1 file")
        default: parts.append("edited \(summary.editedFiles) files")
        }
        return parts.joined(separator: " · ")
    }

    /// "45s", "2m 13s", or "1h 4m": short enough for one line.
    nonisolated static func duration(_ seconds: Double) -> String {
        let total = Int(seconds.rounded())
        let (h, m, s) = (total / 3600, total / 60 % 60, total % 60)
        if h > 0 {
            return "\(h)h \(m)m"
        }
        return m > 0 ? "\(m)m \(s)s" : "\(s)s"
    }
}
