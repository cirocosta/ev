import EvKit
import SwiftUI

/// The session's goal, above the composer: what it works toward, how it
/// stands, and the three things to do about it. One quiet line; the feed
/// has the work itself.
struct GoalBar: View {
    let goal: Goal
    let model: SessionModel
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        HStack(spacing: Space.close) {
            Image(systemName: symbol)
                .font(.footnote.weight(.semibold))
                .foregroundStyle(tint)
                .contentTransition(reduceMotion ? .identity : .symbolEffect(.replace))
                .frame(width: 20)
            VStack(alignment: .leading, spacing: Space.hair) {
                Text(Self.title(of: goal.objective))
                    .font(.subheadline.weight(.medium))
                    .lineLimit(1)
                    .truncationMode(.tail)
                Text(Self.standing(goal))
                    .font(.meta)
                    .foregroundStyle(Theme.inkDim)
                    .lineLimit(2)
                    .contentTransition(.opacity)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            // room above and below the words: with a reason of two lines
            // they are taller than the menu beside them, and without this
            // they ran to the bar's edges.
            .padding(.vertical, Space.block)
            Menu {
                switch goal.status {
                case .working:
                    Button("Pause Goal", systemImage: "pause") { act(.pauseGoal) }
                case .paused, .blocked:
                    Button("Resume Goal", systemImage: "play") { act(.resumeGoal) }
                case .done, .spent:
                    EmptyView()
                }
                Button(goal.status == .done ? "Dismiss" : "Clear Goal", systemImage: "xmark", role: .destructive) {
                    act(.clearGoal)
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
        .accessibilityLabel("Goal: \(Self.title(of: goal.objective)). \(Self.standing(goal))")
        .animation(Motion.toggle(reduceMotion), value: goal.status)
    }

    private func act(_ command: Command) {
        Task { await model.goal(command) }
    }

    private var symbol: String {
        switch goal.status {
        case .working: "flag"
        case .done: "flag.checkered"
        case .paused: "pause.circle"
        case .spent: "hourglass"
        case .blocked: "exclamationmark.circle"
        }
    }

    private var tint: Color {
        switch goal.status {
        case .working: .accentColor
        case .done: Theme.inkDim
        case .paused, .blocked, .spent: Theme.waiting
        }
    }

    /// The objective in a line: its first line of words, without the
    /// marks of a plan's heading.
    nonisolated static func title(of objective: String) -> String {
        let first = objective.split(whereSeparator: \.isNewline)
            .map { $0.trimmingCharacters(in: CharacterSet(charactersIn: "#*_` \t")) }
            .first { !$0.isEmpty }
        return first ?? objective
    }

    /// How the goal stands, in a line: the turn it is on while it works,
    /// and why it stopped when it did.
    nonisolated static func standing(_ goal: Goal) -> String {
        let why = goal.reason.trimmingCharacters(in: .whitespacesAndNewlines)
        switch goal.status {
        case .working:
            let turn = "Working toward it · turn \(min(goal.used + 1, goal.budget)) of \(goal.budget)"
            return why.isEmpty ? turn : "\(turn) · \(why)"
        case .done: return why.isEmpty ? "Done" : "Done · \(why)"
        case .paused: return why.isEmpty ? "Paused" : "Paused · \(why)"
        case .blocked: return why.isEmpty ? "Blocked" : "Blocked · \(why)"
        case .spent: return why.isEmpty ? "Out of budget" : "Out of budget · \(why)"
        }
    }
}
