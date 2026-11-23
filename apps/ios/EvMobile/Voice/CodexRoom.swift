import AVFoundation
import EvKit
import os

/// A live voice room held with Codex through the session's own server.
/// The phone gives its microphone and its speaker; the server has the
/// provider and the session. Nothing is recognized or spoken on the phone,
/// and no other machine or engine stands in when this one cannot.
///
/// The room is over when the person ends it, when the server says so, or
/// when its sound is lost. It never comes back by itself: another room is
/// another tap.
@MainActor
final class CodexRoom {
    private let client: EvClient
    private let session: String
    private let audio = RoomAudio()
    private let media = Media()
    private var key: RoomKey?
    private var socket: URLSessionWebSocketTask?
    private var tasks: [Task<Void, Never>] = []
    private var over = false
    /// The room as the server last described it, and whether its voice
    /// is being heard right now.
    var changed: (LiveRoom.Snapshot, _ speaking: Bool) -> Void = { _, _ in }
    /// The room is over; with why, when it was not the person's doing.
    var ended: (String?) -> Void = { _ in }

    init(client: EvClient, session: String) {
        self.client = client
        self.session = session
    }

    /// What the socket's two directions share, off the main actor.
    private final class Media: Sendable {
        private struct State {
            var gate = LiveRoom.Gate()
            var sequence: UInt64 = 0
            var open = false
            var unsent = 0
        }

        private let state = OSAllocatedUnfairLock(initialState: State())
        /// Half a second of packets not yet taken by the socket: beyond
        /// it the microphone's sound is dropped, not queued.
        static let most = 25

        /// Whether the microphone's packets go out: joined, and not muted.
        var open: Bool {
            get { state.withLock { $0.open } }
            set { state.withLock { $0.open = newValue } }
        }

        /// The sequence of the next packet to send; nil when none should be.
        func next() -> UInt64? {
            state.withLock { s in
                guard s.open, s.unsent < Self.most else { return nil }
                s.sequence += 1
                s.unsent += 1
                return s.sequence
            }
        }

        func sent() {
            state.withLock { $0.unsent -= 1 }
        }

        func admit(_ packet: LiveRoom.Packet) -> LiveRoom.Gate.Verdict {
            state.withLock { $0.gate.admit(packet) }
        }

        func adopt(_ epoch: UInt64) -> Bool {
            state.withLock { $0.gate.adopt(epoch) }
        }
    }

    func start() async {
        guard await AVAudioApplication.requestRecordPermission() else {
            return finish("ev needs the microphone for live voice. Allow it in Settings.")
        }
        do {
            let (key, first) = try await client.openRoom(session: session, attempt: UUID().uuidString.lowercased())
            guard !over else {
                try? await client.endRoom(key)
                return
            }
            self.key = key
            HangWatch.note("room admitted state=\(first.state.rawValue) generation=\(first.generation)")
            changed(first, false)
            let socket = URLSession(configuration: .ephemeral).webSocketTask(with: client.roomMedia(key))
            self.socket = socket
            socket.resume()
            nonisolated(unsafe) let out = socket
            audio.captured = { [media] sound in
                guard let sequence = media.next() else { return }
                guard let data = LiveRoom.Packet(sequence: sequence, audio: sound).data else { return media.sent() }
                out.send(.data(data)) { failure in
                    media.sent()
                    if let failure, sequence < 4 {
                        HangWatch.note("room send \(sequence) failed: \(failure.localizedDescription)")
                    }
                }
            }
            try audio.start()
            HangWatch.note("room audio started")
            tasks = [Task.detached { [weak self, audio, media] in
                await Self.receive(from: out, into: audio, through: media)
                await self?.finish("The room's connection was lost.")
            }, Task { [weak self] in await self?.watch(key) }]
        } catch {
            HangWatch.note("room start failed: \(error)")
            finish(Self.reason(error))
        }
    }

    /// Plays what the room says, as long as the socket lasts.
    private nonisolated static func receive(
        from socket: URLSessionWebSocketTask, into audio: RoomAudio, through media: Media
    ) async {
        nonisolated(unsafe) let socket = socket
        while !Task.isCancelled {
            let message: URLSessionWebSocketTask.Message
            do {
                message = try await socket.receive()
            } catch {
                let why = socket.closeReason.flatMap { String(data: $0, encoding: .utf8) } ?? ""
                let close = "\(socket.closeCode.rawValue) \(why)"
                HangWatch.note("room socket ended: \(error.localizedDescription) close=\(close)")
                return
            }
            guard case let .data(data) = message, let packet = LiveRoom.Packet(data) else { continue }
            switch media.admit(packet) {
            case .drop: continue
            case .flushThenPlay:
                audio.flush()
                audio.play(packet.audio)
            case .play: audio.play(packet.audio)
            }
        }
    }

    /// Asks the server how the room stands, a few times a second.
    private func watch(_ key: RoomKey) async {
        var misses = 0
        var last: LiveRoom.State?
        while !Task.isCancelled, !over {
            do {
                let snapshot = try await client.room(key)
                misses = 0
                if snapshot.state != last {
                    last = snapshot.state
                    HangWatch.note("room state=\(snapshot.state.rawValue) error=\(snapshot.error ?? "-")")
                }
                adopt(snapshot)
                if snapshot.state.isOver {
                    return finish(snapshot.error)
                }
            } catch {
                HangWatch.note("room status failed: \(error.localizedDescription)")
                misses += 1
                if misses >= 10 {
                    return finish("The room's server stopped answering.")
                }
            }
            // often: what is being said arrives a word at a time.
            try? await Task.sleep(for: .milliseconds(150))
        }
    }

    private func adopt(_ snapshot: LiveRoom.Snapshot) {
        guard !over else { return }
        if media.adopt(snapshot.epoch) {
            audio.flush()
        }
        media.open = snapshot.state.isJoined && !snapshot.muted
        audio.muted = snapshot.muted
        changed(snapshot, audio.isSpeaking)
    }

    func mute(_ muted: Bool) {
        // the microphone shuts here at once, whatever the server answers.
        audio.muted = muted
        control(muted ? "mute" : "unmute")
    }

    /// Cuts what is being said short: the person has something to say.
    func interrupt() {
        audio.flush()
        control("interrupt")
    }

    private func control(_ action: String) {
        guard let key, !over else { return }
        Task { [weak self, client] in
            if let snapshot = try? await client.controlRoom(key, action) {
                self?.adopt(snapshot)
            }
        }
    }

    /// The person ends the room.
    func end() {
        finish(nil)
    }

    private func finish(_ reason: String?) {
        guard !over else { return }
        over = true
        // a room that ends by itself is as hard to catch as a hang.
        HangWatch.note("room over: \(reason ?? "ended by the person or the server, no reason")")
        HangWatch.dump("live room ended")
        media.open = false
        audio.stop()
        tasks.forEach { $0.cancel() }
        socket?.cancel(with: .normalClosure, reason: nil)
        if let key {
            // best effort: a closed socket ends the room there too.
            Task { [client] in try? await client.endRoom(key) }
        }
        ended(reason)
    }

    private static func reason(_ error: Error) -> String {
        if let e = error as? EvError {
            switch e.status {
            case 404: return "This machine's ev has no live voice yet. Update ev there."
            case 409: return "Live voice is already on for this session."
            default: return "Live voice could not start: \(e.message)"
            }
        }
        return "Live voice could not start: \(error.localizedDescription)"
    }
}
