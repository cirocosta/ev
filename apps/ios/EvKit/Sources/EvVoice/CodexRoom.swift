import EvKit
import Foundation
import os

/// A live voice room held with Codex through the session's own server.
/// The device supplies the microphone and speaker. The server holds
/// the session and connects to the voice provider.
///
/// The room is over when the person ends it, when the server says so, or
/// when its sound is lost. It never comes back by itself: another room is
/// another tap, and one that the system interrupted says so, so that the
/// page can offer it.
@MainActor
public final class CodexRoom {
    private let trace: RoomTrace?
    private let link: any RoomLink
    private let session: String
    private let audio: any RoomSound
    /// Asks for the microphone; the system's question, unless a test answers.
    private let allowed: @Sendable () async -> Bool
    /// How often the server is asked how the room stands.
    private let every: Duration
    private let media = Media()
    private var key: RoomKey?
    /// This room's admission request, under one id for each explicit
    /// Start, and when it went out if its answer was lost (#1495).
    private let attempt = UUID().uuidString.lowercased()
    private var uncertain = false
    /// The release by attempt that is out: a later caller joins it, as a
    /// second request could fail after the first was confirmed (#1612).
    private var releasing: Task<Bool, Never>?
    /// Its admission was asked for: set before the request goes, so a room
    /// stopped before it asked is known to hold nothing (#1495).
    public private(set) var asked = false
    private var socket: (any RoomSocket)?
    private var tasks: [Task<Void, Never>] = []
    private var over = false
    /// The system took the room's sound: an interruption, not an end.
    public private(set) var interrupted = false
    /// The newest snapshot read, by poll or control (#1417).
    private var newest: LiveRoom.Snapshot?
    /// The server's answer to ending the room: whether it let it go.
    private var ending: Task<Bool, Never>?
    /// What polling the room's status costs, for the diagnostics notes;
    /// nil, and not collected, while they are off.
    public private(set) var traffic: LiveRoom.Traffic?
    /// A hidden window can miss a chapter change. Check on admission
    /// and on every poll, including silent ones, before enabling capture.
    var valid: () -> Bool = { true }
    /// The room as the server last described it, and whether its voice
    /// is being heard right now.
    public var changed: (LiveRoom.Snapshot, _ speaking: Bool) -> Void = { _, _ in }
    /// The room is over; with why, when it was not the person's doing.
    public var ended: (String?) -> Void = { _ in }

    /// `muted`: the person's word from a room before this one, kept from
    /// the start: whatever the server says of the new room, its
    /// microphone opens only once an Unmute is confirmed. `pacing` runs
    /// the microphone's sends; tests hold it.
    public init(
        link: any RoomLink, session: String, sound: any RoomSound,
        every: Duration = .milliseconds(150), diagnosing: Bool = false, muted: Bool = false,
        pacing: DispatchQueue = DispatchQueue(label: "ev.room.pace", qos: .userInteractive),
        trace: RoomTrace?,
        allowed: @escaping @Sendable () async -> Bool
    ) {
        self.trace = trace
        self.link = link
        self.session = session
        audio = sound
        self.every = every
        self.allowed = allowed
        self.muted = muted
        pacer = Pacer(queue: pacing)
        traffic = diagnosing ? LiveRoom.Traffic() : nil
    }

    private let pacer: Pacer

    /// What the socket's two directions share, off the main actor.
    private final class Media: Sendable {
        private struct State {
            var gate = LiveRoom.Gate()
            var sequence: UInt64 = 0
            var captureEpoch: UInt64?
            /// The system took the sound: no epoch is taken after this.
            var lost = false
            var cutPending = false
            var unsent = 0
            var held = 0
            var failed = 0
            var received = 0
            var dropped = 0
        }

        /// A cut is waiting for its answer: the speaker plays nothing.
        var cutPending: Bool {
            state.withLock { $0.cutPending }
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

        /// The epoch the microphone's packets may carry; once the sound is
        /// lost, none, whatever a poll that read the sound before the loss
        /// writes back.
        var captureEpoch: UInt64? {
            get { state.withLock { $0.captureEpoch } }
            set { state.withLock { $0.captureEpoch = $0.lost ? nil : newValue } }
        }

        /// Shuts every gate for good: epoch updates, reservations, and the
        /// last check before the socket.
        func lose() {
            state.withLock {
                $0.lost = true
                $0.captureEpoch = nil
            }
        }

        /// Whether a packet of `epoch` may still go to the socket.
        func admits(_ epoch: UInt64) -> Bool {
            state.withLock { !$0.lost && $0.captureEpoch == epoch }
        }

        /// Packets taken from the microphone and not yet given up.
        var unsent: Int {
            state.withLock { $0.unsent }
        }

        /// Reserve a sequence only for capture from the current tap epoch.
        func next(_ epoch: UInt64) -> UInt64? {
            state.withLock { s in
                guard !s.lost, s.captureEpoch == epoch, s.unsent < Self.most else {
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

        func play(_ packet: LiveRoom.Packet, into audio: any RoomSound) {
            state.withLock {
                let verdict = $0.cutPending ? .drop : $0.gate.admit(packet)
                $0.received += 1
                if verdict == .drop {
                    $0.dropped += 1
                    return
                }
                if verdict == .flushThenPlay {
                    audio.flush()
                }
                audio.play(packet.audio)
            }
        }

        func adopt(_ epoch: UInt64, audio: any RoomSound, confirmingCut: Bool = false) {
            state.withLock {
                if $0.gate.adopt(epoch) {
                    audio.flush()
                }
                if confirmingCut {
                    $0.cutPending = false
                }
            }
        }

        func cut(_ audio: any RoomSound) -> Bool {
            state.withLock {
                guard !$0.cutPending else { return false }
                $0.cutPending = true
                $0.gate.cut()
                audio.flush()
                return true
            }
        }
    }

    public func start() async {
        // ended while it waited for the room before: nothing is asked.
        guard !over else { return }
        guard await allowed() else {
            return finish("ev needs the microphone for live voice. Allow it in Settings.")
        }
        // ended while the person was asked: the server never hears of it.
        guard !over else { return }
        asked = true
        do {
            let (key, first) = try await link.open(session: session, attempt: attempt)
            self.key = key
            guard !over else {
                // opened after it ended: let it go, and keep the answer for
                // `release`, which asks again if it was lost.
                let end = Task { [link] in await link.end(key) }
                ending = end
                _ = await end.value
                return
            }
            guard let epoch = first.captureEpoch else {
                return finish("Update ev on this machine to use live voice.")
            }
            confirmedCapture = epoch
            guard valid() else { return end() }
            trace?.note("room admitted state=\(first.state.rawValue) generation=\(first.generation)")
            changed(first, false)
            // The client can close the room from the admission callback.
            guard !over else { return }
            let out = link.socket(key)
            socket = out
            wire(to: out)
            // the socket is read from the first moment: the server ends a
            // room whose sound it cannot hand over. and the microphone and
            // speaker come up off the main actor: it takes the system the
            // better part of a second, which the page must not spend still.
            tasks = [Task.detached { [weak self, audio, media, trace] in
                await Self.receive(from: out, into: audio, through: media, trace: trace)
                await self?.connectionLost(key)
            }, Task { [weak self] in await self?.watch(key) }]
            try await Task.detached { [audio] in try audio.start() }.value
            trace?.note("room audio started")
        } catch {
            // only the server's own refusal says nothing was admitted.
            if key == nil, (error as? EvError)?.isRefusal != true {
                uncertain = true
            }
            trace?.note("room start failed: \(error)")
            finish(Self.reason(error))
        }
    }

    /// The sound's callbacks: its failure and loss end the room, and what
    /// the microphone hears goes to `out` at its turn.
    private func wire(to out: any RoomSocket) {
        audio.failed = { [weak self] reason in
            Task { @MainActor in self?.finish(reason) }
        }
        audio.interrupted = { [weak self, media] in
            // the last gate before the socket shuts here, on the system's
            // thread: a packet already waiting its turn is not sent while
            // the room hears of the loss.
            media.lose()
            Task { @MainActor in self?.finish("Live voice was interrupted.", interrupted: true) }
        }
        audio.captured = { [media, pacer] epoch, sound in
            guard let sequence = media.next(epoch) else { return }
            guard let data = LiveRoom.Packet(sequence: sequence, epoch: epoch, audio: sound).data
            else { return media.sent() }
            let paced = pacer.schedule {
                guard media.admits(epoch) else { return media.sent() }
                out.send(data) { media.sent(failed: $0) }
            }
            if !paced {
                media.sent(failed: true)
            }
        }
    }

    /// Plays what the room says, as long as the socket lasts.
    private nonisolated static func receive(
        from socket: any RoomSocket, into audio: any RoomSound, through media: Media, trace: RoomTrace?
    ) async {
        while !Task.isCancelled {
            let data: Data?
            do {
                data = try await socket.receive()
            } catch {
                trace?.note("room socket ended: \(error) close=\(socket.closing)")
                return
            }
            guard let data, let packet = LiveRoom.Packet(data) else { continue }
            media.play(packet, into: audio)
        }
    }

    /// Asks the server how the room stands, a few times a second.
    private func watch(_ key: RoomKey) async {
        var misses = 0
        var last: LiveRoom.State?
        while !Task.isCancelled, !over {
            do {
                let reply = try await link.status(key, kept: newest)
                misses = 0
                traffic?.note(reply)
                let snapshot = latest(reply)
                if let traffic, traffic.polls % 14 == 1 {
                    // every two seconds: which half of the sound moves, and
                    // how many of the answers so far said nothing new.
                    trace?.note(
                        "room sound \(audio.summary) | \(media.counted) lines=\(snapshot.transcripts.count)"
                            + " | \(traffic.summary)"
                    )
                }
                if snapshot.state != last {
                    last = snapshot.state
                    trace?.note("room state=\(snapshot.state.rawValue) error=\(snapshot.error ?? "-")")
                }
                adopt(snapshot)
                if snapshot.state.isOver {
                    // a dropped media socket, as after a network change:
                    // the same as the socket noticing it first.
                    return finish(snapshot.error, interrupted: snapshot.lostMedia)
                }
            } catch {
                trace?.note("room status failed: \(error.localizedDescription)")
                misses += 1
                if misses >= 10 {
                    // the network, most likely: the room can be joined again.
                    return finish("The room's server stopped answering.", interrupted: true)
                }
            }
            // often: what is being said arrives a word at a time.
            try? await Task.sleep(for: every)
        }
    }

    /// The newer of `arrived` and the newest snapshot read, by poll or
    /// control, as their revisions say: a poll answered before a control's
    /// newer answer was adopted is not shown over it.
    private func latest(_ arrived: LiveRoom.Snapshot) -> LiveRoom.Snapshot {
        if let newest, arrived.revision < newest.revision {
            return newest
        }
        newest = arrived
        return arrived
    }

    private func adopt(_ snapshot: LiveRoom.Snapshot) {
        guard !over else { return }
        guard valid() else { return end() }
        media.adopt(snapshot.epoch, audio: audio)
        // joined, unmuted and confirmed, and the system's sound still ours:
        // a server that has not heard of an interruption keeps saying the
        // room is open.
        setCapture(snapshot.state.isJoined && !muted && audio.isAvailable ? confirmedCapture : nil)
        changed(snapshot, audio.isSpeaking)
    }

    /// What the person last asked of the microphone.
    public private(set) var muted: Bool
    /// Microphone packets not yet sent or given up.
    public var unsent: Int {
        media.unsent
    }

    /// The controls sent, one after another, in the order they were asked.
    private var controls: Task<Void, Never>?
    private var confirmedCapture: UInt64?
    private var muteRevision: UInt64 = 0
}

extension CodexRoom {
    private func setCapture(_ epoch: UInt64?) {
        media.captureEpoch = epoch
        // the latched value, for the sound too: none once the sound is lost,
        // whatever reply about the old socket comes after.
        audio.captureEpoch = media.captureEpoch
    }

    public func mute(_ muted: Bool) {
        guard self.muted != muted else { return }
        self.muted = muted
        muteRevision += 1
        confirmedCapture = nil
        setCapture(nil)
        control(muted ? "mute" : "unmute", revision: muteRevision)
    }

    /// The tap gates the sink before flushing; only the control reply opens it.
    public func interrupt() {
        guard key != nil, !over, media.cut(audio) else { return }
        control("interrupt")
    }

    private func control(_ action: String, revision: UInt64? = nil) {
        guard let key, !over else { return }
        let before = controls
        controls = Task { [weak self, link] in
            await before?.value
            guard let self, !self.over else { return }
            do {
                let snapshot = try await link.control(key, action)
                guard !over else { return }
                if action == "interrupt" {
                    media.adopt(snapshot.epoch, audio: audio, confirmingCut: true)
                }
                if action == "unmute", revision == muteRevision {
                    guard !snapshot.muted, let epoch = snapshot.captureEpoch else {
                        return finish("The server did not confirm unmute.")
                    }
                    confirmedCapture = epoch
                }
                adopt(latest(snapshot))
            } catch {
                finish("Live voice control was not confirmed. Start a new room to continue.")
            }
        }
    }
}

extension CodexRoom {
    /// The person ends the room.
    public func end() {
        trace?.note("live voice ended from the page")
        finish(nil)
    }

    private func finish(_ reason: String?, interrupted: Bool = false) {
        guard !over else { return }
        over = true
        self.interrupted = interrupted
        // a room that ends by itself is as hard to catch as a hang.
        trace?.note("room over: \(reason ?? "ended by the person or the server, no reason") | \(media.counted)")
        trace?.dump("live room ended")
        setCapture(nil)
        audio.stop()
        tasks.forEach { $0.cancel() }
        socket?.close()
        if let key {
            // a closed socket ends the room there too; what the server
            // answers decides only when another room may start.
            ending = Task { [link] in await link.end(key) }
        }
        // said once, and both let go: whatever they hold, the page or the
        // room itself, is not kept by a room that is over.
        let ended = ended
        self.ended = { _ in }
        valid = { false }
        changed = { _, _ in }
        ended(reason)
    }
}

extension CodexRoom {
    /// The room's sound socket closed. The server closes it too when it
    /// ends the room, so it is asked once: an end it reports is the room's
    /// end; no answer is the network's doing, and the room can be joined
    /// again, as after a call (#1405).
    private func connectionLost(_ key: RoomKey) async {
        guard !over else { return }
        // the microphone and its queued sends stop now, not after the server
        // answers: no reply about the old socket may open them again.
        media.lose()
        audio.captureEpoch = nil
        if let snapshot = try? await link.status(key, kept: nil), snapshot.state.isOver, !snapshot.lostMedia {
            return finish(snapshot.error)
        }
        finish("The room's connection was lost.", interrupted: true)
    }

    /// Whether the server let this room go, once it is over: asked again,
    /// once, when its first answer was lost. Another room of the session
    /// waits for this: the server holds one room per session at a time.
    public func release() async -> Bool {
        guard over else { return false }
        guard let key else { return await reconcile() }
        if await ending?.value == true {
            return true
        }
        return await link.end(key)
    }

    /// A room whose admission answer was lost may still hold the
    /// session's room on the server, unattached. It is released by its
    /// attempt, which the server never admits after, and counts as let go
    /// only once the server says no room is held for it: no clock on the
    /// phone can say so (#1495).
    private func reconcile() async -> Bool {
        guard uncertain else { return true }
        let out = releasing ?? Task { [link, session, attempt] in
            await link.release(session: session, attempt: attempt)
        }
        releasing = out
        let released = await out.value
        if releasing == out {
            releasing = nil
        }
        if released {
            uncertain = false
        }
        return released
    }

    /// Ends a room that was never started, saying why: the room before it
    /// may still hold the session's place on the server.
    public func refuse(_ reason: String) {
        finish(reason)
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

/// Sends the microphone's packets one every 20 ms, however they come.
/// Smoothing a device callback burst keeps the sender's queue bounded.
private final class Pacer: Sendable {
    private let queue: DispatchQueue
    init(queue: DispatchQueue) {
        self.queue = queue
    }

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

public extension CodexRoom {
    /// A cut the person made is still waiting for the server's answer;
    /// once answered, the speaker plays the room's newer sound again.
    var cutting: Bool {
        media.cutPending
    }
}
