import Foundation

/// The API version this client speaks; see crates/ev-protocol/src/lib.rs.
public let evAPIVersion = 9

/// Where a server listens and how to prove who we are.
public struct Endpoint: Codable, Hashable, Sendable {
    /// For example `http://127.0.0.1:7448` or a tailnet address.
    public var baseURL: URL
    /// The contents of `$EV_STATE/server-token`; empty on the tailnet.
    public var token: String
    /// Names this pairing, apart from any earlier or later one at the
    /// same address, with the same token or none: made when the machine
    /// is paired, kept with it, and new each time it is paired again.
    /// Not a secret; records kept for one pairing are scoped by it.
    public var pairing: String

    public init(baseURL: URL, token: String, pairing: String = "") {
        self.baseURL = baseURL
        self.token = token
        self.pairing = pairing
    }

    /// An endpoint saved before pairings were named reads with none.
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        baseURL = try c.decode(URL.self, forKey: .baseURL)
        token = try c.decode(String.self, forKey: .token)
        pairing = try c.decodeIfPresent(String.self, forKey: .pairing) ?? ""
    }
}

public struct EvError: Error, LocalizedError, Sendable {
    public var status: Int
    /// The stable code to branch on, such as `not_controller`.
    public var code: String
    /// An optional machine-readable refinement of the wire code.
    public var reason: String?
    public var message: String
    /// The refusal's body, for codes that carry more than a message.
    public var body: Data?
    /// What failed underneath, for a failure that never reached the server.
    public var cause: (any Error)?

    public init(status: Int, code: String, message: String, reason: String? = nil, body: Data? = nil) {
        self.status = status
        self.code = code
        self.message = message
        self.reason = reason
        self.body = body
    }

    public var errorDescription: String? {
        message.isEmpty ? "HTTP \(status)" : message
    }

    /// A refusal defined by the create route or by HTTP request admission.
    /// Unknown status/code pairs can come from an intermediary after it
    /// forwarded the request. A timeout leaves the original ID in doubt.
    public var isCreateRefusal: Bool {
        switch (status, code) {
        case (400, "invalid"), (400, "cancelled"), (401, "unauthorized"), (403, "forbidden"),
             (404, "not_found"), (405, "invalid"), (409, "conflict"), (410, "closed"), (413, "invalid"):
            true
        default:
            false
        }
    }

    /// Session commands can also be refused because another client owns
    /// control. A refusal settles only the request that received it.
    public var isRefusal: Bool {
        isCreateRefusal || needsControl
    }

    fileprivate var needsControl: Bool {
        status == 409 && code == "not_controller"
    }

    /// The server refused a turn-bound input because that turn is no
    /// longer running: nothing was recorded, and a replacement may be
    /// queued. A plain conflict, as from an older server, says less.
    public var missedSteerTurn: Bool {
        status == 409 && code == "conflict" && reason == "steer_turn_mismatch"
    }

    public static func incompatible(_ api: Int) -> EvError {
        EvError(
            status: 0,
            code: "incompatible",
            message: "the server speaks API \(api); this app speaks \(evAPIVersion)"
        )
    }
}

/// A client of one ev server's HTTP API.
public final class EvClient: Sendable {
    public let endpoint: Endpoint
    /// Names this process to the server, which records it on what we do
    /// and holds session control by it.
    public let clientName: String
    /// Scopes local caches to this connection and its credentials.
    public let cacheScope = UUID()
    let githubOpenPages = GitHub.OpenPages()
    let session: URLSession
    let streams: URLSession
    /// Where the records of sessions already read are kept, if anywhere.
    let log: EventLog?
    /// Waits between two attempts at a stream; tests record it instead.
    let pause: @Sendable (ClosedRange<Double>) async -> Void

    public convenience init(endpoint: Endpoint, clientName: String = EvClient.makeName()) {
        let config = URLSessionConfiguration.default
        config.timeoutIntervalForRequest = 30
        config.waitsForConnectivity = false
        self.init(endpoint: endpoint, clientName: clientName, configuration: config, log: .standard)
    }

    @_spi(Fixtures)
    public convenience init(fixtureEndpoint: Endpoint, configuration: URLSessionConfiguration) {
        self.init(endpoint: fixtureEndpoint, clientName: Self.makeName(), configuration: configuration)
    }

    init(
        endpoint: Endpoint,
        clientName: String,
        configuration: URLSessionConfiguration,
        log: EventLog? = nil,
        pause: @escaping @Sendable (ClosedRange<Double>) async -> Void = Backoff.sleep
    ) {
        self.endpoint = endpoint
        self.clientName = clientName
        self.log = log
        self.pause = pause
        session = URLSession(configuration: configuration)
        let streamConfig = URLSessionConfiguration.default
        // the server pings every 15 seconds; the official client treats 45
        // seconds of silence as a lost connection.
        streamConfig.timeoutIntervalForRequest = 45
        streamConfig.timeoutIntervalForResource = 7 * 24 * 3600
        streamConfig.requestCachePolicy = .reloadIgnoringLocalCacheData
        // a test's stand-in for the server answers the streams too.
        streamConfig.protocolClasses = configuration.protocolClasses
        streams = URLSession(configuration: streamConfig)
    }

    /// `<program>-<pid hex>-<time hex>`, as the official clients name
    /// themselves.
    public static func makeName() -> String {
        let pid = String(ProcessInfo.processInfo.processIdentifier, radix: 16)
        let time = String(UInt64(Date().timeIntervalSince1970 * 1000), radix: 16)
        return "ev-ios-\(pid)-\(time)"
    }

    // MARK: requests

    func request(
        _ path: String,
        method: String = "GET",
        query: [URLQueryItem] = [],
        body: Data? = nil,
        contentType: String = "application/json"
    ) -> URLRequest {
        var components = URLComponents(url: endpoint.baseURL, resolvingAgainstBaseURL: false)!
        components.path = (components.path.hasSuffix("/") ? String(components.path.dropLast()) : components.path) + path
        // a fragment names the machine for people; it is no part of a request.
        components.fragment = nil
        if !query.isEmpty {
            components.queryItems = query
        }
        var r = URLRequest(url: components.url!)
        r.httpMethod = method
        r.setValue(clientName, forHTTPHeaderField: "X-Ev-Client")
        if !endpoint.token.isEmpty {
            r.setValue("Bearer \(endpoint.token)", forHTTPHeaderField: "Authorization")
        }
        if let body {
            r.httpBody = body
            r.setValue(contentType, forHTTPHeaderField: "Content-Type")
        }
        return r
    }

    /// One request, its status checked, its body decoded with `decoder`.
    func send<T: Decodable>(
        _ r: URLRequest, as _: T.Type, decoder: JSONDecoder = JSONDecoder()
    ) async throws -> T {
        let (data, response) = try await session.data(for: r)
        try Self.check(response, data)
        return try decoder.decode(T.self, from: data)
    }

    static func check(_ response: URLResponse, _ data: Data) throws {
        guard let http = response as? HTTPURLResponse else { return }
        guard (200 ..< 300).contains(http.statusCode) else {
            struct Body: Decodable { var error: String?; var code: String?; var reason: String? }
            let body = try? JSONDecoder().decode(Body.self, from: data)
            throw EvError(
                status: http.statusCode,
                code: body?.code ?? "",
                message: body?.error ?? HTTPURLResponse.localizedString(forStatusCode: http.statusCode),
                reason: body?.reason,
                body: data
            )
        }
    }

    // MARK: routes

    /// `GET /v1/info`, checking that the server speaks our API version.
    public func info() async throws -> ServerInfo {
        let info = try await send(request("/v1/info"), as: ServerInfo.self)
        guard info.api == evAPIVersion else { throw EvError.incompatible(info.api) }
        return info
    }

    /// `GET /v1/projects`: the names that group sessions.
    public func projects() async throws -> [Project] {
        try await send(request("/v1/projects"), as: [Project].self)
    }

    /// Retain the ID when retrying a create whose reply may have been lost.
    public func createProject(id: String, name: String) async throws -> Project {
        let body = try JSONSerialization.data(withJSONObject: [
            "definition": ["id": id, "name": name],
            "previous": NSNull(),
        ])
        do {
            return try await send(request("/v1/projects/\(id)", method: "PUT", body: body), as: Project.self)
        } catch let error as EvError where error.status == 409 && error.code == "conflict" {
            if let existing = try? await projects().first(where: { $0.id == id && $0.name == name }) {
                return existing
            }
            throw error
        }
    }

    public func sessions() async throws -> [SessionInfo] {
        try await send(request("/v1/sessions"), as: [SessionInfo].self)
    }

    public func session(_ id: String) async throws -> SessionInfo {
        try await send(request("/v1/sessions/\(id)"), as: SessionInfo.self)
    }

    /// Where a new session works on its machine.
    public enum Place: Hashable, Sendable {
        /// A persistent folder the server allocates for the session.
        case ownFolder
        case directory(String)
    }

    /// Creates a session on this server's machine.
    public func createSession(
        id: String = EvID.make(),
        place: Place,
        project: String? = nil,
        permissions: String? = nil,
        provider: String? = nil,
        model: String? = nil,
        effort: String? = nil
    ) async throws -> SessionInfo {
        struct Body: Encodable {
            var projectID: String?
            var id: String
            var cwd: String
            var general: Bool?
            var permissions: String?
            var provider: String?
            var model: String?
            var effort: String?

            enum CodingKeys: String, CodingKey {
                case projectID = "project_id"
                case id, cwd, general, permissions, provider, model, effort
            }
        }
        let nonempty = { (s: String?) in s.flatMap { $0.isEmpty ? nil : $0 } }
        var body = Body(
            projectID: nonempty(project), id: id, cwd: "",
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
        guard session.id == id else {
            throw EvError(status: 502, code: "invalid_result", message: "The server answered with another session")
        }
        return session
    }

    /// `GET /v1/sessions/{id}/file`: a text file of the session, by its
    /// path in the session's directory.
    public func file(_ session: String, path: String) async throws -> FileContent {
        let query = [URLQueryItem(name: "path", value: path)]
        return try await send(request("/v1/sessions/\(session)/file", query: query), as: FileContent.self)
    }

    /// `GET /v1/models`: the default provider's models and efforts.
    public func catalog() async throws -> Catalog {
        try await send(request("/v1/models"), as: Catalog.self)
    }

    /// Runs one command. Normally `seq` is the journal high-water mark
    /// sampled after handling, not a record ID, proof of a write, or turn
    /// outcome. Correlate submitted inputs by ID instead.
    /// `meta.change` returns its metadata record's sequence even on replay.
    /// `project.move` samples under the manager's session lock and can
    /// return a later sequence than the original association on replay.
    @discardableResult
    public func command(_ session: String, _ command: Command) async throws -> UInt64 {
        try await commandReceipt(session, command).seq ?? 0
    }

    public struct CommandReceipt: Decodable, Sendable {
        public let seq: UInt64?
        public let lineage: String?
        public let input: InputReceipt?
        let hasLineage: Bool

        enum CodingKeys: String, CodingKey { case seq, lineage, input }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            seq = try c.decodeIfPresent(UInt64.self, forKey: .seq)
            lineage = try c.decodeIfPresent(String.self, forKey: .lineage)
            hasLineage = c.contains(.lineage)
            if c.contains(.input) {
                input = try c.decode(InputReceipt.self, forKey: .input)
            } else {
                input = nil
            }
        }
    }

    public struct InputReceipt: Decodable, Sendable {
        public let id: String
        public let seq: UInt64
    }

    public func commandReceipt(_ session: String, _ command: Command) async throws -> CommandReceipt {
        let data = try JSONEncoder().encode(command)
        let r = request("/v1/sessions/\(session)/commands", method: "POST", body: data)
        let receipt = try await send(r, as: CommandReceipt.self)
        let details = command.inputDetails
        if details?.nonblank == true, receipt.hasLineage,
           receipt.lineage?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty != false
        {
            throw EvError(status: 502, code: "invalid_result", message: "The server omitted the lineage")
        }
        if details?.nonblank == true, let expected = details?.lineage,
           let lineage = receipt.lineage, lineage != expected
        {
            throw EvError(status: 502, code: "invalid_result", message: "The server answered with another lineage")
        }
        if let input = receipt.input {
            guard input.id == details?.id, input.seq > 0,
                  let seq = receipt.seq, input.seq <= seq,
                  let lineage = receipt.lineage, !lineage.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
                  details?.lineage.map({ $0 == lineage }) ?? true
            else {
                throw EvError(status: 502, code: "invalid_result", message: "The server answered with an invalid input receipt")
            }
        } else if details?.nonblank == true && (details?.guarded == true || receipt.hasLineage) {
            throw EvError(status: 502, code: "invalid_result", message: "The server omitted the input receipt")
        }
        return receipt
    }

    /// Takes control first when another client holds it, then runs the
    /// command: a phone acts for the same person as the desktop. Only the
    /// server's own refusal, a 409 `not_controller`, says nothing was done:
    /// any other answer is passed on, never followed by a second command.
    ///
    /// A stop of a named turn, an approval decision and an answer take
    /// control only with themselves (#1567, #1500): one the server
    /// refuses, as stale, leaves the controller as it was, and one already
    /// sent that way is never followed by a claim.
    @discardableResult
    public func commandClaiming(_ session: String, _ command: Command) async throws -> UInt64 {
        try await commandReceiptClaiming(session, command).seq ?? 0
    }

    public func commandReceiptClaiming(_ session: String, _ command: Command) async throws -> CommandReceipt {
        do {
            return try await commandReceipt(session, command)
        } catch let e as EvError where e.status == 409 && e.code == "not_controller" {
            if command.takesControl {
                throw e
            }
            if let guarded = command.takingControl {
                return try await commandReceipt(session, guarded)
            }
            if let incarnation = command.claimIncarnation {
                try await self.command(session, .claimControlGuarded(expectedIncarnation: incarnation))
            } else {
                try await self.command(session, .claimControl)
            }
            return try await commandReceipt(session, command)
        }
    }

    /// Uploads an image without checking the session incarnation.
    public func uploadBlob(_ session: String, data: Data, mime: String, name: String) async throws -> Attachment {
        try await postBlob("/v1/sessions/\(session)/blobs", data: data, mime: mime, name: name)
    }

    /// Uploads only to the selected session on a server advertising `session-inputs-v2`.
    public func uploadBlob(
        _ session: String, expectedIncarnation: String, data: Data, mime: String, name: String
    ) async throws -> Attachment {
        for id in [session, expectedIncarnation] {
            guard !id.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
                  id != ".", id != "..", !id.contains("/"), !id.contains("\\") else {
                throw EvError(status: 400, code: "invalid_id", message: "Invalid session ID or incarnation.")
            }
        }
        let path = "/v1/sessions/\(session)/incarnations/\(expectedIncarnation)/blobs"
        return try await postBlob(path, data: data, mime: mime, name: name)
    }

    private func postBlob(_ path: String, data: Data, mime: String, name: String) async throws -> Attachment {
        var a = try await send(
            request(path, method: "POST", body: data, contentType: mime),
            as: Attachment.self
        )
        a.name = name
        return a
    }

    /// `GET /v1/sessions/{id}/blobs/{ref}`: the bytes of an image sent
    /// with a message, as uploaded. A ref is the bytes' SHA-256 in hex;
    /// anything else is refused here, before it can name another path.
    public func blob(_ id: String, ref: String) async throws -> Data {
        guard !ref.isEmpty, ref.count <= 64, ref.allSatisfy(\.isHexDigit) else {
            throw EvError(status: 400, code: "invalid_ref", message: "Not an attachment ref.")
        }
        let (data, response) = try await session.data(for: request("/v1/sessions/\(id)/blobs/\(ref)"))
        try Self.check(response, data)
        // the server stores at most this much for one attachment.
        guard data.count <= Attachable.bytes else {
            throw EvError(status: 502, code: "blob_too_large", message: "The attachment is larger than allowed.")
        }
        return data
    }

    /// Creates session `id` as a fork of `session`, holding its
    /// conversation through the message recorded at `seq`. The fork works
    /// in the origin's directory: the conversation is copied, the files
    /// are shared. Asking again with the same id and seq returns the fork.
    public func fork(_ session: String, id: String, at seq: UInt64, expectedIncarnation: String? = nil) async throws -> SessionInfo {
        struct Body: Encodable {
            var id: String
            var seq: UInt64
            var expectedIncarnation: String?
            enum CodingKeys: String, CodingKey { case id, seq; case expectedIncarnation = "expected_incarnation" }
        }
        let body = try JSONEncoder().encode(Body(id: id, seq: seq, expectedIncarnation: expectedIncarnation))
        return try await send(
            request("/v1/sessions/\(session)/forks", method: "POST", body: body),
            as: SessionInfo.self
        )
    }

    /// Fetches the closed fence at a UTF-8 offset in a recorded message.
    public func visualPreview(_ locator: VisualPreviewLocator) async throws -> PreviewPNG {
        let r = request("/v1/sessions/\(locator.session)/visual-preview", query: locator.query)
        return try await previewPNG(r, size: locator.size)
    }

    /// Renders a closed Mermaid fence from a GitHub discussion.
    public func mermaidPreview(
        _ source: Data, size: VisualPreviewLocator.Size, theme: VisualPreviewLocator.Theme
    ) async throws -> PreviewPNG {
        let r = request(
            "/v1/mermaid-preview", method: "POST",
            query: [.init(name: "size", value: size.rawValue), .init(name: "theme", value: theme.rawValue)],
            body: source, contentType: "text/plain; charset=utf-8"
        )
        return try await previewPNG(r, size: size)
    }

    private func previewPNG(_ request: URLRequest, size: VisualPreviewLocator.Size) async throws -> PreviewPNG {
        var r = request
        r.setValue("image/png", forHTTPHeaderField: "Accept")
        r.cachePolicy = .reloadIgnoringLocalCacheData
        let (data, response) = try await session.data(for: r)
        try Self.check(response, data)
        return try PreviewPNG(data, mime: response.mimeType, maxSide: size.maxSide)
    }

    /// `PUT /v1/sessions/{id}/archive`; with `expectedTurn`, only if that
    /// is still the session's turn (`""`: none).
    /// With `expectedIncarnation`, only that life of the session.
    public func archive(
        _ session: String,
        expectedTurn: String? = nil,
        expectedIncarnation: String? = nil,
        stopChildren: StopChildren? = nil
    ) async throws {
        struct Body: Encodable {
            var expectedTurn: String?
            var expectedIncarnation: String?
            var stopChildren: StopChildren?
            enum CodingKeys: String, CodingKey {
                case expectedTurn = "expected_turn"
                case expectedIncarnation = "expected_incarnation"
                case stopChildren = "stop_children"
            }
        }
        let body = try JSONEncoder().encode(
            Body(expectedTurn: expectedTurn, expectedIncarnation: expectedIncarnation, stopChildren: stopChildren)
        )
        let r = request("/v1/sessions/\(session)/archive", method: "PUT", body: body)
        let (data, response) = try await self.session.data(for: r)
        try Self.check(response, data)
    }
}

/// What `GET /v1/sessions` answered.
public struct SessionList: Sendable {
    /// The sessions; nil when the server said the list is as it was at
    /// the tag it was asked with, and sent none.
    public var sessions: [SessionInfo]?
    /// The server's name for this state of the list, to ask with next
    /// time; nil from a server that gives none.
    public var tag: String?

    public init(sessions: [SessionInfo]?, tag: String?) {
        self.sessions = sessions
        self.tag = tag
    }
}

public extension EvClient {
    /// `GET /v1/sessions`, unless the list is still as it was at `tag`:
    /// the server then answers 304 with no body, and nothing is decoded.
    /// A poll brings the same list most times, and a list of a thousand
    /// sessions is a thousand rows to decode each time. A tag belongs to
    /// the client that was given it: another one's credentials may show
    /// another list.
    func sessions(unless tag: String?) async throws -> SessionList {
        var r = request("/v1/sessions")
        // the 304 is ours to see: left to its own cache, the URL session
        // asks the same way and hands back the body it kept, to be decoded
        // again. it also keeps one cache for every client of the app.
        r.cachePolicy = .reloadIgnoringLocalCacheData
        if let tag {
            r.setValue(tag, forHTTPHeaderField: "If-None-Match")
        }
        let (data, response) = try await session.data(for: r)
        let http = response as? HTTPURLResponse
        if let tag, http?.statusCode == 304 {
            return SessionList(sessions: nil, tag: tag)
        }
        try Self.check(response, data)
        return try SessionList(
            sessions: JSONDecoder().decode([SessionInfo].self, from: data),
            tag: http?.value(forHTTPHeaderField: "ETag")
        )
    }
}

/// How long a follower waits before it asks for its stream again: a little
/// at first, twice as long after each attempt that did not catch up, to a
/// few seconds.
struct Backoff {
    private var wait = 0.2 ... 0.4

    /// The range to wait within now; the one after it is twice as long.
    mutating func next() -> ClosedRange<Double> {
        defer { wait = min(wait.lowerBound * 2, 2.5) ... min(wait.upperBound * 2, 5) }
        return wait
    }

    /// Jittered, so the followers of one server do not return together.
    static let sleep: @Sendable (ClosedRange<Double>) async -> Void = {
        try? await Task.sleep(for: .seconds(Double.random(in: $0)))
    }
}

/// `GET /v1/models`: what the server can run sessions on.
public struct Catalog: Decodable, Sendable {
    /// The default provider's models and efforts.
    public var models: [String]
    public var efforts: [String]
    /// Every provider the server knows, each with its own models.
    public var providers: [Provider]

    public struct Provider: Decodable, Sendable, Identifiable {
        public var name: String
        public var models: [String]
        public var efforts: [String]
        /// The efforts of a model, where they differ from the provider's.
        public var modelEfforts: [String: [String]]

        public var id: String {
            name
        }

        /// The efforts `model` can run at.
        public func efforts(for model: String) -> [String] {
            modelEfforts[model] ?? efforts
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            name = c.lenient(.name, "")
            models = c.lenient(.models, [])
            efforts = c.lenient(.efforts, [])
            modelEfforts = c.lenient(.modelEfforts, [:])
        }

        enum CodingKeys: String, CodingKey {
            case name, models, efforts
            case modelEfforts = "model_efforts"
        }
    }

    /// A server that said nothing of what it offers.
    public init() {
        (models, efforts, providers) = ([], [], [])
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        models = c.lenient(.models, [])
        efforts = c.lenient(.efforts, [])
        providers = c.lenient(.providers, [])
    }

    enum CodingKeys: String, CodingKey { case models, efforts, providers }
}

public extension EvError {
    /// The server refused because another client controls the session, or
    /// because a delegated approval needs control taken first.
    var refusesControl: Bool {
        status == 409 && (code == "not_controller" || message.contains("take control explicitly"))
    }
}
