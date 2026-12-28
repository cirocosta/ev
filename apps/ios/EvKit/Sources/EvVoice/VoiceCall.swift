import EvKit
import Foundation
import Observation

/// A conversation by voice with a session: a native room the session's
/// server holds with Codex. The device has the microphone and the speaker;
/// the server has the provider. A room that fails says why.
@MainActor @Observable
public final class VoiceCall<Endpoint: Sendable> {
    public enum Phase: Equatable {
        case off
        /// A room was asked for on the session's server and is not yet
        /// joined: nothing is heard or sent.
        case connecting
        case listening
        case speaking
        /// The system took the room's sound, for a call or another app's
        /// audio: the room is over and can be joined again with a tap.
        case interrupted
    }

    public private(set) var phase = Phase.off
    public private(set) var startedAt: Date?
    /// The microphone is held shut: the room neither hears nor sends.
    public private(set) var muted = false
    /// The exchange under way, as it is said.
    public private(set) var said = Turn()
    /// In the thread a person can start another line before the
    /// interrupted answer goes final. Keep both previews in place.
    public private(set) var partials: [LiveRoom.Finals.Said] = []

    /// The room held with Codex through the session's server.
    @ObservationIgnored private var room: CodexRoom?
    /// Which lines of the room's voice have finished.
    @ObservationIgnored private var finals = LiveRoom.Finals()
    /// Hands the voice's finished lines to the session, which shows them
    /// until their rows do, after this room has ended if need be.
    @ObservationIgnored private var hold: ([LiveRoom.Finals.Said]) -> Void = { _ in }
    @ObservationIgnored private var saidAt = Date.now
    /// The room the system interrupted, until the server lets it go.
    @ObservationIgnored private var left: CodexRoom?
    /// Done once the server has let go every room started before: it
    /// holds one room per session, so the next is asked for only after.
    /// Each ended room adds its own release to the chain, and a room that
    /// ends while it waits keeps the wait it owed, so the order holds
    /// across starts that never reached the server.
    @ObservationIgnored private var released: Task<Bool, Never>?
    /// The room that last ended, until the server confirms it let it go.
    @ObservationIgnored private var owed: CodexRoom?
    /// The current room's start, which owes the server a release once it
    /// opened, even if its answer came after the room ended.
    @ObservationIgnored private var starting: Task<Void, Never>?
    /// Starts another room like the one interrupted.
    @ObservationIgnored private var again: ((_ muted: Bool) -> Void)?
    @ObservationIgnored private var rejoining: Task<Void, Never>?
    @ObservationIgnored private var report: (String) -> Void = { _ in }

    /// Makes a room for a session, muted or not; tests make their own.
    public typealias Rooms = @MainActor (_ client: Endpoint, _ session: String, _ muted: Bool) -> CodexRoom
    @ObservationIgnored private let rooms: Rooms

    @ObservationIgnored private let prepare: @MainActor () -> Void
    @ObservationIgnored private let bothSides: Bool

    /// A client that displays the person's own captions in the thread
    /// can hold both sides of the call until the journal catches up.
    public init(prepare: @escaping @MainActor () -> Void, bothSides: Bool = false, rooms: @escaping Rooms) {
        self.prepare = prepare
        self.bothSides = bothSides
        self.rooms = rooms
    }

    public var isOn: Bool {
        phase != .off
    }

    /// Starts a native room on the session's server. Finished voice
    /// captions stay at the feed's end until their journal rows appear.
    public func start(
        room client: Endpoint, session id: String, muted: Bool = false,
        valid: @escaping () -> Bool = { true },
        hold: @escaping ([LiveRoom.Finals.Said]) -> Void, report: @escaping (String) -> Void
    ) {
        guard phase == .off, valid() else { return }
        self.hold = hold
        self.report = report
        again = { [weak self] muted in
            self?.start(room: client, session: id, muted: muted, valid: valid, hold: hold, report: report)
        }
        finals = LiveRoom.Finals()
        prepare()
        let room = rooms(client, id, muted)
        room.valid = valid
        self.room = room
        said = Turn()
        partials = []
        self.muted = muted
        startedAt = .now
        phase = .connecting
        // the room holds these closures: naming the room strongly here
        // would have it hold itself, and never be let go. a snapshot of a
        // room that is no longer the one held, come late, is not shown as
        // the words of the room that is.
        room.changed = { [weak self, weak room] snapshot, speaking in
            guard let self, let room, self.room === room else { return }
            adopt(snapshot, speaking: speaking)
        }
        room.ended = { [weak self, weak room] reason in
            guard let self, let room, self.room === room else { return }
            ended(room, reason: reason)
        }
        #if DEBUG
            if RoomDemo.isOn {
                return replay(room)
            }
        #endif
        starting = open(room)
    }

    #if DEBUG
        /// Plays a recorded room, in its own time.
        private func replay(_ room: CodexRoom) {
            let identity = LiveRoom.Identity(room: "demo-\(UUID().uuidString)", generation: 1)
            Task { [weak self, weak room] in
                let began = Date.now
                for step in RoomDemo.steps {
                    try? await Task.sleep(for: .seconds(max(0, step.at - Date.now.timeIntervalSince(began))))
                    guard let self, let room, self.room === room,
                          let snapshot = RoomDemo.snapshot(step, room: identity)
                    else { return }
                    adopt(snapshot, speaking: step.speaking, showsPersonInFeed: false)
                    if step.speaking {
                        Loudness.shared.feed(0.5 + 0.4 * Double.random(in: 0 ... 1))
                    }
                }
            }
        }
    #endif

    /// The room as its server describes it, as what the page shows.
    private func adopt(_ snapshot: LiveRoom.Snapshot, speaking: Bool, showsPersonInFeed: Bool = true) {
        guard let room, phase != .off else { return }
        let now: Phase = switch snapshot.state {
        case .connecting: .connecting
        // the server's packets never stop; the sound says who has the floor.
        case .ready, .listening, .muted, .speaking: speaking ? .speaking : .listening
        case .ending, .ended, .error: phase
        }
        if phase != now {
            phase = now
        }
        let identity = snapshot.identity
        guard !identity.room.isEmpty, identity.generation > 0 else { return }
        // hold a finished line before the exchange moves on to the next.
        let finished = finals.note(snapshot.transcripts, room: identity, bothSides: bothSides)
        if !finished.isEmpty {
            hold(finished)
            guard self.room === room else { return }
        }
        updatePartials(snapshot)
        var turn = Self.turn(snapshot.transcripts)
        if showsPersonInFeed || bothSides {
            turn.mineFinals = Self.finals(snapshot.transcripts, identity: identity)
        } else {
            // the demo shows its voice preview without publishing any rows.
            turn.mineLine = ""
        }
        turn.identity = turn.line.isEmpty && turn.mineLine.isEmpty ? nil : identity
        if turn != said {
            said = turn
            saidAt = .now
        } else if turn.settled, !speaking, Date.now.timeIntervalSince(saidAt) > Self.linger {
            // said and heard: the person's words leave the room. the
            // voice's line, when its record is late, is held.
            said = Turn()
        }
    }

    private func updatePartials(_ snapshot: LiveRoom.Snapshot) {
        guard bothSides else { return }
        let identity = snapshot.identity
        let pending = snapshot.transcripts.compactMap { line -> LiveRoom.Finals.Said? in
            guard !line.final, !line.id.isEmpty else { return nil }
            let text = line.text.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !text.isEmpty else { return nil }
            return .init(key: .init(room: identity, id: line.id), text: text, mine: line.mine)
        }
        if pending != partials {
            partials = pending
        }
    }

    public func end() {
        guard phase != .off else { return }
        if let room {
            // its `ended` puts the room away.
            return room.end()
        }
        // interrupted, or waiting to rejoin: the room is already over.
        rejoining?.cancel()
        // the interrupted room may not be let go yet: the next start waits.
        if let left {
            owe(left)
        }
        (rejoining, left, again) = (nil, nil, nil)
        phase = .off
    }

    /// Cuts an answer short: the person has something to say.
    public func interrupt() {
        guard phase == .speaking else { return }
        room?.interrupt()
    }
}

extension VoiceCall {
    /// Shuts or opens the microphone. Shut, nothing is heard or sent; what
    /// the session says is still spoken.
    public func toggleMute() {
        guard phase != .off, phase != .interrupted else { return }
        muted.toggle()
        room?.mute(muted)
    }

    /// Adds `room`'s release to the chain the next start waits for: after
    /// every earlier release and after its own start, which ends a room the
    /// server opened late. Its answer is kept: a start after a release not
    /// confirmed asks once more, and does not open a room until it is.
    private func owe(_ room: CodexRoom) {
        let (before, started) = (released, starting)
        starting = nil
        owed = room
        released = Task {
            _ = await before?.value
            await started?.value
            return await room.release()
        }
    }

    /// The room held is over: interrupted, it stays shown with the way
    /// back in; otherwise it is put away, with why when there is a reason.
    private func ended(_ room: CodexRoom, reason: String?) {
        self.room = nil
        said = Turn()
        partials = []
        // the lines it finished are the session's now, not the room's.
        hold = { _ in }
        if room.interrupted {
            left = room
            phase = .interrupted
            return
        }
        phase = .off
        again = nil
        // a room that never asked for admission, refused or stopped while it
        // waited, holds nothing: the release still owed is the room before.
        if room.asked {
            owe(room)
        }
        if let reason {
            report(reason)
        }
    }

    /// Joins the room again after the system interrupted it: a new room,
    /// asked for only once the server has let the old one go.
    public func rejoin() {
        guard phase == .interrupted, let left, let again else { return }
        phase = .connecting
        rejoining = Task { [weak self] in
            let released = await left.release()
            // ended, or left, while the server was asked.
            guard let self, !Task.isCancelled, phase == .connecting, room == nil else { return }
            guard released else {
                phase = .interrupted
                return report("The last room may still be open on this machine. Try again in a moment.")
            }
            (rejoining, self.left) = (nil, nil)
            phase = .off
            // the person's mute holds across the rejoin.
            again(muted)
        }
    }
}

extension VoiceCall {
    /// Starts `room` once the room before it is let go: asked again now if
    /// its answer was not yes, as this Start is the person's to retry. Not
    /// let go, `room` is not asked for, and says why.
    private func open(_ room: CodexRoom) -> Task<Void, Never> {
        let (before, owed) = (released, owed)
        return Task { [weak self] in
            var freed = await before?.value ?? true
            if !freed, let owed {
                freed = await owed.release()
            }
            guard freed else {
                return room.refuse("The last room may still be open on this machine. Try again in a moment.")
            }
            if self?.owed === owed {
                self?.owed = nil
            }
            await room.start()
        }
    }
}
