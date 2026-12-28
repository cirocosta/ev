import EvKit
import EvVoice
import Foundation

/// Keep the chapter selected at Start even if a catalog refresh, assistant
/// switch or slow system permission dialog intervenes.
package struct LocalRoom: RoomLink {
    let daemon: Daemon
    let target: Target
    private var http: SocketHTTP {
        SocketHTTP(socket: daemon.socket, client: daemon.client)
    }

    package init(daemon: Daemon, target: Target) {
        self.daemon = daemon
        self.target = target
    }

    package func check() async throws {
        guard try await daemon.chapter(for: target).status != "closed" else {
            throw DaemonError.invalid("This assistant chapter is closed.")
        }
        let availability: String = try await daemon.read(target.path + "/voice/rooms")
        guard availability == "ready" else {
            throw DaemonError.invalid(
                "Live Voice is off. Set up the realtime role with a Codex subscription on this Mac.",
            )
        }
    }

    package func open(session: String, attempt: String) async throws -> (RoomKey, LiveRoom.Snapshot) {
        do {
            guard session == target.session else { throw DaemonError.invalid("The assistant changed.") }
            try await check()
            try Task.checkCancellation()
        } catch {
            // No admission was sent. The shared call must not try to
            // release an attempt against a different server.
            throw EvError(status: 400, code: "invalid", message: error.localizedDescription)
        }
        let (key, snapshot) = try await http.openRoom(session: session, attempt: attempt)
        guard LinkedStatusRequest.validID(key.room) else {
            throw DaemonError.invalid("The server returned an invalid voice room.")
        }
        return (key, snapshot)
    }

    package func status(_ key: RoomKey, kept: LiveRoom.Snapshot?) async throws -> LiveRoom.Snapshot {
        try await http.room(key, kept: kept)
    }

    package func control(_ key: RoomKey, _ action: String) async throws -> LiveRoom.Snapshot {
        try await http.controlRoom(key, action)
    }

    package func end(_ key: RoomKey) async -> Bool {
        do {
            try await http.endRoom(key)
            return true
        } catch let error as EvError where error.status == 404 {
            return true
        } catch {
            return false
        }
    }

    package func release(session: String, attempt: String) async -> Bool {
        await http.releaseRoom(session: session, attempt: attempt)
    }

    package func socket(_ key: RoomKey) -> any RoomSocket {
        RoomMedia(http: http, key: key)
    }
}
