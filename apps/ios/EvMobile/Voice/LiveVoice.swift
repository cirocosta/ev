import AVFoundation
import EvKit
import SwiftUI

/// What a voice conversation needs of the microphone.
@MainActor
protocol Listening: AnyObject {
    @discardableResult
    func start(owner: String, write: @escaping (String) -> Void, ended: @escaping (Heard) -> Void) -> Bool
    func cancel(owner: String)
}

extension Dictation: Listening {}

/// What a voice conversation needs to say an answer aloud.
protocol Speaking: AnyObject, Sendable {
    /// Says `text`; `done` is told when all of it is said.
    func speak(_ text: String, done: @escaping @Sendable () -> Void)
    func stop()
}

/// What a voice conversation needs of its session.
@MainActor
struct VoiceSession {
    /// Sends what was said, steering the running turn or starting one;
    /// returns the input's id.
    var send: (String) -> String?
    /// The session's reply to an input.
    var reply: (String) -> InputReply
    /// Whether sending the input failed.
    var failed: (String) -> Bool
    /// Puts words that were heard but not sent where the person can edit
    /// them, without replacing what is there.
    var keep: (String) -> Void
    var report: (String) -> Void
}

/// A conversation by voice with a session: it listens, sends what was said
/// when the person pauses, speaks the answer when the turn ends, and
/// listens again, until it is ended.
///
/// Only a whole utterance is sent: words from a capture that failed or
/// was cut short are kept as text to edit. Only the reply to what this
/// conversation sent is spoken, and never an earlier answer.
@MainActor @Observable
final class LiveVoice {
    enum Phase: Equatable {
        case off
        /// A room was asked for on the session's server and is not yet
        /// joined: nothing is heard or sent.
        case connecting
        case listening
        /// What was said is with the session; its turn runs.
        case working
        case speaking
        /// The system took the room's sound, for a call or another app's
        /// audio: the room is over and can be joined again with a tap.
        case interrupted
    }

    private(set) var phase = Phase.off
    /// What is being said, as the recognizer hears it.
    private(set) var heard = ""
    /// What was said in this conversation, by whom, newest last: the room
    /// shows it while it lasts. The session's feed is the record.
    private(set) var exchange: [Line] = []
    private(set) var startedAt: Date?
    /// The microphone is held shut: the room neither hears nor sends.
    private(set) var muted = false
    /// The last capture was lost to a recognizer that could not start:
    /// the person is asked to say it again.
    private(set) var repeats = false
    /// In a room held with codex: the exchange under way, as it is said.
    private(set) var said = Turn()
    /// The room is held with codex on the session's server, not on the phone.
    private(set) var isRoom = false

    struct Line: Identifiable, Equatable {
        let id: Int
        /// Said by the person; else by the session.
        let mine: Bool
        let text: String
    }

    @ObservationIgnored private let listener: Listening
    @ObservationIgnored private let speaker: Speaking
    @ObservationIgnored private var session: VoiceSession?
    /// The input this conversation waits on, once sent.
    @ObservationIgnored private var sent: String?
    /// Retires what belongs to an earlier stretch of the conversation: a
    /// capture's end, prose still being prepared, a speaker's callback.
    @ObservationIgnored private var epoch = 0
    @ObservationIgnored private let owner = "live-\(UUID().uuidString)"
    /// The room held with Codex through the session's server, when the
    /// server has one: then nothing below listens or speaks on the phone.
    @ObservationIgnored private var room: CodexRoom?
    /// Which room of the session's journal that room is.
    @ObservationIgnored private var opening = LiveRoom.Opening()
    @ObservationIgnored private var journalIdentity = false
    /// Where the room's voice lines stand among its finished ones.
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
    @ObservationIgnored private var released: Task<Void, Never>?
    /// The current room's start, which owes the server a release once it
    /// opened, even if its answer came after the room ended.
    @ObservationIgnored private var starting: Task<Void, Never>?
    /// Starts another room like the one interrupted.
    @ObservationIgnored private var again: ((_ muted: Bool) -> Void)?
    @ObservationIgnored private var rejoining: Task<Void, Never>?
    @ObservationIgnored private var report: (String) -> Void = { _ in }

    /// Makes a room for a session, muted or not; tests make their own.
    typealias Rooms = @MainActor (_ client: EvClient, _ session: String, _ muted: Bool) -> CodexRoom
    @ObservationIgnored private let rooms: Rooms

    init(
        listener: Listening = Dictation.shared, speaker: Speaking = Speaker(),
        rooms: @escaping Rooms = { CodexRoom(link: ServerLink(client: $0), session: $1, muted: $2) }
    ) {
        self.rooms = rooms
        self.listener = listener
        self.speaker = speaker
    }

    var isOn: Bool {
        phase != .off
    }

    func start(with session: VoiceSession) {
        guard phase == .off else { return }
        self.session = session
        exchange = []
        muted = false
        startedAt = .now
        listen()
    }

    // the room's server, session, place among the feed's rooms, identity
    // rule and two callbacks: one call, with nothing to group them by.
    // swiftlint:disable function_parameter_count
    /// Starts a room with Codex on the session's own server. The phone
    /// gives its microphone and speaker; what is said is recognized and
    /// answered there, and the session's feed records it. This room comes
    /// after the `rooms` the feed's thread shows the start of, read when it
    /// is asked for, and again for a room that rejoins; `hold`
    /// takes the voice's finished lines, which stay at the feed's end
    /// until rows with their records show.
    func start(
        room client: EvClient, session id: String, after rooms: @escaping () -> Int, journalIdentity: Bool,
        muted: Bool = false,
        hold: @escaping ([LiveRoom.Finals.Said]) -> Void, report: @escaping (String) -> Void
    ) {
        // swiftlint:enable function_parameter_count
        guard phase == .off else { return }
        self.journalIdentity = journalIdentity
        if !journalIdentity {
            opening.begin(after: rooms())
        }
        self.hold = hold
        self.report = report
        again = { [weak self] muted in
            self?.start(
                room: client, session: id, after: rooms, journalIdentity: journalIdentity, muted: muted,
                hold: hold, report: report
            )
        }
        finals = LiveRoom.Finals()
        // one owner of the microphone: a dictation under way gives way.
        if let other = Dictation.shared.owner {
            Dictation.shared.cancel(owner: other)
        }
        let room = self.rooms(client, id, muted)
        self.room = room
        isRoom = true
        exchange = []
        heard = ""
        said = Turn()
        self.muted = muted
        repeats = false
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
        // still the room held: one that is over asks nothing.
        if !journalIdentity {
            room.asking = { [weak self] in self?.opening.asked() }
        }
        room.ended = { [weak self, weak room] reason in
            guard let self, let room, self.room === room else { return }
            ended(room, reason: reason)
        }
        #if DEBUG
            if RoomDemo.isOn {
                return replay()
            }
        #endif
        let before = released
        starting = Task {
            await before?.value
            await room.start()
        }
    }

    #if DEBUG
        /// Plays a recorded room, in its own time.
        private func replay() {
            Task {
                let began = Date.now
                for step in RoomDemo.steps {
                    try? await Task.sleep(for: .seconds(max(0, step.at - Date.now.timeIntervalSince(began))))
                    guard room != nil, let snapshot = RoomDemo.snapshot(step) else { return }
                    adopt(snapshot, speaking: step.speaking)
                    if step.speaking {
                        Loudness.shared.feed(0.5 + 0.4 * Double.random(in: 0 ... 1))
                    }
                }
            }
        }
    #endif

    /// The room as its server describes it, as what the page shows.
    private func adopt(_ snapshot: LiveRoom.Snapshot, speaking: Bool) {
        guard room != nil, phase != .off else { return }
        let now: Phase = switch snapshot.state {
        case .connecting: .connecting
        // the server's packets never stop; the sound says who has the floor.
        case .ready, .listening, .muted, .speaking: speaking ? .speaking : .listening
        case .ending, .ended, .error: phase
        }
        if phase != now {
            phase = now
        }
        if !journalIdentity, snapshot.state.isJoined {
            opening.join()
        }
        let identity = journalIdentity ? snapshot.identity : nil
        // a line that finished is held by the session before the turn
        // that shows it moves on: one update.
        let finished = finals.note(
            snapshot.transcripts,
            room: opening.ordinal,
            doubt: opening.doubt,
            identity: identity
        )
        if !finished.isEmpty {
            hold(finished)
        }
        var turn = Self.turn(snapshot.transcripts)
        // either side's line is named by its room, to match it to its row.
        turn.identity = turn.line.isEmpty && turn.mineLine.isEmpty ? nil : identity
        turn.mineFinals = Self.finals(snapshot.transcripts, identity: identity)
        if !turn.line.isEmpty {
            (turn.room, turn.doubt) = (opening.ordinal, opening.doubt)
            turn.order = finals.place(of: turn.line)
        }
        if turn != said {
            said = turn
            saidAt = .now
        } else if turn.settled, !speaking, Date.now.timeIntervalSince(saidAt) > Self.linger {
            // said and heard: the person's words leave the room. the
            // voice's line, when its record is late, is held.
            said = Turn()
        }
    }

    private func note(mine: Bool, _ text: String) {
        exchange.append(Line(id: (exchange.last?.id ?? 0) + 1, mine: mine, text: text))
        // the room shows the last few; the feed has them all.
        if exchange.count > 6 {
            exchange.removeFirst(exchange.count - 6)
        }
    }

    func end() {
        guard phase != .off else { return }
        if let room {
            HangWatch.note("live voice ended from the page")
            // its `ended` puts the room away.
            return room.end()
        }
        if isRoom {
            // interrupted, or waiting to rejoin: the room is already over.
            rejoining?.cancel()
            // the interrupted room may not be let go yet: the next start waits.
            if let left {
                owe(left)
            }
            (rejoining, left, again) = (nil, nil, nil)
            isRoom = false
            phase = .off
            return
        }
        // words said and not yet sent stay with the person, as text; the
        // capture's own late ending is retired below and cannot keep them
        // twice.
        if phase == .listening {
            keep(heard)
        }
        epoch += 1
        phase = .off
        sent = nil
        heard = ""
        listener.cancel(owner: owner)
        speaker.stop()
    }

    /// Cuts an answer short and listens: the person has something to say.
    func interrupt() {
        guard phase == .speaking else { return }
        if let room {
            return room.interrupt()
        }
        epoch += 1
        speaker.stop()
        listen()
    }

    /// The session changed: a turn ended, or a send settled. Looks only at
    /// the input this conversation sent.
    func sessionChanged() {
        guard phase == .working, let sent, let session else { return }
        if session.failed(sent) {
            // the row that says so offers retry; the room does not wait
            // on an answer that may never come.
            return end()
        }
        switch session.reply(sent) {
        case .pending: break
        case .none:
            // interrupted, failed, or nothing said: there is no answer to
            // speak, and an earlier one is not this input's.
            self.sent = nil
            listen()
        case let .text(answer):
            self.sent = nil
            speak(answer)
        }
    }

    private func listen() {
        heard = ""
        repeats = false
        phase = .listening
        // shut: the room waits, and opens its ear when unmuted.
        guard !muted else { return }
        let mine = epoch
        let started = listener.start(owner: owner, write: { [weak self] words in
            if self?.epoch == mine {
                self?.heard = words
            }
        }, ended: { [weak self] outcome in
            self?.stoppedListening(outcome, mine)
        })
        if !started {
            session?.report("The microphone is in use by a dictation.")
            end()
        }
    }

    private func stoppedListening(_ outcome: Heard, _ mine: Int) {
        // a capture of an earlier stretch, or one ended with the room.
        guard mine == epoch, phase == .listening, let session else { return }
        repeats = false
        switch outcome {
        case let .final(said):
            let said = said.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !said.isEmpty else { return listen() }
            guard let id = session.send(said) else { return end() }
            note(mine: true, said)
            sent = id
            phase = .working
            // it may have settled already.
            sessionChanged()
        case .empty:
            // a silence, not a message: keep listening.
            listen()
        case .again:
            // the recognizer is starting another way and kept nothing of
            // this capture: the room says so and listens for the whole
            // of it, said again. nothing is sent.
            listen()
            repeats = true
        case let .failed(partial, reason):
            // not a whole utterance: kept to edit, never sent. ending the
            // room is what keeps it, once.
            heard = partial
            if !reason.isEmpty {
                session.report("Live Voice stopped: \(reason)")
            }
            end()
        case let .canceled(partial):
            heard = partial
            end()
        }
    }

    private func keep(_ partial: String) {
        let partial = partial.trimmingCharacters(in: .whitespacesAndNewlines)
        if !partial.isEmpty {
            session?.keep(partial)
        }
    }

    private func speak(_ answer: String) {
        phase = .speaking
        let mine = epoch
        Task {
            // the prose is prepared off the main actor: a long answer is
            // parsed and stripped of its Markdown there.
            let words = await Task.detached(priority: .userInitiated) { Self.spoken(answer) }.value
            // ended or cut in meanwhile: nothing is said late.
            guard mine == epoch, phase == .speaking else { return }
            guard !words.isEmpty else { return listen() }
            note(mine: false, words)
            speaker.speak(words) { [weak self] in
                Task { @MainActor in
                    if let self, mine == self.epoch, self.phase == .speaking {
                        self.listen()
                    }
                }
            }
        }
    }
}

/// Says text aloud. The synthesizer calls its delegate on a thread of its
/// own, so this is not main-actor code; it hands on only the end.
final class Speaker: NSObject, Speaking, AVSpeechSynthesizerDelegate, @unchecked Sendable {
    private let synthesizer = AVSpeechSynthesizer()
    private let lock = NSLock()
    private var done: (@Sendable () -> Void)?
    private var first: VoiceTrace.Once?

    override init() {
        super.init()
        synthesizer.delegate = self
    }

    func speak(_ text: String, done: @escaping @Sendable () -> Void) {
        lock.withLock {
            self.done = done
            first = VoiceTrace.Once("speak: first word")
        }
        VoiceTrace.during("speak: session") {
            let session = AVAudioSession.sharedInstance()
            try? session.setCategory(.playback, mode: .spokenAudio)
            try? session.setActive(true)
        }
        synthesizer.speak(AVSpeechUtterance(string: text))
    }

    func stop() {
        // its end is not reported: whoever stopped it knows.
        lock.withLock { done = nil }
        VoiceTrace.during("speak: stop") {
            synthesizer.stopSpeaking(at: .immediate)
            _ = try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
        }
    }

    func speechSynthesizer(
        _: AVSpeechSynthesizer, willSpeakRangeOfSpeechString range: NSRange, utterance _: AVSpeechUtterance
    ) {
        lock.withLock { first }?.mark()
        // a beat for each word said: the synthesizer gives no level.
        Loudness.shared.feed(0.55 + 0.3 * Double(min(range.length, 9)) / 9)
    }

    func speechSynthesizer(_: AVSpeechSynthesizer, didFinish _: AVSpeechUtterance) {
        let done = lock.withLock { () -> (@Sendable () -> Void)? in
            defer { self.done = nil }
            return self.done
        }
        done?()
    }
}

extension LiveVoice {
    /// Shuts or opens the microphone. Shut, nothing is heard or sent; what
    /// the session says is still spoken.
    func toggleMute() {
        guard phase != .off, phase != .interrupted else { return }
        muted.toggle()
        if let room {
            return room.mute(muted)
        }
        guard phase == .listening else { return }
        if muted {
            // the capture under way is dropped, its words with it.
            epoch += 1
            heard = ""
            listener.cancel(owner: owner)
        } else {
            listen()
        }
    }

    /// Adds `room`'s release to the chain the next start waits for: after
    /// every earlier release and after its own start, which ends a room the
    /// server opened late. Asked again once if its first answer was lost;
    /// past that, the server says whether the session's room is taken.
    private func owe(_ room: CodexRoom) {
        let (before, started) = (released, starting)
        starting = nil
        released = Task {
            await before?.value
            await started?.value
            _ = await room.release()
        }
    }

    /// The room held is over: interrupted, it stays shown with the way
    /// back in; otherwise it is put away, with why when there is a reason.
    private func ended(_ room: CodexRoom, reason: String?) {
        self.room = nil
        said = Turn()
        // the lines it finished are the session's now, not the room's.
        hold = { _ in }
        if room.interrupted {
            left = room
            phase = .interrupted
            return
        }
        isRoom = false
        phase = .off
        again = nil
        owe(room)
        if let reason {
            report(reason)
        }
    }

    /// Joins the room again after the system interrupted it: a new room,
    /// asked for only once the server has let the old one go.
    func rejoin() {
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
            isRoom = false
            phase = .off
            // the person's mute holds across the rejoin.
            again(muted)
        }
    }

    /// An answer as it is said: its prose, without the marks of Markdown,
    /// and without code, which is for reading.
    nonisolated static func spoken(_ answer: String) -> String {
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        let plain = { (text: String) in
            (try? AttributedString(markdown: text, options: options)).map { String($0.characters) } ?? text
        }
        var parts: [String] = []
        for block in MarkdownBlock.parse(answer) {
            switch block {
            case let .heading(_, text), let .paragraph(text), let .quote(text): parts.append(plain(text))
            case let .list(items): parts.append(contentsOf: items.map { plain($0.text) })
            case .code: parts.append("There is code on screen.")
            case .visual: parts.append("There is a diagram on screen.")
            case .rule: break
            // a table read aloud is its rows, each cell after its column.
            case let .table(header, rows, _, _):
                for row in rows {
                    parts.append(zip(header, row).filter { !$0.1.isEmpty }.map { "\(plain($0.0)): \(plain($0.1))" }
                        .joined(separator: ". "))
                }
            }
        }
        return parts.joined(separator: "\n")
    }
}
