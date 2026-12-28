import Foundation

/// The room protocol is the same on both transports. The phone sends
/// this over HTTP to a paired machine. The Mac uses its local socket.
public struct RoomRequest: Sendable {
    public let path: String
    public let method: String
    public let attempt: String
    public let query: [URLQueryItem]
    public let body: Data?
    public internal(set) var timeout: Int?
    public let needsReceipt: Bool

    init(
        _ session: String, _ suffix: String, attempt: String, method: String = "GET",
        query: [URLQueryItem] = [], body: Data? = nil
    ) {
        path = "/v1/sessions/\(session)/voice/rooms\(suffix)"
        self.method = method
        self.attempt = attempt
        self.query = query
        self.body = body
        needsReceipt = method == "DELETE" && suffix.isEmpty
    }
}

public protocol RoomTransport: Sendable {
    /// Never follow a redirect. A release by attempt requires a 204.
    func roomData(_ request: RoomRequest) async throws -> Data
}

extension EvClient: RoomTransport {
    private func roomRequest(_ room: RoomRequest) -> URLRequest {
        var r = request(room.path, method: room.method, query: room.query, body: room.body)
        r.setValue(room.attempt, forHTTPHeaderField: "X-Ev-Voice-Attempt")
        r.cachePolicy = .reloadIgnoringLocalCacheData
        if let timeout = room.timeout {
            r.timeoutInterval = TimeInterval(timeout)
        }
        return r
    }

    public func roomData(_ room: RoomRequest) async throws -> Data {
        let (data, response) = try await URLSession.shared.data(for: roomRequest(room), delegate: NoRedirect())
        try Self.check(response, data)
        if room.needsReceipt, (response as? HTTPURLResponse)?.statusCode != 204 {
            throw EvError(status: 502, code: "invalid_result", message: "Missing voice release receipt.")
        }
        return data
    }

    /// The request that upgrades to the room's media socket.
    public func roomMedia(_ key: RoomKey) -> URLRequest {
        let query = [URLQueryItem(name: "generation", value: String(key.generation))]
        var r = roomRequest(RoomRequest(key.session, "/\(key.room)/media", attempt: key.attempt, query: query))
        if let url = r.url, var parts = URLComponents(url: url, resolvingAgainstBaseURL: false) {
            parts.scheme = parts.scheme == "https" ? "wss" : "ws"
            r.url = parts.url
        }
        return r
    }
}
