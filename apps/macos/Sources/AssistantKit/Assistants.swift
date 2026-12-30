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

package enum ConversationID: Hashable, Sendable, Codable {
    case primary
    case named(String)
    case session(id: String, incarnation: String)

    package var isSession: Bool {
        if case .session = self {
            return true
        }
        return false
    }

    var openPath: String? {
        switch self {
        case .primary: "/v1/assistant"
        case let .named(id): "/v1/assistants/\(id)/open"
        case .session: nil
        }
    }
}

/// The same header appears in the catalog and in the first journal record.
struct ChapterHeader: Decodable, Equatable, Sendable {
    let owner: ConversationID
    let number: Int
    let previous: String?

    enum Key: String, CodingKey { case owner, chapter, previous }

    /// An omitted header is an ordinary session. A malformed or null
    /// header must never change the identity of a conversation.
    static func read(from decoder: Decoder) throws -> Self? {
        enum Field: CodingKey { case assistant, parent, companion }
        let row = try decoder.container(keyedBy: Field.self)
        for field in [Field.parent, .companion] where row.contains(field) {
            guard try row.decodeNil(forKey: field) else {
                throw DaemonError.invalid("This session belongs to another conversation.")
            }
        }
        return row.contains(.assistant) ? try row.decode(Self.self, forKey: .assistant) : nil
    }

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
    let header: ChapterHeader?
    package var owner: ConversationID {
        header?.owner ?? .session(id: id, incarnation: incarnation)
    }

    package var number: Int? {
        header?.number
    }

    package var previous: String? {
        header?.previous
    }

    package let status: String
    private enum Key: String, CodingKey { case id, incarnation, status }

    package init(from decoder: Decoder) throws {
        let row = try decoder.container(keyedBy: Key.self)
        id = try row.decode(String.self, forKey: .id)
        incarnation = try row.decode(String.self, forKey: .incarnation)
        header = try ChapterHeader.read(from: decoder)
        status = try row.decode(String.self, forKey: .status)
        guard LinkedStatusRequest.validID(id), LinkedStatusRequest.validID(incarnation) else {
            throw DaemonError.invalid("Invalid session identity.")
        }
    }
}

/// Bind all requests from a conversation to the observed host and chapter.
package struct Target: Hashable, Sendable, Codable {
    package let domain: DaemonInfo.Owner
    package let conversation: ConversationID
    package let session: String
    package let incarnation: String

    enum CodingKeys: String, CodingKey {
        case domain, conversation = "assistant", session, incarnation
    }

    var valid: Bool {
        guard !domain.server.isEmpty, !domain.account.isEmpty,
              LinkedStatusRequest.validID(session), LinkedStatusRequest.validID(incarnation) else { return false }
        switch conversation {
        case .primary: return true
        case let .named(id): return LinkedStatusRequest.validID(id)
        case let .session(id, life): return id == session && life == incarnation
        }
    }

    package init(domain: DaemonInfo.Owner, chapter: Chapter) {
        self.domain = domain
        conversation = chapter.owner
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
    package private(set) var labels: [SessionLabel] = []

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

/// Freeze the id and fields together so retrying a lost reply is idempotent.
package struct NewAssistant: Encodable, Sendable {
    package let id = newID()
    package let name: String
    package let project: String?
    package let instructions: String

    package let labels: [SessionLabel]

    package init(name: String, project: String?, instructions: String, labels: [SessionLabel] = []) {
        self.name = name
        self.project = project
        self.instructions = instructions
        self.labels = labels.sorted()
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
              info.capabilities.contains("session-labels-v2"),
              info.capabilities.contains("session-inputs-v3")
        else {
            throw DaemonError
                .invalid("Update ev to a server that supports assistants, key-value labels and input receipts.")
        }
        return info
    }

    package func open(_ id: ConversationID, on domain: DaemonInfo.Owner) async throws -> Chapter {
        guard let path = id.openPath else { throw DaemonError.invalid("Select an existing session.") }
        if case let .named(key) = id, !LinkedStatusRequest.validID(key) {
            throw DaemonError.invalid("Invalid assistant ID.")
        }
        try await verify(domain)
        let chapter: Chapter = try await read(path, method: "PUT", body: Data("{}".utf8))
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
        try validateLabels(request.labels)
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
              updated.labels == profile.labels,
              updated == profile || updated.revision != profile.revision,
              updated.name == (field == "name" ? value : profile.name),
              updated.instructions == (field == "instructions" ? value : profile.instructions)
        else { throw DaemonError.invalid("Could not confirm the edit. Reload before saving again.") }
        return updated
    }
}
