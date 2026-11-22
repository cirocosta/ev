import AVFoundation
import EvKit
import SwiftUI

/// A conversation by voice with a session: it listens, sends what was
/// said when the person pauses, speaks the answer when the turn ends, and
/// listens again, until it is ended.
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

    @ObservationIgnored private let dictation = Dictation()
    @ObservationIgnored private let speaker = Speaker()
    @ObservationIgnored private weak var model: SessionModel?

    var isOn: Bool {
        phase != .off
    }

    func start(with model: SessionModel) {
        guard phase == .off else { return }
        self.model = model
        dictation.ended = { [weak self] heardSomething in self?.stoppedListening(heardSomething) }
        listen()
    }

    func end() {
        phase = .off
        dictation.stop()
        speaker.stop()
        heard = ""
    }

    /// Cuts an answer short and listens: the person has something to say.
    func interrupt() {
        guard phase == .speaking else { return }
        speaker.stop()
        listen()
    }

    /// A turn ended with `answer` as its last message: said aloud when it
    /// answers what this conversation sent.
    func turnEnded(answer: String?) {
        guard phase == .working else { return }
        let words = answer.map(Self.spoken) ?? ""
        guard !words.isEmpty else {
            listen()
            return
        }
        phase = .speaking
        speaker.speak(words) { [weak self] in
            Task { @MainActor in
                if self?.phase == .speaking {
                    self?.listen()
                }
            }
        }
    }

    private func listen() {
        heard = ""
        phase = .listening
        Task {
            await dictation.start(into: Binding(get: { self.heard }, set: { self.heard = $0 }))
            if let problem = dictation.problem {
                model?.error = problem
                end()
            }
        }
    }

    private func stoppedListening(_ heardSomething: Bool) {
        guard phase == .listening else { return }
        if let problem = dictation.problem {
            // it cannot hear: say why and end, not listen in a loop.
            model?.error = problem
            end()
            return
        }
        let said = heard.trimmingCharacters(in: .whitespacesAndNewlines)
        guard heardSomething, !said.isEmpty, let model else {
            // a silence, not a message: keep listening.
            listen()
            return
        }
        // while a turn runs, what is said steers it; else it starts one.
        model.send(said, mode: model.state.isRunning ? .steer : .queue)
        phase = .working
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
private final class Speaker: NSObject, AVSpeechSynthesizerDelegate, @unchecked Sendable {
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
        lock.withLock { done = nil }
        synthesizer.stopSpeaking(at: .immediate)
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
        .glassEffect(.regular, in: .rect(cornerRadius: 20))
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("live-voice")
        .accessibilityValue(label)
        .sensoryFeedback(.selection, trigger: live.phase)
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
