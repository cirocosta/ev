import EvKit
import SwiftUI

enum ToolResultContent: Sendable {
    case goal(Goal?)
    case session(machine: String, model: String?, children: Int?)
    case structured(JSONValue)

    nonisolated static func isStructured(_ text: String) -> Bool {
        let first = text.utf8.first { ![0x20, 0x09, 0x0A, 0x0D].contains($0) }
        return first == 0x7B || first == 0x5B
    }

    nonisolated init?(tool: String, result: String) {
        guard let value = try? JSONDecoder().decode(JSONValue.self, from: Data(result.utf8)) else { return nil }
        switch tool {
        case "get_goal", "update_goal":
            if value["goal"] == .null || value["goal"]?["status"]?.string == "cleared" {
                self = .goal(nil)
            } else if let record = value["goal"], let goal = Self.goal(record) {
                self = .goal(goal)
            } else {
                self = .structured(value)
            }
        case "session_self":
            guard let machine = value["session"]?["machine"]?.string, !machine.isEmpty else {
                self = .structured(value)
                return
            }
            let children: Int? = if case let .number(count)? = value["active_children"] {
                Int(exactly: count)
            } else {
                nil
            }
            self = .session(machine: machine, model: value["model"]?.string, children: children)
        default:
            self = .structured(value)
        }
    }

    var replacesArguments: Bool {
        if case .goal = self {
            return true
        }
        return false
    }

    private nonisolated static func goal(_ record: JSONValue) -> Goal? {
        guard let objective = record["objective"]?.string, !objective.isEmpty else { return nil }
        var goal = Goal(plan: objective)
        switch record["status"]?.string {
        case "working", "auditing": goal.status = .working
        case "complete", "verified": goal.status = .done
        case "paused": goal.status = .paused
        case "blocked": goal.status = .blocked
        case "budget_limited": goal.status = .spent
        default: return nil
        }
        let reason = record["reason"]?.string ?? ""
        goal.reason = reason.isEmpty ? record["milestone"]?.string ?? "" : reason
        return goal
    }
}

struct ToolResultSummary: View {
    let content: ToolResultContent

    var body: some View {
        VStack(alignment: .leading, spacing: Space.tight) {
            switch content {
            case let .goal(goal?):
                fact(status(goal.status), icon: GoalBar.symbol(goal.status), tint: GoalBar.tint(goal.status))
                Text(GoalBar.title(of: String(goal.objective.prefix(600))))
                    .font(.aside.weight(.medium))
                    .foregroundStyle(Theme.ink)
                    .lineLimit(3)
                if !goal.reason.isEmpty {
                    Text(String(goal.reason.prefix(600))).lineLimit(4)
                }
            case .goal(nil):
                fact("No active goal", icon: "flag")
            case let .session(machine, model, children):
                fact(machine, icon: "desktopcomputer")
                if let model, !model.isEmpty {
                    Text(model).lineLimit(2)
                }
                if let children {
                    Text(children == 0 ? "No active subagents" : "\(children) active subagents")
                }
            case let .structured(value):
                if let fields = StructuredFields(value, rawItem: "Raw Result") {
                    fields
                } else {
                    Text("No fields")
                }
            }
        }
        .font(.footnote)
        .foregroundStyle(Theme.inkDim)
        .frame(maxWidth: .infinity, alignment: .leading)
        .textSelection(.enabled)
    }

    private func fact(_ title: String, icon: String, tint: Color = Theme.inkDim) -> some View {
        Label {
            Text(title).foregroundStyle(Theme.ink)
        } icon: {
            Image(systemName: icon).foregroundStyle(tint)
        }
        .font(.footnote.weight(.semibold))
    }

    private func status(_ status: Goal.Status) -> String {
        switch status {
        case .working: "Working"
        case .done: "Done"
        case .paused: "Paused"
        case .blocked: "Blocked"
        case .spent: "Out of budget"
        }
    }
}
