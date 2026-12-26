import EvKit
import SwiftUI

struct SessionRow: View {
    let session: SessionInfo
    /// With several servers, the row says which machine runs it.
    var showsMachine = false
    /// A session at work or waiting: its title carries more weight.
    var prominent = false
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        // at accessibility sizes the time goes under the title, as in Mail,
        // rather than squeeze the title to a few characters a line.
        let stacked = typeSize.isAccessibilitySize
        let line = stacked
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 2))
            : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: 8))
        // as a message in Mail: who, when, and a line or two of what was
        // said; under them, quieter, where it runs. the mark of a session
        // at work or waiting stands before its title, and a session at
        // rest has none and no gap for one.
        HStack(alignment: .firstTextBaseline, spacing: Space.close) {
            if session.glyph != "idle", session.glyph != "closed" {
                StatusGlyph(status: session.glyph)
            }
            VStack(alignment: .leading, spacing: Space.tight) {
                line {
                    Text(session.displayTitle)
                        .font(prominent ? .headline : .summaryTitle)
                        .foregroundStyle(Theme.ink)
                        .lineLimit(stacked ? nil : 2)
                    if !stacked {
                        Spacer(minLength: Space.close)
                    }
                    if let date = session.updatedDate {
                        Text(Self.when(date))
                            .font(.footnote)
                            // read to tell sessions apart: quiet, not faint.
                            .foregroundStyle(Theme.inkDim)
                            .monospacedDigit()
                    }
                }
                // reserve both lines at large sizes so live text does not
                // move the other session rows.
                if session.isAtWork {
                    Text(detail ?? "Working")
                        .font(.subheadline)
                        .foregroundStyle(Theme.inkDim)
                        .lineLimit(stacked ? 2 : 1, reservesSpace: true)
                        .contentTransition(.opacity)
                } else if let preview = detail ?? session.said.map({ String(inlineMarkdown($0).characters) }) {
                    // what it needs, why it stopped, or what it did.
                    Text(preview)
                        .font(.subheadline)
                        .foregroundStyle(session.setback == nil ? Theme.inkDim : Theme.failed)
                        .lineLimit(2)
                }
                line {
                    // a goal still to be reached: the session is not done
                    // with what it was set to do, whatever its last turn.
                    if let standing = Self.goal(session.goal) {
                        Label(standing, systemImage: "flag")
                            .labelStyle(.titleAndIcon)
                        // a separator is decoration: it may be faint.
                        if !stacked {
                            Text("·").foregroundStyle(Theme.faint)
                        }
                    }
                    Text(place)
                        .lineLimit(stacked ? 2 : 1)
                        .truncationMode(.middle)
                }
                .font(.footnote)
                .foregroundStyle(Theme.inkDim)
            }
        }
    }

    /// A goal that still stands, in a word; nil for none, and for one that
    /// is done or was cleared.
    nonisolated static func goal(_ status: String) -> String? {
        switch status {
        case "working", "auditing": "Goal"
        case "paused": "Goal paused"
        case "blocked": "Goal blocked"
        case "budget_limited": "Goal out of budget"
        default: nil
        }
    }

    private var place: String {
        showsMachine && !session.machine.isEmpty ? "\(session.machine) · \(session.place)" : session.place
    }

    /// The time for today, as Mail shows it; the day otherwise.
    static func when(_ date: Date) -> String {
        if Calendar.current.isDateInToday(date) {
            return date.formatted(date: .omitted, time: .shortened)
        }
        if Calendar.current.isDateInYesterday(date) {
            return "Yesterday"
        }
        return date.formatted(.dateTime.month(.abbreviated).day())
    }

    private var detail: String? {
        session.detail
    }
}

extension SessionInfo {
    /// What a row says a session waits for, does, or stopped on.
    var detail: String? {
        let session = self
        if let a = session.approval {
            return "Wants to \(a.tool): \(a.effect)"
        }
        if let q = session.question?.questions.first {
            // as plain words: a row has no room for the marks of Markdown,
            // and a session with more questions says how many.
            let asked = String(inlineMarkdown(q.question).characters)
            let more = (session.question?.questions.count ?? 1) - 1
            return "Asks: \(asked)" + (more > 0 ? " (and \(more) more)" : "")
        }
        if session.questionWaits, let waiting = session.waitingQuestion {
            let more = waiting.count - 1
            return "Asks: \(Self.plain(waiting.text))" + (more > 0 ? " (and \(more) more)" : "")
        }
        if session.planReady {
            return "Plan ready for review"
        }
        if session.status == "running", !session.activity.isEmpty {
            return session.activity.sentenceCased
        }
        // at rest without having finished: the row says why, so it does
        // not pass for a session that is done.
        // in plain words, as a question is: a reason is written in
        // Markdown, and its marks have no place in a row.
        switch session.setback {
        case let .failed(why): return why.isEmpty ? "Failed" : "Failed: \(Self.plain(why))"
        case let .blocked(why): return why.isEmpty ? "Blocked" : "Blocked: \(Self.plain(why))"
        case let .setupFailed(why):
            return why.isEmpty ? "Last setup attempt failed" : "Last setup attempt failed: \(Self.plain(why))"
        case nil: return nil
        }
    }

    private static func plain(_ text: String) -> String {
        String(inlineMarkdown(text).characters)
    }
}

extension SessionInfo {
    /// What a peek says of a session at rest: why it failed, else the
    /// server's account of where it stands.
    var said: String? {
        guard status == "idle" else { return nil }
        if case let .failed(why) = setback, !why.isEmpty {
            return why
        }
        guard let label else { return nil }
        // the briefing when there is one; else the longer account.
        let stands = label.briefing.isEmpty ? label.summary : label.briefing
        guard !stands.isEmpty else { return nil }
        return label.next.isEmpty ? stands : stands + " " + label.next
    }

    /// The status a row's glyph shows: a plan that waits for review and a
    /// setback of a session at rest each have a mark of their own.
    var glyph: String {
        if questionWaits, status == "idle" || status == "running" {
            return "question"
        }
        if planReady {
            return "plan"
        }
        return switch setback {
        case .failed: "failed"
        case .blocked: "blocked"
        case .setupFailed: "setup-failed"
        case nil: status
        }
    }
}

/// The long-press preview: what the session waits for, or what it does.
struct SessionPeek: View {
    let session: SessionInfo

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                StatusGlyph(status: session.glyph)
                Text(session.displayTitle)
                    .font(.headline)
                    .lineLimit(2)
            }
            if let approval = session.approval {
                Text("Wants to use \(approval.tool)")
                    .font(.subheadline.weight(.medium))
                Text(approval.effect)
                    .font(.callout.monospaced())
                    .foregroundStyle(Theme.inkDim)
                    .lineLimit(6)
            } else if let question = session.question {
                ForEach(Array(question.questions.enumerated()), id: \.offset) { _, query in
                    Text(inlineMarkdown(query.question))
                        .font(.subheadline.weight(.medium))
                    if !query.hint.isEmpty {
                        Text(query.hint).font(.footnote).foregroundStyle(Theme.inkDim)
                    }
                }
            } else if session.planReady {
                Text("Plan ready for review")
                    .font(.subheadline.weight(.medium))
            } else if let said = session.said {
                // where it stands, in the server's words.
                Text(inlineMarkdown(said))
                    .font(.subheadline)
                    .foregroundStyle(Theme.inkDim)
                    .lineLimit(8)
            } else {
                Text(
                    session.status == "running" && !session.activity.isEmpty
                        ? session.activity.sentenceCased : session.place
                )
                .font(.subheadline)
                .foregroundStyle(Theme.inkDim)
            }
        }
        .padding(16)
        // a width to aim for, not a fixed one: large text may take more
        // lines, and a narrow screen less room.
        .frame(idealWidth: 320, alignment: .leading)
        .fixedSize(horizontal: false, vertical: true)
    }
}
