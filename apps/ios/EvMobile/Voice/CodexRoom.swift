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
    private let link: any RoomLink
    private let session: String
    private let audio: any RoomSound
    /// Asks for the microphone; the system's question, unless a test answers.
    private let allowed: @Sendable () async -> Bool
    /// How often the server is asked how the room stands.
    private let every: Duration
    private let media = Media()
    private var key: RoomKey?
    private var socket: (any RoomSocket)?
    private var tasks: [Task<Void, Never>] = []
    private var over = false
    /// The room as the server last described it, and whether its voice
    /// is being heard right now.
    var changed: (LiveRoom.Snapshot, _ speaking: Bool) -> Void = { _, _ in }
    /// The room is over; with why, when it was not the person's doing.
    var ended: (String?) -> Void = { _ in }

    init(
        link: any RoomLink, session: String, sound: any RoomSound = RoomAudio(),
        every: Duration = .milliseconds(150),
        allowed: @escaping @Sendable () async -> Bool = { await AVAudioApplication.requestRecordPermission() }
    ) {
        self.link = link
        self.session = session
        audio = sound
        self.every = every
        self.allowed = allowed
    }

    /// Sends the microphone's packets one every 20 ms, however they come.
    /// The system hands over sound in pieces of its own size, up to a
    /// tenth of a second at once, and a server that takes sound at the
    /// pace it was spoken ends a room that sends five packets in a breath
    /// ("voice capture backed up"). What cannot keep that pace is late,
    /// and is dropped rather than queued.
    private final class Pacer: Sendable {
        private let queue = DispatchQueue(label: "ev.room.pace", qos: .userInteractive)
        private let next = OSAllocatedUnfairLock(initialState: DispatchTime.now())
        static let step = DispatchTimeInterval.milliseconds(20)
        /// The most that may wait its turn: 200 ms.
        static let most = 10

        /// Runs `send` at the packet's turn; false when too many wait.
        func schedule(_ send: @escaping @Sendable () -> Void) -> Bool {
            let now = DispatchTime.now()
            let at: DispatchTime? = next.withLock { next in
                let turn = max(next, now)
                guard turn < now + .milliseconds(20 * Self.most) else { return nil }
                next = turn + Self.step
                return turn
            }
            guard let at else { return false }
            queue.asyncAfter(deadline: at, execute: send)
            return true
        }
    }

    private let pacer = Pacer()

    /// What the socket's two directions share, off the main actor.
    private final class Media: Sendable {
        private struct State {
            var gate = LiveRoom.Gate()
            var sequence: UInt64 = 0
            var open = false
            var unsent = 0
            var held = 0
            var failed = 0
            var received = 0
            var dropped = 0
        }

        /// How the socket fared so far, for the record.
        var counted: String {
            state.withLock {
                "sent=\($0.sequence) held=\($0.held) failed=\($0.failed) unsent=\($0.unsent) "
                    + "received=\($0.received) dropped=\($0.dropped) epoch=\($0.gate.epoch)"
            }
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
                guard s.open, s.unsent < Self.most else {
                    s.held += 1
                    return nil
                }
                s.sequence += 1
                s.unsent += 1
                return s.sequence
            }
        }

        func sent(failed: Bool = false) {
            state.withLock {
                $0.unsent -= 1
                $0.failed += failed ? 1 : 0
            }
        }

        func admit(_ packet: LiveRoom.Packet) -> LiveRoom.Gate.Verdict {
            state.withLock {
                let verdict = $0.gate.admit(packet)
                $0.received += 1
                $0.dropped += verdict == .drop ? 1 : 0
                return verdict
            }
        }

        func adopt(_ epoch: UInt64) -> Bool {
            state.withLock { $0.gate.adopt(epoch) }
        }

        func cut() {
            state.withLock { $0.gate.cut() }
        }
    }

    func start() async {
        guard await allowed() else {
            return finish("ev needs the microphone for live voice. Allow it in Settings.")
        }
        do {
            let (key, first) = try await link.open(session: session, attempt: UUID().uuidString.lowercased())
            guard !over else {
                await link.end(key)
                return
            }
            self.key = key
            HangWatch.note("room admitted state=\(first.state.rawValue) generation=\(first.generation)")
            changed(first, false)
            let out = link.socket(key)
            socket = out
            audio.failed = { [weak self] reason in
                Task { @MainActor in self?.finish(reason) }
            }
            audio.captured = { [media, pacer] sound in
                guard let sequence = media.next() else { return }
                guard let data = LiveRoom.Packet(sequence: sequence, audio: sound).data else { return media.sent() }
                let paced = pacer.schedule {
                    out.send(data) { media.sent(failed: $0) }
                }
                if !paced {
                    media.sent(failed: true)
                }
            }
            // the socket is read from the first moment: the server ends a
            // room whose sound it cannot hand over. and the microphone and
            // speaker come up off the main actor: it takes the system the
            // better part of a second, which the page must not spend still.
            tasks = [Task.detached { [weak self, audio, media] in
                await Self.receive(from: out, into: audio, through: media)
                await self?.finish("The room's connection was lost.")
            }, Task { [weak self] in await self?.watch(key) }]
            if ProcessInfo.processInfo.environment["EV_ROOM_NOAUDIO"] == nil {
                try await Task.detached { [audio] in try audio.start() }.value
            }
            HangWatch.note("room audio started")
        } catch {
            HangWatch.note("room start failed: \(error)")
            finish(Self.reason(error))
        }
    }

    /// Plays what the room says, as long as the socket lasts.
    private nonisolated static func receive(
        from socket: any RoomSocket, into audio: any RoomSound, through media: Media
    ) async {
        while !Task.isCancelled {
            let data: Data?
            do {
                data = try await socket.receive()
            } catch {
                HangWatch.note("room socket ended: \(error) close=\(socket.closing)")
                return
            }
            guard let data, let packet = LiveRoom.Packet(data) else { continue }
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
        var polls = 0
        while !Task.isCancelled, !over {
            do {
                let snapshot = try await link.status(key)
                misses = 0
                polls += 1
                if polls % 14 == 1 {
                    // every two seconds: which half of the sound moves.
                    HangWatch.note("room sound \(audio.summary) | \(media.counted) lines=\(snapshot.transcripts.count)")
                }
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
            try? await Task.sleep(for: every)
        }
    }

    private func adopt(_ snapshot: LiveRoom.Snapshot) {
        guard !over else { return }
        if media.adopt(snapshot.epoch) {
            audio.flush()
        }
        // the person's own mute is the truth here: a status that left the
        // server before they tapped must not open the microphone again.
        media.open = snapshot.state.isJoined && !muted
        changed(snapshot, audio.isSpeaking)
    }

    /// What the person last asked of the microphone.
    private(set) var muted = false
    /// The controls sent, one after another, in the order they were asked.
    private var controls: Task<Void, Never>?

    func mute(_ muted: Bool) {
        // the microphone shuts here at once, at the tap and at the socket,
        // whatever the server answers and whenever.
        self.muted = muted
        audio.muted = muted
        if muted {
            media.open = false
        }
        control(muted ? "mute" : "unmute")
    }

    /// Cuts what is being said short: the person has something to say.
    /// Nothing more of it plays, whatever still arrives, until the server
    /// speaks again under a newer epoch.
    func interrupt() {
        media.cut()
        audio.flush()
        control("interrupt")
    }

    private func control(_ action: String) {
        guard let key, !over else { return }
        let before = controls
        controls = Task { [weak self, link] in
            await before?.value
            if let snapshot = try? await link.control(key, action) {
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
        HangWatch.note("room over: \(reason ?? "ended by the person or the server, no reason") | \(media.counted)")
        HangWatch.dump("live room ended")
        media.open = false
        audio.stop()
        tasks.forEach { $0.cancel() }
        socket?.close()
        if let key {
            // best effort: a closed socket ends the room there too.
            Task { [link] in await link.end(key) }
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
