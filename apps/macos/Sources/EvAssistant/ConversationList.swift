import AssistantKit
import struct EvKit.SessionLabel
import Foundation

/// A missing key and a value literally spelled "No project" have different
/// identities. SessionLabel also preserves byte-exact Unicode equality.
struct ConversationGroup: Hashable, Sendable {
    let key: String
    let label: SessionLabel?

    init(_ key: String, value: String? = nil) {
        self.key = key
        label = value.map { SessionLabel(key: key, value: $0) }
    }

    init(_ pair: SessionLabel) {
        key = pair.key
        label = pair
    }

    var name: String {
        label?.value ?? "No \(key)"
    }

    func contains(_ item: ConversationItem) -> Bool {
        item.label(key) == label
    }

    func replacement(for item: ConversationItem) -> [SessionLabel]? {
        guard item.canEditLabels, !contains(item) else { return nil }
        let labels = item.target.replacing(key, with: label?.value)
        return labels.count <= SessionLabel.sessionLimit ? labels : nil
    }
}

extension ConversationItem {
    func group(by key: String) -> ConversationGroup {
        ConversationGroup(key, value: label(key)?.value)
    }

    var symbol: String {
        if needsReply {
            return "questionmark.bubble"
        }
        if chapter?.status == "running" {
            return "circle.dashed"
        }
        return id.isSession ? "apple.terminal" : "bubble.left"
    }

    var activity: String? {
        if archived {
            return "Archived"
        }
        if needsReply {
            return "Needs reply"
        }
        switch chapter?.status {
        case "running": return "Running"
        case "provisioning": return "Preparing"
        default: return nil
        }
    }

    func age(at now: Date = .now) -> String {
        guard let updated else { return "" }
        let minutes = max(0, Int(now.timeIntervalSince(updated) / 60))
        if minutes < 1 {
            return "Now"
        }
        if minutes < 60 {
            return "\(minutes)m"
        }
        if minutes < 24 * 60 {
            return "\(minutes / 60)h"
        }
        return "\(minutes / 1440)d"
    }
}

/// Name fragments can be combined with exact key=value filters. Quotes
/// keep spaces in a term. A bare key= finds every value for that key.
struct ConversationSearch: Sendable {
    private var text: [String] = []
    private var fields: [SessionLabel] = []

    init(_ query: String) {
        var quoted = false
        var key: String?
        var token = ""
        var rest = query.unicodeScalars[...]
        while let scalar = rest.popFirst() {
            if scalar == "\\", let next = rest.first, next == "\"" || next == "\\" {
                token.unicodeScalars.append(rest.removeFirst())
            } else if scalar == "\"" {
                quoted.toggle()
            } else if !quoted, scalar == "=", key == nil, !token.isEmpty {
                key = token
                token = ""
            } else if !quoted, scalar.properties.isWhitespace {
                add(token, key: key)
                key = nil
                token.removeAll(keepingCapacity: true)
            } else {
                token.unicodeScalars.append(scalar)
            }
        }
        add(token, key: key)
    }

    private mutating func add(_ token: String, key: String?) {
        if let key {
            fields.append(SessionLabel(key: key, value: token))
        } else if !token.isEmpty {
            text.append(token)
        }
    }

    var empty: Bool {
        text.isEmpty && fields.isEmpty
    }

    func matches(_ item: ConversationItem) -> Bool {
        for field in fields {
            guard let pair = item.label(field.key), field.value.isEmpty || pair == field else { return false }
        }
        return text.allSatisfy { word in
            item.name.localizedStandardContains(word)
                || item.detail.localizedStandardContains(word)
                || item.id == .primary && "ev".localizedStandardContains(word)
                || item.activity?.localizedStandardContains(word) == true
                || item.labels
                .contains { $0.key.localizedStandardContains(word) || $0.value.localizedStandardContains(word) }
        }
    }
}

struct SidebarFilter: Equatable, Sendable {
    var key = "project"
    var text = ""
    var archived = false
    var collapsed = Set<ConversationGroup>()
    var emptyGroups = Set<SessionLabel>()

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.key == rhs.key && lhs.archived == rhs.archived && lhs.text.utf8.elementsEqual(rhs.text.utf8)
            && lhs.collapsed == rhs.collapsed && lhs.emptyGroups == rhs.emptyGroups
    }

    func groups(in catalog: Catalog) -> [ConversationGroup] {
        var values = catalog.values[key] ?? []
        if !emptyGroups.isEmpty {
            values = Array(Set(values).union(emptyGroups.filter { $0.key == key })).sorted()
        }
        return [ConversationGroup(key)] + values.map(ConversationGroup.init)
    }

    func keys(in catalog: Catalog?) -> [String] {
        var keys = Set(catalog?.values.keys.map(\.self) ?? [])
        keys.formUnion(emptyGroups.map(\.key))
        keys.formUnion(["area", "team", key])
        keys.remove("project")
        return ["project"] + keys.sorted()
    }
}

struct SidebarRow: Equatable, Sendable {
    let group: ConversationGroup
    let item: ConversationItem?
    var count = 0
    var collapsed = false
    var badge: String?

    var id: ConversationID? {
        item?.id
    }

    var height: CGFloat {
        id?.isSession == true || badge != nil ? 38 : 29
    }
}

/// Preserve catalog order within a group. Hold indices into the
/// active or archived slice until we know which groups are open.
struct ConversationList: Sendable {
    var rows: [SidebarRow] = []
    var positions: [ConversationID: Int] = [:]
    var headings: [ConversationGroup: Int] = [:]

    init() {}

    init(_ catalog: Catalog, filter: SidebarFilter) {
        let query = ConversationSearch(filter.text)
        let items = catalog.items(archived: filter.archived)
        var groups: [SessionLabel?: [Int]] = [:]
        if !filter.archived, query.empty {
            groups[nil] = []
            for label in filter.emptyGroups where label.key == filter.key {
                groups[label] = []
            }
        }
        for index in items.indices {
            if index.isMultiple(of: 256), Task.isCancelled {
                return
            }
            let item = items[index]
            if query.matches(item) {
                groups[item.label(filter.key), default: []].append(index)
            }
        }
        headings.reserveCapacity(groups.count)
        if query.empty, filter.collapsed.isEmpty {
            rows.reserveCapacity(groups.count + items.count)
            positions.reserveCapacity(items.count)
        }

        func append(_ label: SessionLabel?) {
            guard let indices = groups[label] else { return }
            let group = ConversationGroup(filter.key, value: label?.value)
            let collapsed = filter.collapsed.contains(group) && query.empty
            headings[group] = rows.count
            rows.append(SidebarRow(group: group, item: nil, count: indices.count, collapsed: collapsed))
            guard !collapsed else { return }
            for index in indices {
                let item = items[index]
                var row = SidebarRow(group: group, item: item)
                if case let .named(id) = item.id, catalog.duplicateNames.contains(item.name) {
                    row.badge = String(id.prefix(8))
                }
                positions[item.id] = rows.count
                rows.append(row)
            }
        }
        // Reuse catalog order when it costs at most two lookups per
        // matching group. A new, empty group can be absent from it.
        let known = catalog.values[filter.key] ?? []
        let labels = filter.emptyGroups.isEmpty && known.count <= 2 * groups.count
            ? known : groups.keys.compactMap(\.self).sorted()
        append(nil)
        for label in labels {
            append(label)
        }
    }

    @concurrent static func prepare(_ catalog: Catalog, filter: SidebarFilter) async -> Self {
        Self(catalog, filter: filter)
    }
}
