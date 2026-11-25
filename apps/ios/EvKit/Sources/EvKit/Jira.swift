import Foundation
import os

/// Jira tickets as the server reads them with its own credential: the
/// person's assigned tickets, and one ticket with its parent and children.
/// Read only.
public enum Jira {
    /// The machine can no longer read Jira for the person: not set up,
    /// set up wrongly, or refused, or the machine itself no longer takes
    /// this phone's token. What was read before is not current any more,
    /// so it is not shown as if it were.
    public static func denies(_ error: EvError) -> Bool {
        error.status == 401 || ["jira_unconfigured", "jira_configuration", "jira_inaccessible"].contains(error.code)
    }

    /// Advertised by a server whose Jira connection is configured.
    public static let capability = "jira-browse-v1"

    public struct Status: Codable, Sendable, Hashable {
        public var name: String
        /// `new`, `indeterminate` or `done`: Jira's three status categories.
        public var category: String

        public init(name: String, category: String) {
            self.name = name
            self.category = category
        }
    }

    public struct Kind: Codable, Sendable, Hashable {
        public var name: String
        public var subtask: Bool
        /// 1 for an epic, 0 for a story or task, -1 for a subtask.
        public var hierarchyLevel: Int?

        public init(name: String, subtask: Bool = false, hierarchyLevel: Int? = nil) {
            self.name = name
            self.subtask = subtask
            self.hierarchyLevel = hierarchyLevel
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            name = try c.decode(String.self, forKey: .name)
            // a parent's type may carry only its name.
            subtask = try c.decodeIfPresent(Bool.self, forKey: .subtask) ?? false
            hierarchyLevel = try c.decodeIfPresent(Int.self, forKey: .hierarchyLevel)
        }

        enum CodingKeys: String, CodingKey {
            case name, subtask
            case hierarchyLevel = "hierarchy_level"
        }
    }

    /// Someone a ticket names, as Jira identifies them.
    public struct Person: Codable, Sendable, Hashable {
        public var accountID: String
        public var displayName: String

        enum CodingKeys: String, CodingKey {
            case accountID = "account_id"
            case displayName = "display_name"
        }
    }

    /// A ticket's parent, as far as a row shows it.
    public struct Parent: Codable, Sendable, Hashable {
        public var key: String
        public var summary: String
        public var type: Kind?
    }

    /// A ticket in a list: what one row shows.
    public struct Item: Codable, Sendable, Hashable, Identifiable {
        public var key: String
        public var summary: String
        public var status: Status
        public var type: Kind
        public var priority: String?
        public var updated: Date?
        public var parent: Parent?
        public var url: URL?

        public var id: String {
            key
        }

        public init(
            key: String, summary: String, status: Status, type: Kind,
            priority: String? = nil, updated: Date? = nil, parent: Parent? = nil, url: URL? = nil
        ) {
            self.key = key
            self.summary = summary
            self.status = status
            self.type = type
            self.priority = priority
            self.updated = updated
            self.parent = parent
            self.url = url
        }
    }

    /// One ticket: its row's fields, its description, and its children.
    public struct Issue: Codable, Sendable, Hashable {
        public var item: Item
        /// Markdown, from Jira's rich text.
        public var description: String?
        public var assignee: Person?
        public var reporter: Person?
        public var labels: [String]
        public var created: Date?
        public var children: [Item]
        /// Jira holds more children than the page brought.
        public var childrenTruncated: Bool

        public init(from decoder: Decoder) throws {
            item = try Item(from: decoder)
            let c = try decoder.container(keyedBy: CodingKeys.self)
            description = try c.decodeIfPresent(String.self, forKey: .description)
            assignee = try c.decodeIfPresent(Person.self, forKey: .assignee)
            reporter = try c.decodeIfPresent(Person.self, forKey: .reporter)
            labels = try c.decodeIfPresent([String].self, forKey: .labels) ?? []
            created = try c.decodeIfPresent(Date.self, forKey: .created)
            children = try c.decodeIfPresent([Item].self, forKey: .children) ?? []
            childrenTruncated = try c.decodeIfPresent(Bool.self, forKey: .childrenTruncated) ?? false
        }

        public func encode(to encoder: Encoder) throws {
            try item.encode(to: encoder)
            var c = encoder.container(keyedBy: CodingKeys.self)
            try c.encodeIfPresent(description, forKey: .description)
            try c.encodeIfPresent(assignee, forKey: .assignee)
            try c.encodeIfPresent(reporter, forKey: .reporter)
            try c.encode(labels, forKey: .labels)
            try c.encodeIfPresent(created, forKey: .created)
            try c.encode(children, forKey: .children)
            try c.encode(childrenTruncated, forKey: .childrenTruncated)
        }

        enum CodingKeys: String, CodingKey {
            case description, assignee, reporter, labels, created, children
            case childrenTruncated = "children_truncated"
        }
    }

    /// One page of the person's tickets, and where the next one starts.
    public struct Page: Codable, Sendable {
        public var items: [Item]
        /// Where the next page starts; nil on the last.
        public var cursor: String?

        public init(items: [Item], cursor: String? = nil) {
            self.items = items
            self.cursor = cursor
        }

        enum CodingKeys: String, CodingKey {
            case items
            case cursor = "next_cursor"
        }
    }

    /// The person's tickets in sections, by status category, in the
    /// order work moves: in progress, to do, then done. Within a section
    /// the order is the server's, most recently updated first.
    public static func sections(_ items: [Item]) -> [(category: String, items: [Item])] {
        let order = ["indeterminate", "new", "done"]
        let grouped = Dictionary(grouping: items, by: \.status.category)
        let known = order.compactMap { c in grouped[c].map { (category: c, items: $0) } }
        let other = grouped.keys.filter { !order.contains($0) }.sorted().map { (category: $0, items: grouped[$0]!) }
        return known + other
    }

    /// The two forms Jira's timestamps come in, with and without
    /// fractional seconds; made once, not for every date decoded (#1506).
    /// A formatter is not documented as safe to share across threads, so
    /// both are only used under one lock.
    private static let formatters = OSAllocatedUnfairLock(uncheckedState: Formatters())

    private struct Formatters {
        let fractional: ISO8601DateFormatter = {
            let f = ISO8601DateFormatter()
            f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
            return f
        }()

        let whole: ISO8601DateFormatter = {
            let f = ISO8601DateFormatter()
            f.formatOptions = [.withInternetDateTime]
            return f
        }()
    }

    /// A Jira timestamp, with or without fractional seconds; nil when it
    /// is neither.
    static func date(_ text: String) -> Date? {
        formatters.withLockUnchecked { $0.fractional.date(from: text) ?? $0.whole.date(from: text) }
    }

    public static let decoder: JSONDecoder = {
        let d = JSONDecoder()
        d.dateDecodingStrategy = .custom { decoder in
            let text = try decoder.singleValueContainer().decode(String.self)
            if let date = date(text) {
                return date
            }
            throw try DecodingError.dataCorruptedError(
                in: decoder.singleValueContainer(), debugDescription: "not a date: \(text)"
            )
        }
        return d
    }()
}

public extension EvClient {
    /// `GET /v1/jira/mine`: a page of the tickets assigned to the person.
    func jiraMine(cursor: String? = nil) async throws -> Jira.Page {
        let query = cursor.map { [URLQueryItem(name: "cursor", value: $0)] } ?? []
        return try await send(request("/v1/jira/mine", query: query), as: Jira.Page.self, decoder: Jira.decoder)
    }

    /// `GET /v1/jira/issues/{key}`: one ticket with its children.
    func jiraIssue(_ key: String) async throws -> Jira.Issue {
        let path = "/v1/jira/issues/\(key.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? key)"
        return try await send(request(path), as: Jira.Issue.self, decoder: Jira.decoder)
    }
}
