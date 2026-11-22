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
        case listening
        /// What was said is with the session; its turn runs.
        case working
        case speaking
    }

    private(set) var phase = Phase.off
    /// What is being said, as the recognizer hears it.
    private(set) var heard = ""

    @ObservationIgnored private let listener: Listening
    @ObservationIgnored private let speaker: Speaking
    @ObservationIgnored private var session: VoiceSession?
    /// The input this conversation waits on, once sent.
    @ObservationIgnored private var sent: String?
    /// Retires what belongs to an earlier stretch of the conversation: a
    /// capture's end, prose still being prepared, a speaker's callback.
    @ObservationIgnored private var epoch = 0
    @ObservationIgnored private let owner = "live-\(UUID().uuidString)"

    init(listener: Listening = Dictation.shared, speaker: Speaking = Speaker()) {
        self.listener = listener
        self.speaker = speaker
    }

    var isOn: Bool {
        phase != .off
    }

    func start(with session: VoiceSession) {
        guard phase == .off else { return }
        self.session = session
        listen()
    }

    func end() {
        guard phase != .off else { return }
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
        phase = .listening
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
        switch outcome {
        case let .final(said):
            let said = said.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !said.isEmpty else { return listen() }
            guard let id = session.send(said) else { return end() }
            sent = id
            phase = .working
            // it may have settled already.
            sessionChanged()
        case .empty:
            // a silence, not a message: keep listening.
            listen()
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
            speaker.speak(words) { [weak self] in
                Task { @MainActor in
                    if let self, mine == self.epoch, self.phase == .speaking {
                        self.listen()
                    }
                }
            }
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
            case .rule: break
            }
        }
        return parts.joined(separator: "\n")
    }
}

/// Says text aloud. The synthesizer calls its delegate on a thread of its
/// own, so this is not main-actor code; it hands on only the end.
final class Speaker: NSObject, Speaking, AVSpeechSynthesizerDelegate, @unchecked Sendable {
    private let synthesizer = AVSpeechSynthesizer()
    private let lock = NSLock()
    private var done: (@Sendable () -> Void)?

    override init() {
        super.init()
        synthesizer.delegate = self
    }

    func speak(_ text: String, done: @escaping @Sendable () -> Void) {
        lock.withLock { self.done = done }
        let session = AVAudioSession.sharedInstance()
        try? session.setCategory(.playback, mode: .spokenAudio)
        try? session.setActive(true)
        synthesizer.speak(AVSpeechUtterance(string: text))
    }

    func stop() {
        // its end is not reported: whoever stopped it knows.
        lock.withLock { done = nil }
        synthesizer.stopSpeaking(at: .immediate)
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }

    func speechSynthesizer(_: AVSpeechSynthesizer, didFinish _: AVSpeechUtterance) {
        let done = lock.withLock { () -> (@Sendable () -> Void)? in
            defer { self.done = nil }
            return self.done
        }
        done?()
    }
}

/// What a voice conversation is doing, above the composer: tap it while
/// it speaks to cut in, or end it.
struct LiveVoiceBar: View {
    let live: LiveVoice

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: live.phase == .speaking ? "speaker.wave.2" : "waveform")
                .font(.system(size: 17, weight: .medium))
                .symbolEffect(.variableColor.iterative, isActive: live.phase != .working)
                .contentTransition(.symbolEffect(.replace))
                .frame(width: 24)
            Text(label)
                .font(.subheadline)
                .lineLimit(2)
                .multilineTextAlignment(.leading)
                .contentTransition(.opacity)
                .frame(maxWidth: .infinity, alignment: .leading)
            Button("End") { live.end() }
                .font(.subheadline.weight(.semibold))
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
        .contentShape(.rect)
        .onTapGesture { live.interrupt() }
        .glassEffect(.regular, in: .rect(cornerRadius: Radius.panel))
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("live-voice")
        .accessibilityValue(label)
        .sensoryFeedback(.selection, trigger: live.phase)
        .modifier(NetworkDictationChoice())
    }

    private var label: String {
        switch live.phase {
        case .off: ""
        case .listening: live.heard.isEmpty ? "Listening" : live.heard
        case .working: "Working"
        case .speaking: "Speaking. Tap to cut in."
        }
    }
}
