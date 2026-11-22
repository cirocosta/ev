import EvKit
import SwiftUI

/// The line that closes a turn: how it ended and, for a turn that
/// answered, what can be done with the answer. The actions sit under the
/// reply as small icon buttons, where a person looks for them, and the
/// space around the line is what parts one turn from the next.
struct TurnEndRow: View {
    let summary: TurnSummary
    /// The session the turn belongs to, on its server.
    var session: SessionRef?
    /// Hands the answer on; the session's page owns the sheet, since a
    /// row of a lazy feed can go while its sheet is up.
    @Environment(\.forwardAnswer) private var forward

    var body: some View {
        HStack(alignment: .center, spacing: 0) {
            if summary.end.status == "done", let answer = summary.answer {
                CopyButton(title: "Copy answer", text: answer)
                if let forward, let session {
                    GhostButton(title: "Send to another session", symbol: "arrowshape.turn.up.right") {
                        let which = AnswerRef(session: session, turn: summary.end.id)
                        forward(Forwarded(answer: which, text: answer))
                    }
                    .accessibilityIdentifier("forward-answer")
                }
            }
            Spacer(minLength: Space.close)
            outcome
                .font(.meta)
                .foregroundStyle(Theme.inkDim)
                .multilineTextAlignment(.trailing)
        }
        // the buttons are 44 points wide; their glyphs line up with the
        // text above when the row starts that much further left.
        .padding(.leading, -Space.block)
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
    static func duration(_ seconds: Double) -> String {
        let total = Int(seconds.rounded())
        let (h, m, s) = (total / 3600, total / 60 % 60, total % 60)
        if h > 0 {
            return "\(h)h \(m)m"
        }
        return m > 0 ? "\(m)m \(s)s" : "\(s)s"
    }
}
