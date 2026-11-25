import AVFoundation
import EvKit
import Foundation

/// What a live room needs of its server: the room's admission, status and
/// controls, and the socket its sound travels on. The session's own
/// server gives it; a test gives a stand-in, to deliver answers late and
/// out of turn.
protocol RoomLink: Sendable {
    func open(session: String, attempt: String) async throws -> (RoomKey, LiveRoom.Snapshot)
    func status(_ key: RoomKey) async throws -> LiveRoom.Snapshot
    func control(_ key: RoomKey, _ action: String) async throws -> LiveRoom.Snapshot
    /// Ends the room; true once the server confirms it let the room go.
    func end(_ key: RoomKey) async -> Bool
    /// Releases the room admitted under `attempt`, if any, for a room whose
    /// admission answer was lost: true once the server confirms none is
    /// held for it. Nil when the server cannot (`releaseByAttempt`).
    func release(session: String, attempt: String) async -> Bool?
    func socket(_ key: RoomKey) -> any RoomSocket
}

/// The socket a room's sound travels on, either way.
protocol RoomSocket: Sendable {
    /// Sends one packet; `done` says whether it failed.
    func send(_ packet: Data, done: @escaping @Sendable (Bool) -> Void)
    /// The next message; nil for one that is not sound.
    func receive() async throws -> Data?
    func close()
    /// How the far end closed it, for the record.
    var closing: String { get }
}

/// What a live room needs of the phone's microphone and speaker.
protocol RoomSound: AnyObject, Sendable {
    var captured: (@Sendable (UInt64, Data) -> Void)? { get set }
    var failed: (@Sendable (String) -> Void)? { get set }
    /// The system took the sound away: an interruption, or a reset of its
    /// media services. Capture is already shut when this is said.
    var interrupted: (@Sendable () -> Void)? { get set }
    /// The system lets the room have its microphone and speaker.
    var isAvailable: Bool { get }
    var captureEpoch: UInt64? { get set }
    var isSpeaking: Bool { get }
    /// What each half of the sound did so far, for the record.
    var summary: String { get }
    func start() throws
    func stop()
    func play(_ audio: Data)
    func flush()
}

extension RoomAudio: RoomSound {
    var summary: String {
        let (a, short) = (counted, shortfall)
        return "running=\(isRunning) restarts=\(a.restarts) \(a.format) taps=\(a.taps) refused=\(a.refused) "
            + "packets=\(a.packets) loudest=\(String(format: "%.5f", a.loudest)) queued=\(a.queued) "
            + "rendered=\(a.rendered) missed=\(short.misses) starved=\(short.starved)"
    }
}

/// The session's own server as a room's link.
struct ServerLink: RoomLink {
    let client: EvClient

    func open(session: String, attempt: String) async throws -> (RoomKey, LiveRoom.Snapshot) {
        try await client.openRoom(session: session, attempt: attempt)
    }

    func status(_ key: RoomKey) async throws -> LiveRoom.Snapshot {
        try await client.room(key)
    }

    func control(_ key: RoomKey, _ action: String) async throws -> LiveRoom.Snapshot {
        try await client.controlRoom(key, action)
    }

    func end(_ key: RoomKey) async -> Bool {
        do {
            // the server answers once it has let the room go.
            try await client.endRoom(key)
            return true
        } catch let e as EvError where e.status == 404 {
            // already gone.
            return true
        } catch {
            return false
        }
    }

    func release(session: String, attempt: String) async -> Bool? {
        guard let info = try? await client.info() else { return false }
        guard info.capabilities.contains(LiveRoom.releaseByAttempt) else { return nil }
        do {
            try await client.releaseRoom(session: session, attempt: attempt)
            return true
        } catch let e as EvError where e.status == 404 {
            // no such session here: no room of it is held.
            return true
        } catch {
            return false
        }
    }

    func socket(_ key: RoomKey) -> any RoomSocket {
        let task = URLSession(configuration: .ephemeral).webSocketTask(with: client.roomMedia(key))
        task.resume()
        return ServerSocket(task: task)
    }
}

/// A WebSocket task as a room's socket.
final class ServerSocket: RoomSocket, @unchecked Sendable {
    private let task: URLSessionWebSocketTask

    init(task: URLSessionWebSocketTask) {
        self.task = task
    }

    func send(_ packet: Data, done: @escaping @Sendable (Bool) -> Void) {
        task.send(.data(packet)) { done($0 != nil) }
    }

    func receive() async throws -> Data? {
        if case let .data(data) = try await task.receive() {
            return data
        }
        return nil
    }

    func close() {
        task.cancel(with: .normalClosure, reason: nil)
    }

    var closing: String {
        "\(task.closeCode.rawValue) \(task.closeReason.flatMap { String(data: $0, encoding: .utf8) } ?? "")"
    }
}
