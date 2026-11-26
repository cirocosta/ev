import EvKit
import SwiftUI

/// What the turn is doing now: the text streaming in, or the activity.
struct LiveTail: View {
    let model: SessionModel
    @Environment(\.accessibilityReduceMotion) fileprivate var reduceMotion
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        let t = model.state
        // spaced as the row that takes its place will be, so nothing moves
        // when a streamed answer becomes its rows.
        // a message on its way is what the tail follows, when there is one.
        let before = model.outgoing.contains { $0.failure == nil } ? .message : model.lines.last.map(Space.kind(of:))
        if !model.streamedText.isEmpty {
            MarkdownText(source: model.streamedText, streaming: true, stream: model.transcript.streamed.generation)
                .padding(.top, Space.between(before, .prose))
                .transition(.opacity)
            // also while a tool runs: taking the line away for the length of a
            // command and bringing it back moved the whole feed down and up.
        } else if t.isRunning, t.pendingApproval == nil, t.pendingQuestion == nil {
            // the call that runs now, when one does: one line that changes
            // its words in place, not a second line that pushes this one.
            let activity = t.runningTool ?? (t.activity.isEmpty ? "Working" : t.activity.sentenceCased)
            HStack(alignment: .firstTextBaseline, spacing: Space.close) {
                // the dot a running session has in the list, so "at work"
                // looks the same in both places.
                StatusGlyph(status: "running")
                // one line: long words give way in the middle and the time
                // keeps its place, so the line never changes height as the
                // words do. at accessibility sizes the time goes under.
                if typeSize.isAccessibilitySize {
                    VStack(alignment: .leading, spacing: Space.hair) {
                        activityText(activity)
                        elapsed(since: t.startedAt)
                    }
                } else {
                    activityText(activity)
                    elapsed(since: t.startedAt)
                        .fixedSize()
                        .layoutPriority(1)
                }
            }
            .font(.subheadline)
            .accessibilityElement(children: .combine)
            // room of its own: pressed against the composer it read as a
            // caption of the field, not as what the session is doing.
            .padding(.top, Space.between(before, .aside))
            .padding(.bottom, Space.passage)
            .transition(.opacity)
        }
    }
}

private extension LiveTail {
    /// What the session does, in shimmering text. The shimmer dims and
    /// lifts full-strength text, so it starts from primary and rests near
    /// secondary.
    func activityText(_ activity: String) -> some View {
        Text(activity)
            .foregroundStyle(.primary)
            .lineLimit(1)
            .truncationMode(.middle)
            // the words cross-fade as what the session does changes.
            .contentTransition(.opacity)
            .animation(Motion.arrive(reduceMotion), value: activity)
            .shimmering()
    }

    /// How long the turn has run. Only this redraws each second, and it
    /// stays still: quieter than what the session does.
    @ViewBuilder
    func elapsed(since started: Date?) -> some View {
        if let started {
            TimelineView(.periodic(from: .now, by: 1)) { context in
                Text(TurnEndRow.duration(context.date.timeIntervalSince(started)))
                    .monospacedDigit()
                    .foregroundStyle(Theme.inkDim)
            }
        }
    }
}
