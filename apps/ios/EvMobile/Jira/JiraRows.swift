import EvKit
import SwiftUI

/// Where the Jira pages go: a machine's list of the person's tickets, and
/// one ticket on that machine.
enum JiraRoute: Hashable {
    case mine(URL)
    case issue(URL, String)
}

extension Jira.Kind {
    /// The symbol and tint a ticket of this type shows, as Jira colours
    /// its types: epics purple, stories green, bugs red, the rest blue.
    var symbol: (name: String, tint: Color) {
        let name = name.lowercased()
        if (hierarchyLevel ?? 0) >= 1 || name == "epic" {
            return ("bolt.fill", .purple)
        }
        if subtask || (hierarchyLevel ?? 0) < 0 {
            return ("square.on.square", .blue)
        }
        switch name {
        case "story": return ("bookmark.fill", .green)
        case "bug": return ("ladybug.fill", .red)
        default: return ("checkmark.square.fill", .blue)
        }
    }
}

extension Jira.Status {
    /// The status category's colour: gray to do, blue in progress, green done.
    var tint: Color {
        switch category {
        case "done": .green
        case "indeterminate": .blue
        default: .gray
        }
    }

    /// A section's title for a status category.
    static func title(of category: String) -> String {
        switch category {
        case "indeterminate": "In Progress"
        case "new": "To Do"
        case "done": "Done"
        default: category.capitalized
        }
    }
}

/// A ticket's type, as a small tinted symbol.
struct JiraTypeIcon: View {
    let kind: Jira.Kind?
    var body: some View {
        let symbol = kind?.symbol ?? ("checkmark.square.fill", .blue)
        Image(systemName: symbol.name)
            .font(.footnote.weight(.semibold))
            .foregroundStyle(symbol.tint)
            .frame(width: 20)
            .accessibilityLabel(kind?.name ?? "Ticket")
    }
}

/// A status as a tinted capsule.
struct JiraStatusChip: View {
    let status: Jira.Status
    var body: some View {
        Text(status.name)
            .font(.caption.weight(.semibold))
            .foregroundStyle(status.tint)
            .padding(.horizontal, Space.close)
            .padding(.vertical, Space.hair)
            .background(status.tint.opacity(0.14), in: .capsule)
    }
}

/// One ticket in a list: its type, key and summary; its status when the
/// list is not already grouped by it.
struct JiraRow: View {
    let item: Jira.Item
    var showsStatus = false

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: Space.close) {
            JiraTypeIcon(kind: item.type)
            VStack(alignment: .leading, spacing: Space.tight) {
                Text(item.summary)
                    .font(.body)
                    .foregroundStyle(Theme.ink)
                    .lineLimit(3)
                HStack(spacing: Space.close) {
                    Text(item.key)
                        .font(.caption.monospaced())
                        .foregroundStyle(Theme.inkDim)
                    if let priority = item.priority {
                        Text(priority)
                            .font(.caption)
                            .foregroundStyle(Theme.faint)
                    }
                    if showsStatus {
                        Spacer(minLength: 0)
                        JiraStatusChip(status: item.status)
                    }
                }
            }
        }
        .padding(.vertical, Space.hair)
        .accessibilityElement(children: .combine)
    }
}
