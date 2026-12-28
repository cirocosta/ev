import Foundation

/// The live voice room a session's server holds with Codex for a phone:
/// the phone has the microphone and the speaker, the server has the
/// provider. See docs/voice-room-protocol.md.
public enum LiveRoom {
    public static let version = 1
    public static let format = "pcm_s16le_24000_mono_20ms"
    public static let sampleRate = 24000.0
    /// The samples of one packet: 20 ms.
    public static let samples = 480
    static let header = 16
    public static let packetBytes = header + samples * 2

    /// An identity within one session on one server.
    public struct Identity: Hashable, Sendable {
        public let room: String
        public let generation: UInt64

        public init(room: String, generation: UInt64) {
            self.room = room
            self.generation = generation
        }
    }

    public struct LineKey: Hashable, Sendable {
        public let room: Identity
        public let id: String

        public init(room: Identity, id: String) {
            self.room = room
            self.id = id
        }
    }

    /// A room as the server last described it.
    public struct Snapshot: Decodable, Sendable, Equatable {
        public var room: String
        public var generation: UInt64
        public var state: State
        public var muted: Bool
        public var epoch: UInt64
        public var captureEpoch: UInt64?
        public var error: String?
        /// Why the room stopped, when the server names it: `media_lost`
        /// for a media socket that dropped, as a network change does.
        public var cause: String?
        public var transcripts: [Line]
        /// The server's name for all of the above: a status asked with it
        /// is answered briefly when nothing changed.
        public var revision: UInt64

        /// Over because its sound was cut off, not ended: a room to offer
        /// to join again.
        public var lostMedia: Bool {
            state.isOver && cause == "media_lost"
        }

        /// The size of the answer this was read from, for the record of
        /// what polling costs; 0 when nobody measured.
        public internal(set) var bytes = 0

        public var identity: Identity {
            Identity(room: room, generation: generation)
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            room = c.lenient(.room, "")
            generation = c.lenient(.generation, 0)
            state = State(rawValue: c.lenient(.state, "")) ?? .connecting
            muted = c.lenient(.muted, false)
            epoch = c.lenient(.epoch, 0)
            captureEpoch = c.lenient(.captureEpoch, nil)
            error = c.lenient(.error, nil)
            cause = c.lenient(.cause, nil)
            transcripts = c.lenient(.transcripts, [])
            // required: a success without it is not a snapshot, and would
            // otherwise read as an old revision and hide a broken room.
            revision = try c.decode(UInt64.self, forKey: .revision)
        }

        enum CodingKeys: String, CodingKey {
            case room, generation, state, muted, epoch, error, cause, transcripts, revision
            case captureEpoch = "capture_epoch"
        }
    }

    public enum State: String, Sendable {
        case connecting, ready, listening, speaking, muted, ending, ended, error

        /// Over for good: another room takes a new act of the person's.
        public var isOver: Bool {
            self == .ended || self == .error || self == .ending
        }

        /// The provider, the session and the media are all there.
        public var isJoined: Bool {
            self == .ready || self == .listening || self == .speaking || self == .muted
        }
    }

    /// What is being said, for display while the room lasts. The session's
    /// feed is the record.
    public struct Line: Decodable, Sendable, Identifiable, Equatable {
        public var id: String
        public var mine: Bool
        public var text: String
        public var final: Bool

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            id = c.lenient(.id, "")
            mine = c.lenient(.role, "") == "user"
            text = c.lenient(.text, "")
            final = c.lenient(.final, false)
        }

        enum CodingKeys: String, CodingKey { case id, role, text, final }
    }

    /// One 20 ms of sound on the wire, either way.
    public struct Packet: Equatable, Sendable {
        public var sequence: UInt64
        /// Capture or playback epoch, according to the direction.
        public var epoch: UInt64
        /// 480 samples, signed 16-bit, little-endian.
        public var audio: Data

        public init(sequence: UInt64, epoch: UInt64 = 0, audio: Data) {
            self.sequence = sequence
            self.epoch = epoch
            self.audio = audio
        }

        public init?(_ data: Data) {
            guard data.count == LiveRoom.packetBytes else { return nil }
            self = data.withUnsafeBytes { (bytes: UnsafeRawBufferPointer) in
                let sequence = UInt64(littleEndian: bytes.loadUnaligned(as: UInt64.self))
                let epoch = UInt64(littleEndian: bytes.loadUnaligned(fromByteOffset: 8, as: UInt64.self))
                let pcm = UnsafeRawBufferPointer(rebasing: bytes[LiveRoom.header...])
                return Self(sequence: sequence, epoch: epoch, audio: Data(pcm))
            }
        }

        /// Nil when the audio is not exactly one packet's worth.
        public var data: Data? {
            guard audio.count == LiveRoom.samples * 2 else { return nil }
            var out = Data(capacity: LiveRoom.packetBytes)
            withUnsafeBytes(of: sequence.littleEndian) { out.append(contentsOf: $0) }
            withUnsafeBytes(of: epoch.littleEndian) { out.append(contentsOf: $0) }
            out.append(audio)
            return out
        }
    }

    /// Which playback packets are played. A cut-in opens a new epoch:
    /// what was queued of the old one is dropped, and what still arrives
    /// of it is not played. A packet is never played twice or out of turn.
    public struct Gate: Sendable {
        public private(set) var epoch: UInt64 = 0
        private var last: UInt64 = 0
        private var floor: UInt64 = 0

        public init() {}

        public enum Verdict: Equatable, Sendable {
            case play
            /// Play it, after dropping what is queued: it opens an epoch.
            case flushThenPlay
            case drop
        }

        /// The person cut in: nothing of this stretch is played any
        /// more, whatever still arrives of it. Only what the server sends
        /// after it has heard of the cut, under a newer epoch, is.
        public mutating func cut() {
            floor = epoch + 1
        }

        public mutating func admit(_ packet: Packet) -> Verdict {
            guard packet.sequence > last, packet.epoch >= max(epoch, floor) else { return .drop }
            last = packet.sequence
            if packet.epoch > epoch {
                epoch = packet.epoch
                return .flushThenPlay
            }
            return .play
        }

        /// Takes an epoch the server reported; true when it is newer, and
        /// what is queued must be dropped.
        public mutating func adopt(_ reported: UInt64) -> Bool {
            guard reported > epoch else { return false }
            epoch = reported
            return true
        }
    }
}

public extension LiveRoom {
    /// What asking for the room's status cost so far, and how often the
    /// answer was the one before it: the measure of what a quiet room
    /// spends to learn nothing. Kept only while diagnostics are on: it
    /// holds and compares a whole snapshot each poll.
    /// A status answered `{"unchanged":true}`: read only when it is that
    /// short, so a full snapshot is decoded once.
    static func isUnchanged(_ data: Data) -> Bool {
        struct Brief: Decodable {
            var unchanged: Bool
        }
        guard data.count < 64 else { return false }
        return (try? JSONDecoder().decode(Brief.self, from: data))?.unchanged == true
    }

    struct Traffic: Sendable {
        public private(set) var polls = 0
        /// Answers equal to the one before in everything they say.
        public private(set) var unchanged = 0
        /// The size of the answers' bodies.
        public private(set) var bytes = 0
        private var last: Snapshot?

        public init() {}

        public mutating func note(_ snapshot: Snapshot) {
            polls += 1
            bytes += snapshot.bytes
            // what the room says, not how many bytes said it.
            var said = snapshot
            said.bytes = 0
            if said == last {
                unchanged += 1
            } else {
                last = said
            }
        }

        public var summary: String {
            "polls=\(polls) unchanged=\(unchanged) bytes=\(bytes)"
        }
    }

    /// Tracks the voice's finalized lines across snapshots of one room.
    struct Finals: Sendable {
        public struct Said: Sendable, Equatable {
            public let key: LineKey
            public let text: String
        }

        private var finished: Set<String> = []

        public init() {}

        /// Lines that finished for the first time, in window order.
        public mutating func note(_ window: [Line], room: Identity) -> [Said] {
            var said: [Said] = []
            for line in window where !line.mine && line.final && !line.id.isEmpty && !finished.contains(line.id) {
                let text = line.text.trimmingCharacters(in: .whitespacesAndNewlines)
                guard !text.isEmpty else { continue }
                finished.insert(line.id)
                said.append(Said(key: LineKey(room: room, id: line.id), text: text))
            }
            return said
        }
    }
}

public extension LiveRoom {
    /// How the page that starts a session offers a room, where there is
    /// no session yet to hold one.
    enum Offer: Equatable, Sendable {
        /// No way in is drawn.
        case absent
        /// Drawn, and not to be tapped now.
        case held
        case ready
    }

    /// The offer for a machine; one that has not `answered` yet is not
    /// offered a room: a session made for a conversation that cannot
    /// start would be an empty session. A conversation starts from an
    /// empty field, as in a session: once words are typed the way in steps
    /// aside, and the card is about them. `busy` is another microphone
    /// listening, or a session already on its way.
    static func offer(answered: Bool, draft: String, busy: Bool) -> Offer {
        guard answered, draft.isEmpty else { return .absent }
        return busy ? .held : .ready
    }

    /// What becomes of a request for a room made away from the page, by
    /// a link.
    enum Request: Equatable, Sendable {
        /// The machine has not answered: its answer decides.
        case waits
        case starts
        /// Nobody answers: said, and the request is over.
        case refused
    }

    /// `answered` as in `offer`. `unreachable` is a machine that
    /// failed to answer, or none to ask: a request that waited on it, or
    /// tried it on what it said before, could open a microphone long
    /// after the tap, when it answers.
    static func request(answered: Bool, unreachable: Bool) -> Request {
        if unreachable {
            return .refused
        }
        return answered ? .starts : .waits
    }
}

/// A room held on a server: what names it in every request about it.
public struct RoomKey: Sendable, Equatable {
    public var session: String
    public var room: String
    public var generation: UInt64
    /// The attachment's secret: never logged, never kept.
    public var attempt: String

    public init(session: String, room: String, generation: UInt64, attempt: String) {
        self.session = session
        self.room = room
        self.generation = generation
        self.attempt = attempt
    }

    fileprivate func check(_ snapshot: LiveRoom.Snapshot) throws {
        guard room == snapshot.room, generation == snapshot.generation else {
            throw EvError(status: 502, code: "invalid_result", message: "The server answered for another voice room.")
        }
    }
}

/// Read the echoed attempt with the snapshot, but keep it out of
/// transcript state, diagnostics and errors. A bad admission reply
/// still needs release by the original attempt.
private struct RoomReply: Decodable {
    let snapshot: LiveRoom.Snapshot
    let attempt: String

    init(from decoder: Decoder) throws {
        enum Key: CodingKey { case attempt }
        attempt = try decoder.container(keyedBy: Key.self).lenient(.attempt, "")
        snapshot = try LiveRoom.Snapshot(from: decoder)
    }

    static func read(_ data: Data, attempt: String) throws -> LiveRoom.Snapshot {
        let reply = try JSONDecoder().decode(Self.self, from: data)
        let value = reply.snapshot
        guard !attempt.isEmpty, reply.attempt == attempt,
              !value.room.isEmpty, value.room != ".", value.room != "..",
              value.generation > 0, value.epoch > 0
        else {
            throw EvError(status: 502, code: "invalid_result", message: "Invalid voice room identity.")
        }
        return value
    }
}

public extension EvClient {
    private func roomRequest(
        _ session: String, _ suffix: String, attempt: String, method: String = "GET",
        query: [URLQueryItem] = [], body: Data? = nil
    ) -> URLRequest {
        var r = request("/v1/sessions/\(session)/voice/rooms\(suffix)", method: method, query: query, body: body)
        r.setValue(attempt, forHTTPHeaderField: "X-Ev-Voice-Attempt")
        r.cachePolicy = .reloadIgnoringLocalCacheData
        return r
    }

    private func roomData(_ r: URLRequest) async throws -> Data {
        // a room is on the session's own server: a redirect is refused.
        let (data, response) = try await URLSession.shared.data(for: r, delegate: NoRedirect())
        try Self.check(response, data)
        return data
    }

    /// Asks for a room for `session`. `attempt` is a fresh lowercase UUID
    /// for each time the person starts one.
    func openRoom(session: String, attempt: String) async throws -> (RoomKey, LiveRoom.Snapshot) {
        let body = try JSONSerialization.data(withJSONObject: [
            "attempt": attempt, "version": LiveRoom.version, "format": LiveRoom.format,
        ])
        let data = try await roomData(roomRequest(session, "", attempt: attempt, method: "POST", body: body))
        let snapshot = try RoomReply.read(data, attempt: attempt)
        let key = RoomKey(session: session, room: snapshot.room, generation: snapshot.generation, attempt: attempt)
        return (key, snapshot)
    }

    /// The room's status. Given the snapshot last read, the server answers
    /// briefly when nothing changed since its revision, and that snapshot
    /// is kept.
    func room(_ key: RoomKey, kept: LiveRoom.Snapshot? = nil) async throws -> LiveRoom.Snapshot {
        if let kept {
            try key.check(kept)
        }
        let since = kept.map { [URLQueryItem(name: "since", value: String($0.revision))] } ?? []
        let data = try await roomData(roomRequest(key.session, "/\(key.room)", attempt: key.attempt, query: since))
        if var kept, LiveRoom.isUnchanged(data) {
            kept.bytes = data.count
            return kept
        }
        var snapshot = try RoomReply.read(data, attempt: key.attempt)
        try key.check(snapshot)
        snapshot.bytes = data.count
        return snapshot
    }

    /// `mute`, `unmute` or `interrupt`.
    @discardableResult
    func controlRoom(_ key: RoomKey, _ action: String) async throws -> LiveRoom.Snapshot {
        let body = try JSONSerialization.data(withJSONObject: ["generation": key.generation, "action": action])
        var r = roomRequest(key.session, "/\(key.room)/control", attempt: key.attempt, method: "POST", body: body)
        r.timeoutInterval = 5
        let snapshot = try await RoomReply.read(roomData(r), attempt: key.attempt)
        try key.check(snapshot)
        return snapshot
    }

    func endRoom(_ key: RoomKey) async throws {
        let query = [URLQueryItem(name: "generation", value: String(key.generation))]
        _ = try await roomData(roomRequest(
            key.session,
            "/\(key.room)",
            attempt: key.attempt,
            method: "DELETE",
            query: query
        ))
    }

    /// Releases whatever room the server admitted under `attempt`, even
    /// one still connecting or unattached, and keeps that attempt from
    /// ever being admitted after; it answers once no room is held for it.
    /// True only for `204`, the server's receipt that no room is held for
    /// the attempt and none will be admitted for it; any other answer, a
    /// `404` or another success included, or no answer, is no receipt.
    func releaseRoom(session: String, attempt: String) async -> Bool {
        let r = roomRequest(session, "", attempt: attempt, method: "DELETE")
        let answer = try? await URLSession.shared.data(for: r, delegate: NoRedirect())
        guard let (_, response) = answer else { return false }
        return (response as? HTTPURLResponse)?.statusCode == 204
    }

    /// The request that upgrades to the room's media socket.
    func roomMedia(_ key: RoomKey) -> URLRequest {
        let query = [URLQueryItem(name: "generation", value: String(key.generation))]
        var r = roomRequest(key.session, "/\(key.room)/media", attempt: key.attempt, query: query)
        if let url = r.url, var parts = URLComponents(url: url, resolvingAgainstBaseURL: false) {
            parts.scheme = parts.scheme == "https" ? "wss" : "ws"
            r.url = parts.url
        }
        return r
    }
}

/// Refuses to follow a redirect.
public final class NoRedirect: NSObject, URLSessionTaskDelegate, Sendable {
    override public init() {}

    public func urlSession(
        _: URLSession, task _: URLSessionTask, willPerformHTTPRedirection _: HTTPURLResponse,
        newRequest _: URLRequest
    ) async -> URLRequest? {
        nil
    }
}
