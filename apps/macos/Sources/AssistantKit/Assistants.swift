import EvKit
import Foundation

package struct DaemonInfo: Decodable, Equatable, Sendable {
    package let api: Int
    package let build: String
    package let capabilities: [String]
    package let owner: Owner

    package struct Owner: Codable, Hashable, Sendable {
        package let server: String
        package let account: String
        enum CodingKeys: String, CodingKey {
            case server = "server_id", account = "account_id"
        }
    }

    enum CodingKeys: String, CodingKey {
        case api, build, capabilities, owner = "owner_domain"
    }
}

package enum AssistantID: Hashable, Sendable, Codable {
    case primary
    case named(String)

    var openPath: String {
        switch self {
        case .primary: "/v1/assistant"
        case let .named(id): "/v1/assistants/\(id)/open"
        }
    }
}

/// The same header appears in the catalog and in the first journal record.
struct ChapterHeader: Decodable, Equatable, Sendable {
    let owner: AssistantID
    let number: Int
    let previous: String?

    enum Key: String, CodingKey { case owner, chapter, previous }

    init(from decoder: Decoder) throws {
        let header = try decoder.container(keyedBy: Key.self)
        number = try header.decode(Int.self, forKey: .chapter)
        previous = try header.decodeIfPresent(String.self, forKey: .previous)
        // Only an omitted owner identifies the default assistant.
        if header.contains(.owner) {
            let named = try header.decode(String.self, forKey: .owner)
            guard LinkedStatusRequest.validID(named) else { throw DaemonError.invalid("Invalid assistant ID.") }
            owner = .named(named)
        } else {
            owner = .primary
        }
        guard number > 0, previous.map(LinkedStatusRequest.validID) ?? true
        else { throw DaemonError.invalid("Invalid assistant chapter.") }
    }
}

package struct Chapter: Identifiable, Decodable, Sendable, Equatable {
    package let id: String
    package let incarnation: String
    let header: ChapterHeader
    package var owner: AssistantID {
        header.owner
    }

    package var number: Int {
        header.number
    }

    package var previous: String? {
        header.previous
    }

    package let status: String
    package let model: String

    private enum Key: String, CodingKey { case id, incarnation, assistant, status, model }

    package init(from decoder: Decoder) throws {
        let row = try decoder.container(keyedBy: Key.self)
        id = try row.decode(String.self, forKey: .id)
        incarnation = try row.decode(String.self, forKey: .incarnation)
        header = try row.decode(ChapterHeader.self, forKey: .assistant)
        status = try row.decode(String.self, forKey: .status)
        model = try row.decodeIfPresent(String.self, forKey: .model) ?? ""
        guard LinkedStatusRequest.validID(id), LinkedStatusRequest.validID(incarnation) else {
            throw DaemonError.invalid("Invalid session identity.")
        }
    }
}

/// Bind all requests from a conversation to the observed host and chapter.
package struct Target: Hashable, Sendable, Codable {
    package let domain: DaemonInfo.Owner
    package let assistant: AssistantID
    package let session: String
    package let incarnation: String

    package init(domain: DaemonInfo.Owner, chapter: Chapter) {
        self.domain = domain
        assistant = chapter.owner
        session = chapter.id
        incarnation = chapter.incarnation
    }

    var path: String {
        "/v1/sessions/" + session
    }
}

package struct Profile: Identifiable, Decodable, Hashable, Sendable {
    package let id: String
    package let name: String
    package let instructions: String
    package let project: String?
    package let revision: String

    package static func validName(_ name: String) -> Bool {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        // The server rejects control scalars. Foundation's control
        // character set also includes joiners used in ordinary names.
        return (1 ... 128).contains(trimmed.utf8.count) &&
            !trimmed.unicodeScalars.contains { $0.properties.generalCategory == .control }
    }
}

package struct CatalogEntry: Decodable, Equatable, Sendable {
    package let config: Profile
    package let current: Chapter?
}

package struct Catalog: Equatable, Sendable {
    package let host: DaemonInfo
    package let primary: Chapter?
    package let named: [CatalogEntry]
    fileprivate let socket: String
    fileprivate let sessionsTag: String?

    package func chapter(for id: AssistantID) -> Chapter? {
        switch id {
        case .primary: primary
        case let .named(key): named.first { $0.config.id == key }?.current
        }
    }
}

/// Freeze the id and fields together so retrying a lost reply is idempotent.
package struct NewAssistant: Encodable, Sendable {
    package let id = newID()
    package let name: String
    package let project: String?
    package let instructions: String

    package init(name: String, project: String?, instructions: String) {
        self.name = name
        self.project = project
        self.instructions = instructions
    }
}

package func newID() -> String {
    UUID().uuidString.lowercased().replacingOccurrences(of: "-", with: "")
}

package struct Daemon: Sendable {
    let http: any LocalTransport
    let control = Control()
    package var socket: String {
        http.socket
    }

    package var client: String {
        http.client
    }

    package init(socket: String? = nil) {
        http = SocketHTTP(socket: socket ?? SocketHTTP.socketPath())
    }

    init(http: any LocalTransport) {
        self.http = http
    }

    func read<T: Decodable>(_ path: String, method: String = "GET", body: Data = Data()) async throws -> T {
        let data = try await http.request(path, method: method, body: body, consume: nil)
        return try JSONDecoder().decode(T.self, from: data)
    }

    package func host() async throws -> DaemonInfo {
        let info: DaemonInfo = try await read("/v1/info")
        guard info.api == evAPIVersion else {
            throw DaemonError.invalid("The server uses API \(info.api). This app needs API \(evAPIVersion).")
        }
        guard !info.owner.server.isEmpty, !info.owner.account.isEmpty,
              info.capabilities.contains("assistant-v1"),
              info.capabilities.contains("session-inputs-v3")
        else {
            throw DaemonError.invalid("The server must identify its owner and support assistants and input receipts.")
        }
        return info
    }

    /// Listing is passive. Only an explicit open can create or roll a chapter.
    package func catalog(reusing previous: Catalog? = nil) async throws -> Catalog {
        let info = try await host()
        // Only the default chapter comes from the session list. A named
        // assistant can change without a single session row changing.
        let prior = previous?.host == info && previous?.socket == socket ? previous : nil
        async let listing = http.sessions(ifNoneMatch: prior?.sessionsTag)
        async let named = profiles()
        let (data, tag) = try await listing
        let primary: Chapter?
        if let data {
            let rows = try JSONDecoder().decode([SessionRow].self, from: data)
            primary = rows.compactMap(\.chapter).max { $0.number < $1.number }
        } else {
            guard let prior, let tag, prior.sessionsTag == tag else {
                throw DaemonError.invalid("The session list response did not match the request.")
            }
            primary = prior.primary
        }
        return try await Catalog(host: info, primary: primary, named: named, socket: socket, sessionsTag: tag)
    }

    private struct SessionRow: Decodable {
        var chapter: Chapter?
        enum Key: CodingKey { case assistant, status }

        init(from decoder: Decoder) throws {
            let row = try decoder.container(keyedBy: Key.self)
            guard row.contains(.assistant), try row.decode(String.self, forKey: .status) != "closed" else { return }
            let current = try Chapter(from: decoder)
            if current.owner == .primary {
                chapter = current
            }
        }
    }

    package func profiles() async throws -> [CatalogEntry] {
        let entries: [CatalogEntry]
        do {
            entries = try await read("/v1/assistants")
        } catch DaemonError.refused(404, _, _, _) {
            return []
        }
        var ids: Set<String> = []
        for entry in entries {
            let id = entry.config.id
            guard LinkedStatusRequest.validID(id), ids.insert(id).inserted,
                  entry.current.map({ $0.owner == .named(id) }) ?? true
            else { throw DaemonError.invalid("The server returned an inconsistent assistant catalog.") }
        }
        return entries
    }

    package func open(_ id: AssistantID, on domain: DaemonInfo.Owner) async throws -> Chapter {
        if case let .named(key) = id, !LinkedStatusRequest.validID(key) {
            throw DaemonError.invalid("Invalid assistant ID.")
        }
        try await verify(domain)
        let chapter: Chapter = try await read(id.openPath, method: "PUT", body: Data("{}".utf8))
        guard chapter.owner == id, chapter.status != "closed" else {
            throw DaemonError.invalid("The server did not open the requested assistant.")
        }
        return chapter
    }

    func chapter(for target: Target) async throws -> Chapter {
        try await verify(target.domain)
        let chapter: Chapter = try await read(target.path)
        guard Target(domain: target.domain, chapter: chapter) == target else {
            throw DaemonError.invalid("The original chapter has changed.")
        }
        return chapter
    }

    package func create(_ request: NewAssistant, on domain: DaemonInfo.Owner) async throws -> Profile {
        try await verify(domain)
        let profile: Profile = try await read("/v1/assistants", method: "POST", body: JSONEncoder().encode(request))
        guard profile.id == request.id else { throw DaemonError.invalid("Unexpected assistant ID.") }
        return profile
    }

    package func rename(_ profile: Profile, to name: String, on domain: DaemonInfo.Owner) async throws -> Profile {
        try await edit(profile, field: "name", value: name.trimmingCharacters(in: .whitespacesAndNewlines), on: domain)
    }

    package func save(_ profile: Profile, instructions: String, on domain: DaemonInfo.Owner) async throws -> Profile {
        try await edit(profile, field: "instructions", value: instructions, on: domain)
    }

    private func edit(
        _ profile: Profile,
        field: String,
        value: String,
        on domain: DaemonInfo.Owner,
    ) async throws -> Profile {
        guard LinkedStatusRequest.validID(profile.id), !profile.revision.isEmpty else {
            throw DaemonError.invalid("Missing assistant ID or revision.")
        }
        try await verify(domain)
        let body = try JSONEncoder().encode(["revision": profile.revision, field: value])
        let updated: Profile = try await read("/v1/assistants/\(profile.id)/\(field)", method: "PUT", body: body)
        guard updated.id == profile.id, !updated.revision.isEmpty, updated.project == profile.project,
              updated == profile || updated.revision != profile.revision,
              updated.name == (field == "name" ? value : profile.name),
              updated.instructions == (field == "instructions" ? value : profile.instructions)
        else { throw DaemonError.invalid("Could not confirm the edit. Reload before saving again.") }
        return updated
    }
}
