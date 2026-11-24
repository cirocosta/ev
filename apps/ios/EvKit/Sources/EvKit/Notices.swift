import Foundation

/// One notification of `GET /v1/notifications/events`, mirroring
/// `Notification` in crates/ev-store/src/notify.rs; only the fields the
/// app reads.
public struct Notice: Decodable, Hashable, Sendable {
    /// The slot, such as `session/<id>`: one per session, reused by each
    /// question and approval it asks in turn.
    public var id: String
    /// `approval`, `question`, `goal`, `failed`, `finished`, ...
    public var kind: String
    public var title: String
    public var detail: String
    /// The session it is about.
    public var session: String
    /// What the slot says now, such as `question:<id>`: a new question in
    /// the same slot is a new state.
    public var state: String
    /// What a client did about it, empty while nothing was.
    public var done: String

    public init(from decoder: Decoder) throws {
        struct Target: Decodable {
            var session: String?
        }
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = c.lenient(.id, "")
        kind = c.lenient(.kind, "")
        title = c.lenient(.title, "")
        detail = c.lenient(.detail, "")
        session = c.lenient(.target, Target(session: nil)).session ?? ""
        state = c.lenient(.state, "")
        done = c.lenient(.done, "")
    }

    enum CodingKeys: String, CodingKey { case id, kind, title, detail, target, state, done }

    /// A question or approval that waits on a person, as no client has
    /// acted on it.
    public var needsYou: Bool {
        ask != nil && done.isEmpty && !session.isEmpty
    }

    /// What it waits on, by the id its state names.
    public var ask: SessionLink.Ask? {
        let parts = state.split(separator: ":", maxSplits: 1).map(String.init)
        guard parts.count == 2, !parts[1].isEmpty, parts[0] == kind else { return nil }
        switch kind {
        case "question": return .question(parts[1])
        case "approval": return .approval(parts[1])
        default: return nil
        }
    }
}

/// One frame of the notification stream.
public enum NoticeFrame: Sendable, Equatable {
    /// Every notification there is, first on each connection.
    case snapshot([Notice])
    case upsert(Notice)
    case remove(String)

    /// Nil for a ping and for a type this app does not know.
    init?(line: Data) throws {
        struct Wire: Decodable {
            var type: String
            var notifications: [Notice]?
            var notification: Notice?
            var id: String?
        }
        let wire = try JSONDecoder().decode(Wire.self, from: line)
        switch wire.type {
        case "snapshot": self = .snapshot(wire.notifications ?? [])
        case "upsert":
            guard let notice = wire.notification else { return nil }
            self = .upsert(notice)
        case "remove":
            guard let id = wire.id else { return nil }
            self = .remove(id)
        default: return nil
        }
    }
}

public extension EvClient {
    /// The server's notifications: a snapshot, then their changes, again
    /// from a snapshot after each reconnect. Lines are read and decoded
    /// here, off the reader's actor. Ends when the server refuses the
    /// stream for good; cancel the task to stop.
    func notices() -> AsyncStream<NoticeFrame> {
        AsyncStream { continuation in
            let task = Task {
                var backoff = Backoff()
                var attempt = 0
                while !Task.isCancelled {
                    if attempt > 0 {
                        await pause(backoff.next())
                    }
                    attempt += 1
                    do {
                        var r = request("/v1/notifications/events")
                        r.timeoutInterval = 45
                        let (bytes, response) = try await streams.bytes(for: r)
                        if let http = response as? HTTPURLResponse, http.statusCode != 200 {
                            var data = Data()
                            for try await b in bytes {
                                data.append(b)
                            }
                            try Self.check(response, data)
                        }
                        for try await line in bytes.lines where !line.isEmpty {
                            // a line this app cannot read is passed over: a
                            // reconnect brings a snapshot that holds it.
                            guard let frame = try? NoticeFrame(line: Data(line.utf8)) else { continue }
                            if case .snapshot = frame {
                                backoff = Backoff()
                            }
                            continuation.yield(frame)
                        }
                    } catch let e as EvError where [401, 403, 404].contains(e.status) {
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
}

/// Folds one server's notification stream into what newly waits on a
/// person. A question or approval is raised once, by its slot and state:
/// a reconnect's snapshot brings back what was already raised, and only
/// what arrived while it was away is new. The first snapshot raises
/// nothing, as what waited before the app looked is on its lists.
public struct NoticeFold: Sendable {
    /// The notifications there are now, by slot.
    public private(set) var current: [String: Notice] = [:]
    private var raised: Set<String> = []
    private var primed = false

    public init() {}

    /// Applies one frame and gives what newly waits on a person.
    public mutating func apply(_ frame: NoticeFrame) -> [Notice] {
        switch frame {
        case let .snapshot(notices):
            current = Dictionary(notices.map { ($0.id, $0) }) { $1 }
            let fresh = notices.filter { $0.needsYou && raised.insert(Self.key($0)).inserted }
            defer { primed = true }
            return primed ? fresh : []
        case let .upsert(notice):
            current[notice.id] = notice
            return notice.needsYou && raised.insert(Self.key(notice)).inserted ? [notice] : []
        case let .remove(id):
            current[id] = nil
            return []
        }
    }

    /// The notification in `slot` still waits on a person in `state`.
    public func waits(_ slot: String, state: String) -> Bool {
        current[slot].map { $0.state == state && $0.needsYou } ?? false
    }

    private static func key(_ notice: Notice) -> String {
        notice.id + "\u{0}" + notice.state
    }
}
