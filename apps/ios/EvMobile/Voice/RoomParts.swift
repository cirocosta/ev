import AVFoundation
import EvKit
import EvVoice
import Foundation

typealias RoomLink = EvVoice.RoomLink
typealias RoomSocket = EvVoice.RoomSocket
typealias RoomSound = EvVoice.RoomSound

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

    func status(_ key: RoomKey, kept: LiveRoom.Snapshot?) async throws -> LiveRoom.Snapshot {
        try await client.room(key, kept: kept)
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

    func release(session: String, attempt: String) async -> Bool {
        await client.releaseRoom(session: session, attempt: attempt)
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
