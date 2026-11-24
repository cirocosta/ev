#if DEBUG
    import EvKit
    import SwiftUI

    /// The Jira pages from synthetic tickets: the inbox, a ticket with a
    /// long description and its tree, and a page that failed to load.
    struct JiraGallery: View {
        enum Part {
            case inbox, ticket, retry
        }

        let part: Part
        private static let client = EvClient(endpoint: Endpoint(
            baseURL: URL(string: "http://gallery.test:7448")!,
            token: ""
        ))

        var body: some View {
            switch part {
            case .inbox:
                frame("My tickets") {
                    JiraMine(client: Self.client, model: JiraMineModel { _ in Self.inbox })
                }
            case .ticket:
                frame("A ticket, its description folded, and its tree") {
                    JiraIssuePage(client: Self.client, key: "CHK-12") { _ in Self.story }
                }
            case .retry:
                frame("A page that failed") {
                    JiraMine(client: Self.client, model: Self.failing())
                }
            }
        }

        private func frame(_ name: String, @ViewBuilder _ page: () -> some View) -> some View {
            VStack(alignment: .leading, spacing: Space.tight) {
                Text(name.uppercased())
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(Theme.faint)
                NavigationStack { page() }
                    .frame(height: 560)
                    .clipShape(.rect(cornerRadius: Radius.card))
                    .overlay(RoundedRectangle(cornerRadius: Radius.card).stroke(Theme.border))
            }
        }

        private nonisolated static func item(
            _ key: String,
            _ summary: String,
            _ category: String,
            _ status: String,
            _ type: String
        ) -> Jira.Item {
            let level = type == "Epic" ? 1 : 0
            return Jira.Item(
                key: key, summary: summary, status: .init(name: status, category: category),
                type: .init(name: type, hierarchyLevel: level), priority: "Normal"
            )
        }

        nonisolated static let inbox = Jira.Page(items: [
            item("CHK-12", "Retry a payment when the card network times out", "indeterminate", "In Review", "Story"),
            item("CHK-31", "Receipts show the wrong currency for Canada", "indeterminate", "In Progress", "Bug"),
            item("CHK-40", "Remove the legacy coupon field", "new", "To Do", "Task"),
            item("CHK-41", "Measure checkout latency per region", "new", "To Do", "Task"),
            item("CHK-9", "Checkout reliability", "new", "Open", "Epic"),
            item("CHK-7", "Show saved cards first", "done", "Done", "Story"),
        ])

        static var story: Jira.Issue {
            let paragraphs = (1 ... 8)
                .map {
                    "Paragraph \($0): what the change is, why it matters, and how we will know it worked."
                }
            let description = "## Goal\n\nRetry a payment once when the card network times out.\n\n" +
                paragraphs.joined(separator: "\n\n") + "\n\n## Out of scope\n\n- Refunds\n- Wallets"
            let children = [
                item("CHK-13", "Add a retry budget to the payment client", "done", "Done", "Sub-task"),
                item("CHK-14", "Surface the retry in the order timeline", "new", "To Do", "Sub-task"),
            ]
            let json: [String: Any] = [
                "key": "CHK-12", "summary": "Retry a payment when the card network times out",
                "status": ["name": "In Review", "category": "indeterminate"],
                "type": ["name": "Story", "subtask": false, "hierarchy_level": 0], "priority": "High",
                "parent": ["key": "CHK-9", "summary": "Checkout reliability", "type": ["name": "Epic"]],
                "description": description, "labels": ["payments"],
                "assignee": ["account_id": "a1", "display_name": "Ana Lima"],
                "reporter": ["account_id": "a2", "display_name": "Sam Ortiz"],
                "children": children.map { child in
                    [
                        "key": child.key, "summary": child.summary,
                        "status": ["name": child.status.name, "category": child.status.category],
                        "type": ["name": "Sub-task", "subtask": true, "hierarchy_level": -1], "priority": "Normal",
                    ] as [String: Any]
                },
            ]
            guard let data = try? JSONSerialization.data(withJSONObject: json),
                  let issue = try? Jira.decoder.decode(Jira.Issue.self, from: data)
            else { fatalError("a gallery ticket that does not decode") }
            return issue
        }

        /// A model whose first page loads and whose next page fails.
        @MainActor
        static func failing() -> JiraMineModel {
            let model = JiraMineModel { cursor in
                if cursor == nil {
                    return Jira.Page(items: Array(inbox.items.prefix(3)), cursor: "next")
                }
                throw URLError(.networkConnectionLost)
            }
            Task {
                await model.load()
                await model.more()
            }
            return model
        }
    }
#endif
