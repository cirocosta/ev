import EvKit
import SwiftUI

/// The session's goal, above the composer: what it works toward, how it
/// stands, and the three things to do about it. One quiet line; the feed
/// has the work itself.
struct GoalBar: View {
    let goal: Goal
    let incarnation: String
    let model: SessionModel
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.openGoal) private var openGoal

    var body: some View {
        let title = Self.title(of: goal.objective)
        let standing = Self.standing(goal, step: step)
        let (head, caption) = Self.lines(goal, title: title, standing: standing)
        HStack(spacing: Space.close) {
            // the words open the goal whole: a bar has room for a line of
            // it, and for the turn it is on, but not for what a turn is.
            Button {
                openGoal?(goal)
            } label: {
                HStack(spacing: Space.close) {
                    Image(systemName: Self.symbol(goal.status))
                        .font(.footnote.weight(.semibold))
                        .foregroundStyle(Self.tint(goal.status))
                        .contentTransition(reduceMotion ? .identity : .symbolEffect(.replace))
                        .frame(width: 20)
                    VStack(alignment: .leading, spacing: Space.hair) {
                        Text(head)
                            .font(.subheadline.weight(.medium))
                            .lineLimit(1)
                            .truncationMode(.tail)
                        if let caption {
                            Text(caption)
                                .font(.meta)
                                .foregroundStyle(Theme.inkDim)
                                .lineLimit(2)
                                .contentTransition(.opacity)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    // room above and below the words: with a reason of two lines
                    // they are taller than the menu beside them, and without this
                    // they ran to the bar's edges. one line fits beside it.
                    .padding(.vertical, caption == nil ? Space.hair : Space.block)
                }
                .contentShape(.rect)
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Goal: \(Self.accessibilityTitle(title)). \(standing)")
            .accessibilityHint("Shows the goal")
            Menu {
                switch goal.status {
                case .working:
                    Button("Pause Goal", systemImage: "pause") { model.requestGoalAction(
                        .pause,
                        for: goal,
                        incarnation: incarnation
                    ) }
                case .paused, .blocked:
                    Button("Resume Goal", systemImage: "play") { model.requestGoalAction(
                        .resume,
                        for: goal,
                        incarnation: incarnation
                    ) }
                case .done, .spent:
                    EmptyView()
                }
                Button(goal.status == .done ? "Dismiss" : "Clear Goal", systemImage: "xmark", role: .destructive) {
                    model.requestGoalAction(.clear, for: goal, incarnation: incarnation)
                }
            } label: {
                Image(systemName: "ellipsis")
                    .font(.footnote.weight(.semibold))
                    .foregroundStyle(Theme.inkDim)
                    .frame(width: 44, height: 44)
                    .contentShape(.rect)
            }
            .accessibilityLabel("Goal actions")
        }
        .padding(.leading, Space.card)
        .padding(.trailing, Space.tight)
        .glassEffect(.regular, in: .rect(cornerRadius: Radius.panel))
        .accessibilityElement(children: .contain)
        // a soft tap as the work reaches a milestone.
        .sensoryFeedback(.success, trigger: goal.milestones)
        .animation(Motion.toggle(reduceMotion), value: goal.status)
    }

    nonisolated static func symbol(_ status: Goal.Status) -> String {
        switch status {
        case .working: "flag"
        case .done: "flag.checkered"
        case .paused: "pause.circle"
        case .spent: "hourglass"
        case .blocked: "exclamationmark.circle"
        }
    }

    static func tint(_ status: Goal.Status) -> Color {
        switch status {
        case .working: Theme.goalMode
        // reached: the green of work going well, not the gray of
        // something switched off.
        case .done: Theme.running
        case .paused, .blocked, .spent: Theme.waiting
        }
    }

    /// The objective in a line: its first line of words, without the
    /// marks of a plan's heading.
    nonisolated static func title(of objective: String) -> String {
        let decoration = CharacterSet(charactersIn: "#*_` \t")
        var remaining = objective[...]
        while !remaining.isEmpty {
            let end = remaining.firstIndex(where: \.isNewline) ?? remaining.endIndex
            let title = remaining[..<end].trimmingCharacters(in: decoration)
            if !title.isEmpty {
                return title
            }
            guard end != remaining.endIndex else { break }
            remaining = remaining[remaining.index(after: end)...]
        }
        return objective
    }

    /// VoiceOver reads the whole label, regardless of the visible line limit.
    nonisolated static func accessibilityTitle(_ title: String) -> String {
        let preview = title.prefix(81)
        guard preview.count > 80 else { return String(preview) }
        return String(preview.dropLast()).trimmingCharacters(in: .whitespacesAndNewlines) + "…"
    }

    /// The bar's line and the caption under it. A goal that is done
    /// takes one line: its work is over, and the bar should not keep
    /// the room of one at work above the composer. Its reason is in the
    /// goal it opens.
    nonisolated static func lines(_ goal: Goal, title: String, standing: String) -> (String, String?) {
        goal.status == .done ? ("Done · \(title)", nil) : (title, standing)
    }

    /// The step of the session's plan that is being worked on.
    private var step: String? {
        model.state.checklist?.current?.text
    }

    /// How the goal stands, in a line: the step it is on while it works,
    /// and why it stopped when it did. Not the turn it is on: the turns a
    /// goal may take are a limit, not a distance to its end.
    nonisolated static func standing(_ goal: Goal, step: String? = nil) -> String {
        let why = goal.reason.trimmingCharacters(in: .whitespacesAndNewlines)
        switch goal.status {
        case .working:
            // what it last reached says most; then the step it is on.
            if goal.milestones > 0 {
                return "\(GoalSheet.reached(goal.milestones)) · \(goal.milestone)"
            }
            if let step, !step.isEmpty {
                return "Working · \(step)"
            }
            return why.isEmpty ? "Working toward it" : "Working toward it · \(why)"
        case .done: return why.isEmpty ? "Done" : "Done · \(why)"
        case .paused: return why.isEmpty ? "Paused" : "Paused · \(why)"
        case .blocked: return why.isEmpty ? "Blocked" : "Blocked · \(why)"
        case .spent: return why.isEmpty ? "Out of budget" : "Out of budget · \(why)"
        }
    }
}

/// A milestone where it was reached, in the feed: the flag of the goal,
/// and what the working model said it achieved.
struct MilestoneRow: View {
    let text: String

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: Space.close) {
            Image(systemName: "flag.fill")
                .font(.footnote.weight(.semibold))
                .foregroundStyle(Theme.goalMode)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: Space.hair) {
                Text("Milestone")
                    .font(.eyebrow)
                    .foregroundStyle(Theme.inkDim)
                Text(inlineMarkdown(text))
                    .font(.aside)
                    .foregroundStyle(Theme.ink)
                    .textSelection(.enabled)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .combine)
    }
}
