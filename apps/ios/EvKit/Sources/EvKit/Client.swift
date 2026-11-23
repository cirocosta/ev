import Foundation

/// The API version this client speaks; see crates/ev-protocol/src/lib.rs.
public let evAPIVersion = 9

/// Where a server listens and how to prove who we are.
public struct Endpoint: Codable, Hashable, Sendable {
    /// For example `http://127.0.0.1:7448` or a tailnet address.
    public var baseURL: URL
    /// The contents of `$EV_STATE/server-token`; empty on the tailnet.
    public var token: String

    public init(baseURL: URL, token: String) {
        self.baseURL = baseURL
        self.token = token
    }
}

public struct EvError: Error, LocalizedError, Sendable {
    public var status: Int
    /// The stable code to branch on, such as `not_controller`.
    public var code: String
    public var message: String

    public init(status: Int, code: String, message: String) {
        self.status = status
        self.code = code
        self.message = message
    }

    public var errorDescription: String? {
        message.isEmpty ? "HTTP \(status)" : message
    }

    /// The server itself refused the request, and so recorded nothing: a
    /// client error that carries one of its codes. A gateway's 502 or 504,
    /// a page of HTML, or a server error says nothing of the kind: the
    /// request may have been recorded before the answer was lost.
    public var isRefusal: Bool {
        (400 ..< 500).contains(status) && !code.isEmpty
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
    private let session: URLSession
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

    private func send<T: Decodable>(_ r: URLRequest, as _: T.Type) async throws -> T {
        let (data, response) = try await session.data(for: r)
        try Self.check(response, data)
        return try JSONDecoder().decode(T.self, from: data)
    }

    static func check(_ response: URLResponse, _ data: Data) throws {
        guard let http = response as? HTTPURLResponse else { return }
        guard (200 ..< 300).contains(http.statusCode) else {
            struct Body: Decodable { var error: String?; var code: String? }
            let body = try? JSONDecoder().decode(Body.self, from: data)
            throw EvError(
                status: http.statusCode,
                code: body?.code ?? "",
                message: body?.error ?? HTTPURLResponse.localizedString(forStatusCode: http.statusCode)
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

    public func sessions() async throws -> [SessionInfo] {
        try await send(request("/v1/sessions"), as: [SessionInfo].self)
    }

    public func session(_ id: String) async throws -> SessionInfo {
        try await send(request("/v1/sessions/\(id)"), as: SessionInfo.self)
    }

    /// Creates a session in `cwd` on the server's machine.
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
        return try await send(request("/v1/sessions", method: "POST", body: data), as: SessionInfo.self)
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

    /// Runs one command; the answer is the log's length when the server
    /// recorded it, not the end of the work it starts.
    @discardableResult
    public func command(_ session: String, _ command: Command) async throws -> UInt64 {
        struct Receipt: Decodable { var seq: UInt64? }
        let data = try JSONEncoder().encode(command)
        let r = request("/v1/sessions/\(session)/commands", method: "POST", body: data)
        return try await send(r, as: Receipt.self).seq ?? 0
    }

    /// Takes control first when another client holds it, then runs the
    /// command: a phone acts for the same person as the desktop.
    @discardableResult
    public func commandClaiming(_ session: String, _ command: Command) async throws -> UInt64 {
        do {
            return try await self.command(session, command)
        } catch let e as EvError where e.code == "not_controller" {
            try await self.command(session, .claimControl)
            return try await self.command(session, command)
        }
    }

    /// Uploads an image for `input.submit`.
    public func uploadBlob(_ session: String, data: Data, mime: String, name: String) async throws -> Attachment {
        var a = try await send(
            request("/v1/sessions/\(session)/blobs", method: "POST", body: data, contentType: mime),
            as: Attachment.self
        )
        a.name = name
        return a
    }

    /// Creates session `id` as a fork of `session`, holding its
    /// conversation through the message recorded at `seq`. The fork works
    /// in the origin's directory: the conversation is copied, the files
    /// are shared. Asking again with the same id and seq returns the fork.
    public func fork(_ session: String, id: String, at seq: UInt64) async throws -> SessionInfo {
        struct Body: Encodable { var id: String; var seq: UInt64 }
        let body = try JSONEncoder().encode(Body(id: id, seq: seq))
        return try await send(
            request("/v1/sessions/\(session)/forks", method: "POST", body: body),
            as: SessionInfo.self
        )
    }

    /// Fetches the closed fence at a UTF-8 offset in a recorded message.
    public func visualPreview(_ locator: VisualPreviewLocator) async throws -> PreviewPNG {
        var r = request("/v1/sessions/\(locator.session)/visual-preview", query: locator.query)
        r.setValue("image/png", forHTTPHeaderField: "Accept")
        r.cachePolicy = .reloadIgnoringLocalCacheData
        let (data, response) = try await session.data(for: r)
        try Self.check(response, data)
        return try PreviewPNG(data, mime: response.mimeType, maxSide: locator.size.maxSide)
    }

    public func archive(_ session: String) async throws {
        let r = request("/v1/sessions/\(session)/archive", method: "PUT", body: Data("{}".utf8))
        let (data, response) = try await self.session.data(for: r)
        try Self.check(response, data)
    }

    // MARK: event stream

    /// The session's events after `seq` `after`, then new ones as they
    /// arrive. What this device kept of the log comes first, from disk,
    /// and the server is asked only for what follows it. Reconnects with jittered backoff when the stream ends, and
    /// restarts from zero when the cursor is past the end of the log
    /// (signalled by a `.reset` element). Cancel the task to stop.
    public func follow(_ session: String, after: UInt64 = 0) -> AsyncStream<StreamElement> {
        AsyncStream { continuation in
            let task = Task {
                var position = Position(cursor: after, held: after)
                let key = EventLog.key(base: endpoint.baseURL, session: session)
                if let log {
                    // the stream goes on from where the kept log ends, so
                    // the log stays whole. when that is before `after`,
                    // the records between come again and are passed over
                    // by whoever holds them.
                    let kept = log.kept(key, after: after)
                    for event in kept.events {
                        continuation.yield(.event(event))
                    }
                    position.cursor = kept.cursor
                    position.held = max(after, kept.cursor)
                    position.generation = kept.generation
                }
                var backoff = Backoff()
                var attempt = 0
                while !Task.isCancelled {
                    if attempt > 0 {
                        continuation.yield(.disconnected)
                        await pause(backoff.next())
                    }
                    attempt += 1
                    do {
                        try await stream(session, key: key, from: &position) {
                            // an answer of 200 is not a stream that works: a
                            // proxy can give one and close it, over and over.
                            // only the end of the replay shows the server
                            // was there and had the session.
                            if case let .event(e) = $0, case .live = e.payload {
                                backoff = Backoff()
                            }
                            continuation.yield($0)
                        }
                    } catch let e as EvError where e.code == "undecodable" && position.undecodable >= 3 {
                        // the same line again after reconnecting: report it
                        // instead of following a feed with a hole in it.
                        continuation.yield(.failed(e))
                        break
                    } catch let e as EvError where e.code == "cursor" {
                        (position.cursor, position.held) = (0, 0)
                        // the log that starts now is this follower's to keep.
                        position.generation = log?.forget(key) ?? 0
                        continuation.yield(.reset)
                    } catch let e as EvError where [401, 403, 404].contains(e.status) {
                        continuation.yield(.failed(e))
                        break
                    } catch {
                        if Task.isCancelled {
                            break
                        }
                    }
                }
                continuation.finish()
            }
            continuation.onTermination = { _ in task.cancel() }
        }
    }

    /// Where a follower stands: the last record it asks the server after,
    /// the last one whoever follows already holds, how many times in a
    /// row the next line could not be read, and which kept log its
    /// records go on from.
    struct Position {
        var cursor: UInt64
        /// Above `cursor` when the kept log is shorter than the view:
        /// the server's answer from `cursor` does not say it still has
        /// the records between, only its replay reaching them does.
        var held: UInt64 = 0
        var undecodable = 0
        var generation: UInt64 = 0
    }

    /// Reads one connection of the event stream, yielding what arrives
    /// and advancing `position`, until it ends or fails.
    private func stream(
        _ session: String,
        key: String,
        from position: inout Position,
        yield: (StreamElement) -> Void
    ) async throws {
        var r = request(
            "/v1/sessions/\(session)/events",
            // compact: without the provider's replay items and the text
            // of edits, which this app does not read and which are half of
            // a long log. a server that does not know the view sends all.
            query: [
                URLQueryItem(name: "after", value: String(position.cursor)),
                URLQueryItem(name: "view", value: "compact"),
            ]
        )
        // compressed: a long session's replay is megabytes, and half of
        // that as gzip. the server ends its compression where the replay
        // ends, so the live lines after it are not held back.
        r.timeoutInterval = 45
        let (bytes, response) = try await streams.bytes(for: r)
        if let http = response as? HTTPURLResponse, http.statusCode != 200 {
            var data = Data()
            for try await b in bytes {
                data.append(b)
            }
            try Self.check(response, data)
        }
        yield(.connected)
        // records wait here to be kept: written a batch at a time, and
        // whenever the stream pauses at a line that is not a record.
        var unkept: [(seq: UInt64, line: Data)] = []
        var unkeptBytes = 0
        let generation = position.generation
        defer { log?.keep(key, unkept, in: generation) }
        for try await line in bytes.lines where !line.isEmpty {
            // an unreadable line may be a record: stop here rather than let
            // the next record's seq skip it. unknown types decode as .other.
            guard let event = try? JSONDecoder().decode(Event.self, from: Data(line.utf8)) else {
                position.undecodable += 1
                throw EvError(status: 0, code: "undecodable", message: "the server sent an event this app cannot read")
            }
            position.undecodable = 0
            if case .live = event.payload, position.cursor < position.held {
                // the replay ended before records the view holds: the
                // journal started over since. the view starts over too,
                // as from a cursor past the end, and so does the kept log.
                throw EvError(status: 0, code: "cursor", message: "the session log is shorter than the view's")
            }
            if event.seq > 0 {
                position.cursor = max(position.cursor, event.seq)
                if log != nil {
                    unkept.append((event.seq, Data(line.utf8)))
                    unkeptBytes += line.utf8.count
                }
            }
            if let log, !unkept.isEmpty, event.seq == 0 || unkeptBytes > 256 << 10 {
                log.keep(key, unkept, in: generation)
                unkept = []
                unkeptBytes = 0
            }
            yield(.event(event))
        }
    }

    public enum StreamElement: Sendable {
        case connected
        case disconnected
        /// The log is shorter than our cursor: drop what we hold, the
        /// replay starts from the first record.
        case reset
        case event(Event)
        /// A failure that a reconnect cannot fix, such as a bad token.
        case failed(EvError)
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

        /// Whether `model` can run at `effort`. A model that names no
        /// efforts takes any; a session with no effort has none to keep.
        public func accepts(_ effort: String, for model: String) -> Bool {
            let offered = efforts(for: model)
            return effort.isEmpty || offered.isEmpty || offered.contains(effort)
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
