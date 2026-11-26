import EvKit
import SwiftUI

/// Where the Jira pages go: a machine's list of the person's tickets, and
/// one ticket on that machine.
enum JiraRoute: Hashable {
    case mine(URL)
    case issue(URL, String)
}

extension Jira.Status {
    /// The status category's color, shared with session state.
    var tint: Color {
        switch category {
        case "done": Theme.running
        case "indeterminate": Theme.goalMode
        default: Theme.inkDim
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

/// A status as a tinted capsule.
struct JiraStatusChip: View {
    let status: Jira.Status
    var body: some View {
        WorkItemStatus(title: status.name, tint: status.tint)
    }
}

/// One ticket in a list: its type, key and summary; its status when the
/// list is not already grouped by it.
struct JiraRow: View {
    let item: Jira.Item
    var showsStatus = false

    var body: some View {
        WorkItemRow(title: item.summary, metadata: metadata) {
            if showsStatus {
                JiraStatusChip(status: item.status)
            }
        }
    }

    private var metadata: String {
        [item.key, item.type.name, item.displayPriority].compactMap(\.self).joined(separator: " · ")
    }
}

extension Jira.Item {
    var displayPriority: String? {
        guard let priority, !priority.isEmpty, priority.caseInsensitiveCompare("Normal") != .orderedSame
        else { return nil }
        return priority
    }
}
