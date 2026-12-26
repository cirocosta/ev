import Foundation

/// The durable state of an input on a `session-inputs-v3` server.
public struct SessionInput: Decodable, Sendable {
    public enum Status: String, Decodable, Sendable { case queued, delivered, discarded, consumed }
    public let id: String
    public let seq: UInt64
    public let lineage: String
    public let incarnation: String?
    public let status: Status
    public let resolvedSeq: UInt64?
    public let turn: String?
    enum CodingKeys: String, CodingKey {
        case id, seq, lineage, incarnation, status, turn
        case resolvedSeq = "resolved_seq"
    }
}

/// One page from a `session-page-v1` server.
public struct SessionPage: Decodable, Sendable {
    public let sessions: [SessionInfo]
    public let nextCursor: String?
    enum CodingKeys: String, CodingKey {
        case sessions
        case nextCursor = "next_cursor"
    }
}

public extension EvClient {
    /// Look up an input by its original ID. A failed submit must not be blindly retried.
    func input(_ session: String, id: String) async throws -> SessionInput {
        guard Self.validInputPathID(session), Self.validInputPathID(id) else {
            throw EvError(status: 400, code: "invalid_id", message: "Invalid session or input ID")
        }
        let input = try await send(request("/v1/sessions/\(session)/inputs/\(id)"), as: SessionInput.self)
        let resolved = input.resolvedSeq
        let validResolution = input.status == .queued ? resolved == nil : resolved.map { $0 > input.seq } == true
        guard input.id == id, input.seq > 0, !input.lineage.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              input.incarnation.map({ !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }) ?? true,
              validResolution
        else {
            throw EvError(status: 502, code: "invalid_result", message: "The server answered with an invalid input")
        }
        return input
    }

    /// Fetch one page. Call only when the server advertises `session-page-v1`.
    func sessionPage(
        limit: Int? = nil, status: [String]? = nil, topLevel: Bool? = nil, cursor: String? = nil
    ) async throws -> SessionPage {
        if let limit, !(1 ... 100).contains(limit) {
            throw EvError(status: 400, code: "invalid_limit", message: "The page limit must be between 1 and 100")
        }
        var query: [URLQueryItem] = []
        if let limit {
            query.append(.init(name: "limit", value: String(limit)))
        }
        if let status {
            query.append(.init(name: "status", value: status.joined(separator: ",")))
        }
        if let topLevel {
            query.append(.init(name: "top_level", value: String(topLevel)))
        }
        if let cursor {
            query.append(.init(name: "cursor", value: cursor))
        }
        let page = try await send(request("/v1/session-page", query: query), as: SessionPage.self)
        guard page.sessions.count <= (limit ?? 50),
              page.nextCursor
                  .map({ !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && $0 != cursor }) ?? true,
              !(page.sessions.isEmpty && page.nextCursor != nil)
        else {
            throw EvError(
                status: 502,
                code: "invalid_result",
                message: "The server answered with an invalid session page"
            )
        }
        return page
    }

    private static func validInputPathID(_ id: String) -> Bool {
        id.utf8.count == 32 && id.utf8.allSatisfy { (48 ... 57).contains($0) || (97 ... 102).contains($0) }
    }
}
