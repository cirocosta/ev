import EvKit
import Foundation

struct ProfileCatalog: Decodable, Equatable, Sendable {
    struct Primary: Codable, Equatable, Sendable {
        let revision: String
        let labels: [SessionLabel]
    }

    let primary: Primary?
    let named: [CatalogEntry]
}

/// A drag, menu command or editor holds exactly the revision the person saw.
/// A profile can outlive any one chapter, a session cannot outlive its incarnation.
package struct LabelTarget: Equatable, Sendable {
    enum Revision: Equatable, Sendable {
        case profile(String)
        case session(UInt64)
        case unavailable
    }

    package let id: ConversationID
    package let labels: [SessionLabel]
    let revision: Revision
    let domain: DaemonInfo.Owner

    package func replacing(_ key: String, with value: String?) -> [SessionLabel] {
        var result = labels.filter { $0.key != key }
        if let value {
            result.append(SessionLabel(key: key, value: value))
            result.sort()
        }
        return result
    }
}

package struct ConversationItem: Identifiable, Equatable, Sendable {
    package var id: ConversationID {
        target.id
    }

    package var labels: [SessionLabel] {
        target.labels
    }

    package let target: LabelTarget
    package let name: String
    package let detail: String
    package let chapter: Chapter?
    package let updated: Date?
    package let needsReply: Bool
    package let archived: Bool

    package var canEditLabels: Bool {
        !archived && target.revision != .unavailable
    }

    package func label(_ key: String) -> SessionLabel? {
        labels.first { $0.key == key }
    }
}

/// Only the session listing has a validator. A 304 tells us nothing about
/// profile edits, including those to assistants with no chapter yet.
struct Sessions: Sendable {
    let primary: Chapter?
    let regular: ArraySlice<ConversationItem>
    let tag: String?
}

extension Sessions {
    init(data: Data, tag: String?, domain: DaemonInfo.Owner) throws {
        let rows = try JSONDecoder().decode([Row].self, from: data)
        var primary: Chapter?
        var regular: [ConversationItem] = []
        regular.reserveCapacity(rows.count)
        var seen = Set<String>()
        for row in rows {
            guard let chapter = row.chapter else { continue }
            guard seen.insert(chapter.id).inserted else {
                throw DaemonError.invalid("The session list contains duplicate IDs.")
            }
            if let info = row.session {
                let folder = info.repo.split(separator: "/").last.map(String.init)
                    ?? info.inputs.first ?? (info.general ? "" : (info.cwd as NSString).lastPathComponent)
                regular.append(ConversationItem(
                    target: LabelTarget(
                        id: chapter.owner,
                        labels: info.labels,
                        revision: .session(info.labelRevision),
                        domain: domain,
                    ),
                    name: info.displayTitle, detail: folder.isEmpty ? "On this Mac" : folder,
                    chapter: chapter, updated: info.updatedDate ?? info.createdDate,
                    needsReply: info.needsAttention, archived: info.archived || chapter.status == "closed",
                ))
            } else if chapter.owner == .primary, chapter.status != "closed",
                      let number = chapter.number, number > (primary?.number ?? 0)
            {
                primary = chapter
            }
        }
        regular.sort {
            if $0.archived != $1.archived {
                return !$0.archived
            }
            let a = $0.updated ?? .distantPast, b = $1.updated ?? .distantPast
            if a == b {
                return ($0.chapter?.id ?? "") < ($1.chapter?.id ?? "")
            }
            return a > b
        }
        self.init(primary: primary, regular: regular[...], tag: tag)
    }

    private struct Row: Decodable {
        var chapter: Chapter?
        var session: SessionInfo?

        enum Field: String, CodingKey {
            case parent, companion, incarnation, labels
            case revision = "label_revision"
        }

        init(from decoder: Decoder) throws {
            // top_level is a hint. Under load the server can return a full list.
            let row = try decoder.container(keyedBy: Field.self)
            for field in [Field.parent, .companion] where row.contains(field) {
                if try !row.decodeNil(forKey: field) {
                    return
                }
            }
            guard let life = try row.decodeIfPresent(String.self, forKey: .incarnation), !life.isEmpty else { return }
            let current = try Chapter(from: decoder)
            chapter = current
            if current.owner.isSession {
                guard row.contains(.labels), try !row.decodeNil(forKey: .labels),
                      try row.decodeIfPresent(UInt64.self, forKey: .revision) != nil
                else {
                    throw DaemonError.invalid("Missing session label metadata.")
                }
                session = try SessionInfo(from: decoder)
            }
        }
    }
}

/// Build once off the UI thread. Selection, composer and workspace lookups
/// never walk the directory, even with thousands of archived sessions.
package final class Catalog: Sendable, Equatable {
    package let host: DaemonInfo
    package var primary: Chapter? {
        sessions.primary
    }

    package var named: [CatalogEntry] {
        profiles.named
    }

    package let items: [ConversationItem]
    package let values: [String: [SessionLabel]]
    package let duplicateNames: Set<String>
    private let archiveStart: Int
    private let positions: [ConversationID: Int]
    fileprivate let profiles: ProfileCatalog
    fileprivate let sessions: Sessions
    fileprivate let socket: String

    package static func == (lhs: Catalog, rhs: Catalog) -> Bool {
        lhs === rhs
    }

    init(host: DaemonInfo, profiles: ProfileCatalog, sessions: Sessions, socket: String) {
        self.host = host
        self.profiles = profiles
        self.socket = socket
        func assistant(_ profile: Profile?, _ chapter: Chapter?) -> ConversationItem {
            let target = LabelTarget(
                id: profile.map { .named($0.id) } ?? .primary,
                labels: profile?.labels ?? profiles.primary?.labels ?? [],
                revision: (profile?.revision ?? profiles.primary?.revision).map(LabelTarget.Revision.profile)
                    ?? .unavailable, domain: host.owner,
            )
            return ConversationItem(
                target: target, name: profile?.name ?? "Default",
                detail: profile?.project.map { ($0 as NSString).lastPathComponent } ?? "On this Mac",
                chapter: chapter, updated: nil, needsReply: chapter?.status == "question", archived: false,
            )
        }
        // The assistant prefix follows profile order so a named position
        // also identifies its profile. A hidden namesake still needs a badge.
        var seen = Set<String>()
        var duplicates: Set = ["Default", "ev"]
        var items = [assistant(nil, sessions.primary)]
        items.reserveCapacity(1 + profiles.named.count + sessions.regular.count)
        for entry in profiles.named {
            if !seen.insert(entry.config.name).inserted {
                duplicates.insert(entry.config.name)
            }
            items.append(assistant(entry.config, entry.current))
        }
        duplicateNames = duplicates
        let start = items.count
        items.append(contentsOf: sessions.regular)
        self.items = items
        // Retain a slice of this buffer for profile-only refreshes. Keeping
        // the decoded listing here would hold a second copy of every row.
        self.sessions = Sessions(primary: sessions.primary, regular: items[start...], tag: sessions.tag)
        var positions: [ConversationID: Int] = [:]
        var pairs = Set<SessionLabel>()
        var archiveStart = items.endIndex
        positions.reserveCapacity(items.count)
        for (index, item) in items.enumerated() {
            if item.archived, archiveStart == items.endIndex {
                archiveStart = index
            }
            positions[item.id] = index
            pairs.formUnion(item.labels)
        }
        self.positions = positions
        self.archiveStart = archiveStart
        values = Dictionary(grouping: pairs.sorted(), by: \.key)
    }

    /// Both searches use the same order. Restrict the scan before matching.
    package func items(archived: Bool) -> ArraySlice<ConversationItem> {
        archived ? items[archiveStart...] : items[..<archiveStart]
    }

    package subscript(id: ConversationID) -> ConversationItem? {
        positions[id].map { items[$0] }
    }

    package func chapter(for id: ConversationID) -> Chapter? {
        self[id]?.chapter
    }

    package func profile(for id: ConversationID) -> Profile? {
        guard case .named = id, let index = positions[id] else { return nil }
        return named[index - 1].config
    }
}

extension Daemon {
    /// Discovery is passive. Never open a chapter or acquire control here.
    package func catalog(reusing previous: Catalog? = nil) async throws -> Catalog {
        let info = try await host()
        let prior = previous?.host == info && previous?.socket == socket ? previous : nil
        async let listing = http.sessions(ifNoneMatch: prior?.sessions.tag)
        async let profiles = profiles()
        let (data, tag) = try await listing
        let sessions: Sessions
        if let data {
            sessions = try Sessions(data: data, tag: tag, domain: info.owner)
        } else {
            guard let prior, let tag, prior.sessions.tag == tag else {
                throw DaemonError.invalid("The session list response did not match the request.")
            }
            if try await profiles == prior.profiles {
                return prior
            }
            sessions = prior.sessions
        }
        return try await Catalog(host: info, profiles: profiles, sessions: sessions, socket: socket)
    }

    func profiles() async throws -> ProfileCatalog {
        let profiles: ProfileCatalog = try await read("/v1/assistants")
        var ids = Set<String>()
        if let primary = profiles.primary {
            try validateLabels(primary.labels)
            guard !primary.revision.isEmpty else { throw DaemonError.invalid("Missing default assistant revision.") }
        }
        for entry in profiles.named {
            let id = entry.config.id
            guard LinkedStatusRequest.validID(id), ids.insert(id).inserted, !entry.config.revision.isEmpty,
                  entry.current.map({ $0.owner == .named(id) }) ?? true
            else { throw DaemonError.invalid("The server returned an inconsistent assistant catalog.") }
            try validateLabels(entry.config.labels)
        }
        return profiles
    }
}

package func validateLabels(_ labels: [SessionLabel]) throws {
    guard labels.count <= SessionLabel.sessionLimit else { throw DaemonError.invalid("Use at most 32 labels.") }
    var keys = Set<String>()
    for label in labels {
        if let issue = SessionLabel.problem(key: label.key, value: label.value) {
            throw DaemonError.invalid(issue)
        }
        guard keys.insert(label.key).inserted else { throw DaemonError.invalid("Use only one value for each key.") }
    }
}
