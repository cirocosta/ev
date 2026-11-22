import EvKit
import SwiftUI

/// The line that closes a turn: how it ended, and its answer to take along.
struct TurnEndRow: View {
    let summary: TurnSummary
    /// The session the turn belongs to, on its server.
    var session: SessionRef?
    /// Hands the answer on; the session's page owns the sheet, since a
    /// row of a lazy feed can go while its sheet is up.
    @Environment(\.forwardAnswer) private var forward

    var body: some View {
        HStack(spacing: 6) {
            Rectangle().fill(.quaternary).frame(height: 1)
            Group {
                switch summary.end.status {
                case "error":
                    Label(
                        summary.end.error.isEmpty ? "Turn failed" : summary.end.error,
                        systemImage: "exclamationmark.triangle.fill"
                    )
                    .foregroundStyle(Theme.failed)
                case "interrupted":
                    Label("Stopped", systemImage: "stop.circle")
                        .fixedSize()
                default:
                    // short enough to keep whole; the rules give way.
                    if let answer = summary.answer {
                        // the end of a turn is where its answer is taken
                        // from: copied, or handed to another session.
                        Menu {
                            Button("Copy Answer", systemImage: "doc.on.doc") {
                                UIPasteboard.general.string = answer
                            }
                            if let forward, let session {
                                Button("Send to Session…", systemImage: "arrowshape.turn.up.right") {
                                    let which = AnswerRef(session: session, turn: summary.end.id)
                                    forward(Forwarded(answer: which, text: answer))
                                }
                            }
                        } label: {
                            HStack(spacing: 4) {
                                Text(done)
                                Image(systemName: "ellipsis")
                                    .imageScale(.small)
                                    .accessibilityHidden(true)
                            }
                            .fixedSize()
                            // a finger needs more than a caption's height.
                            .frame(minHeight: 32)
                            .contentShape(.rect)
                        }
                        .tint(.secondary)
                        .accessibilityIdentifier("turn-end-\(summary.end.id)")
                        .accessibilityHint("Copy the answer or send it to another session")
                    } else {
                        Text(done)
                            .fixedSize()
                    }
                }
            }
            .font(.caption2)
            .foregroundStyle(.secondary)
            .lineLimit(2)
            .fixedSize(horizontal: false, vertical: true)
            Rectangle().fill(.quaternary).frame(height: 1)
        }
        .padding(.vertical, 4)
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
