import Foundation

public extension EvClient {
    func sessions() async throws -> [SessionInfo] {
        try await send(request("/v1/sessions"), as: [SessionInfo].self)
    }

    func session(_ id: String) async throws -> SessionInfo {
        let result = try await send(request("/v1/sessions/\(id)"), as: SessionInfo.self)
        return try Self.checkedSession(result, id: id)
    }

    /// The server's assistant, made on first use. Asked for each time it is
    /// opened: a long conversation goes on in a new session.
    func assistant() async throws -> SessionInfo {
        let session = try await send(
            request("/v1/assistant", method: "PUT", body: Data("{}".utf8)), as: SessionInfo.self
        )
        guard session.assistant != nil else {
            throw EvError(status: 502, code: "invalid_result", message: "The server answered with another session")
        }
        return session
    }

    /// Where a new session works on its machine.
    enum Place: Hashable, Sendable {
        /// A persistent folder the server allocates for the session.
        case ownFolder
        case directory(String)
    }

    /// Creates a session on this server's machine. `labels` are for a
    /// server that keeps them: left out and empty are two different
    /// requests, so a retry says what the first try said.
    func createSession(
        id: String = EvID.make(),
        place: Place,
        project: String? = nil,
        labels: [SessionLabel]? = nil,
        permissions: String? = nil,
        provider: String? = nil,
        model: String? = nil,
        effort: String? = nil
    ) async throws -> SessionInfo {
        struct Body: Encodable {
            var projectID: String?
            var labels: [SessionLabel]?
            var id: String
            var cwd: String
            var general: Bool?
            var permissions: String?
            var provider: String?
            var model: String?
            var effort: String?

            enum CodingKeys: String, CodingKey {
                case projectID = "project_id"
                case labels, id, cwd, general, permissions, provider, model, effort
            }
        }
        let nonempty = { (s: String?) in s.flatMap { $0.isEmpty ? nil : $0 } }
        var body = Body(
            projectID: nonempty(project), labels: labels, id: id, cwd: "",
            permissions: nonempty(permissions), provider: nonempty(provider),
            model: nonempty(model), effort: nonempty(effort)
        )
        switch place {
        case .ownFolder: body.general = true
        case let .directory(path): body.cwd = path
        }
        // the server refuses unknown fields; nil fields stay off the wire.
        let data = try JSONEncoder().encode(body)
        let session = try await send(request("/v1/sessions", method: "POST", body: data), as: SessionInfo.self)
        return try Self.checkedSession(session, id: id)
    }

    /// Creates session `id` as a fork of `session`, holding its
    /// conversation through the message recorded at `seq`. The fork works
    /// in the origin's directory: the conversation is copied, the files
    /// are shared. Asking again with the same id and seq returns the fork.
    func fork(
        _ session: String,
        id: String,
        at seq: UInt64,
        expectedIncarnation: String? = nil
    ) async throws -> SessionInfo {
        struct Body: Encodable {
            var id: String
            var seq: UInt64
            var expectedIncarnation: String?
            enum CodingKeys: String, CodingKey { case id, seq; case expectedIncarnation = "expected_incarnation" }
        }
        let body = try JSONEncoder().encode(Body(id: id, seq: seq, expectedIncarnation: expectedIncarnation))
        let result = try await send(
            request("/v1/sessions/\(session)/forks", method: "POST", body: body),
            as: SessionInfo.self
        )
        return try Self.checkedSession(result, id: id)
    }

    private static func checkedSession(_ session: SessionInfo, id: String) throws -> SessionInfo {
        guard session.id == id else {
            throw EvError(status: 502, code: "invalid_result", message: "The server answered with another session")
        }
        return session
    }
}
