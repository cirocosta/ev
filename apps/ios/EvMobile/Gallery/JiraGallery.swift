#if DEBUG
    import EvKit
    import os
    import SwiftUI

    /// The Jira pages from synthetic tickets: the inbox, a ticket with a
    /// long description and its tree, a page that failed to load, and a
    /// refresh that failed: kept with a warning, or taken away when denied.
    struct JiraGallery: View {
        /// Named as the gallery's sections are.
        enum Part: String {
            case inbox = "jira", ticket = "jira-ticket", retry = "jira-retry", stale = "jira-stale"
            case denied = "jira-denied", tree = "jira-tree"
        }

        let part: Part
        var framed = true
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
            case .stale:
                frame("A refresh Jira was too busy for") {
                    JiraMine(client: Self.client, model: Self.refreshed(failing: "jira_busy", status: 503))
                }
            case .denied:
                frame("A refresh Jira refused") {
                    JiraMine(client: Self.client, model: Self.refreshed(failing: "jira_inaccessible", status: 403))
                }
            case .tree:
                frame("A story, its epic, and a sibling") {
                    JiraIssuePage(client: Self.client, key: "CHK-12") { try Self.tree($0) }
                }
            }
        }

        private func frame(_ name: String, @ViewBuilder _ page: () -> some View) -> some View {
            let stack = NavigationStack {
                page().navigationDestination(for: JiraRoute.self) { route in
                    if case let .issue(_, key) = route {
                        JiraIssuePage(client: Self.client, key: key) { key in
                            try part == .tree ? Self.tree(key) : Self.detail(key)
                        }
                    }
                }
            }
            return Group {
                if framed {
                    VStack(alignment: .leading, spacing: Space.tight) {
                        Text(name).font(.footnote).foregroundStyle(Theme.inkDim)
                        stack
                            .frame(height: 560)
                            .clipShape(.rect(cornerRadius: Radius.card))
                            .overlay(RoundedRectangle(cornerRadius: Radius.card).stroke(Theme.border))
                    }
                } else {
                    stack
                }
            }
        }

        private static func detail(_ key: String) throws -> Jira.Issue {
            let story = Self.story
            if key == story.item.key {
                return story
            }
            if let item = story.children.first(where: { $0.key == key }) {
                return try Jira.decoder.decode(Jira.Issue.self, from: JSONEncoder().encode(item))
            }
            if let issue = try? tree(key) {
                return issue
            }
            guard let item = inbox.items.first(where: { $0.key == key }) else {
                throw EvError(status: 404, code: "jira_not_found", message: "no such ticket")
            }
            return try Jira.decoder.decode(Jira.Issue.self, from: JSONEncoder().encode(item))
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
                "url": "https://jira.example.com/browse/CHK-12",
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

        /// The tree a story sits in: CHK-12 under epic CHK-9, whose
        /// stories are CHK-12 and CHK-15.
        nonisolated static func tree(_ key: String) throws -> Jira.Issue {
            let epic: [String: Any] = ["key": "CHK-9", "summary": "Checkout reliability", "type": ["name": "Epic"]]
            func row(_ key: String, _ summary: String) -> [String: Any] {
                [
                    "key": key, "summary": summary, "status": ["name": "To Do", "category": "new"],
                    "type": ["name": "Story", "subtask": false, "hierarchy_level": 0], "priority": "Normal",
                ]
            }
            let json: [String: Any]
            switch key {
            case "CHK-12":
                json = row("CHK-12", "Retry a payment when the card network times out").merging(["parent": epic]) { $1 }
            case "CHK-9":
                json = epic.merging([
                    "status": ["name": "Open", "category": "new"], "priority": "Normal",
                    "type": ["name": "Epic", "subtask": false, "hierarchy_level": 1],
                    "children": [
                        row("CHK-12", "Retry a payment when the card network times out"),
                        row("CHK-15", "Fall back to a second processor"),
                    ],
                ]) { $1 }
            case "CHK-15":
                json = row("CHK-15", "Fall back to a second processor").merging(["parent": epic]) { $1 }
            default:
                throw EvError(status: 404, code: "jira_not_found", message: "no such ticket")
            }
            return try Jira.decoder.decode(Jira.Issue.self, from: JSONSerialization.data(withJSONObject: json))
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

        /// A model that loaded once, then was refused on refresh. Refused
        /// only once armed: the page's own first load may race the
        /// fixture's, and either must succeed.
        @MainActor
        static func refreshed(failing code: String, status: Int) -> JiraMineModel {
            let armed = OSAllocatedUnfairLock(initialState: false)
            let model = JiraMineModel { _ in
                guard armed.withLock({ $0 }) else { return Jira.Page(items: Array(inbox.items.prefix(3))) }
                throw EvError(status: status, code: code, message: code)
            }
            Task {
                await model.load()
                armed.withLock { $0 = true }
                await model.load()
            }
            return model
        }
    }
#endif
