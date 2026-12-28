import EvKit
import EvVoice
import Foundation
import os

/// One room with a controllable socket. EvVoice owns admission, polling,
/// capture and control exactly as it does with the real device.
final class CallFixture: RoomLink, RoomSound, RoomSocket, @unchecked Sendable {
    struct State {
        var opens = 0
        var starts = 0
        var stops = 0
        var ends = 0
        var cuts = 0
        var speaking = false
        var muted = false
        var silent = false
        var epoch: UInt64?
        var revision: UInt64 = 1
        var lines: [LiveRoom.Line] = []
    }

    let state = OSAllocatedUnfairLock(initialState: State())
    private let packets = AsyncStream<Data>.makeStream()
    var current: State {
        state.withLock { $0 }
    }

    // The room installs these on the main actor before it starts sound.
    var captured: (@Sendable (UInt64, Data) -> Void)?
    var failed: (@Sendable (String) -> Void)?
    var interrupted: (@Sendable () -> Void)?
    var isAvailable: Bool {
        current.stops == 0
    }

    var captureEpoch: UInt64? {
        get { current.epoch }
        set { state.withLock { $0.epoch = newValue } }
    }

    var isSpeaking: Bool {
        current.speaking
    }

    let summary = ""
    let closing = ""

    func start() throws {
        state.withLock { $0.starts += 1 }
    }

    func stop() {
        state.withLock { $0.stops += 1 }
    }

    func play(_: Data) {}
    func flush() {
        state.withLock { $0.speaking = false }
    }

    func send(_: Data, done: @escaping @Sendable (Bool) -> Void) {
        done(false)
    }

    func receive() async throws -> Data? {
        for await packet in packets.stream {
            return packet
        }
        throw URLError(.networkConnectionLost)
    }

    func close() {
        packets.continuation.finish()
    }

    func socket(_: RoomKey) -> any RoomSocket {
        self
    }

    func open(session: String, attempt: String) async throws -> (RoomKey, LiveRoom.Snapshot) {
        state.withLock { $0.opens += 1 }
        let key = RoomKey(session: session, room: "r", generation: 1, attempt: attempt)
        return try await (key, status(key, kept: nil))
    }

    func status(_: RoomKey, kept _: LiveRoom.Snapshot?) async throws -> LiveRoom.Snapshot {
        let snapshot = current
        if snapshot.silent {
            throw URLError(.timedOut)
        }
        let json = """
        {"room":"r","generation":1,"state":"ready","muted":\(snapshot.muted),
         "epoch":1,"capture_epoch":0,"revision":\(snapshot.revision),"transcripts":[]}
        """
        var update = try JSONDecoder().decode(LiveRoom.Snapshot.self, from: Data(json.utf8))
        update.transcripts = snapshot.lines
        return update
    }

    func control(_ key: RoomKey, _ action: String) async throws -> LiveRoom.Snapshot {
        state.withLock {
            switch action {
            case "mute": $0.muted = true
            case "unmute": $0.muted = false
            case "interrupt": $0.cuts += 1
            default: break
            }
            $0.revision += 1
        }
        return try await status(key, kept: nil)
    }

    func end(_: RoomKey) async -> Bool {
        state.withLock { $0.ends += 1 }
        return true
    }

    func release(session _: String, attempt _: String) async -> Bool {
        true
    }
}
