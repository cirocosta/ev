import AVFoundation
import Speech
import SwiftUI

/// How one capture of speech ended. Only a recognition that finished well
/// is the person's whole utterance; the others carry what was heard until
/// then, to keep as text the person can edit, never to act on.
enum Heard: Equatable, Sendable {
    case final(String)
    case failed(partial: String, reason: String)
    /// Ended by the person or the app before the recognizer finished.
    case canceled(partial: String)
    /// A silence: nothing was said.
    case empty
    /// The recognizer could not start where it was tried, and the next
    /// capture is tried elsewhere. Nothing of this capture is kept: what
    /// the microphone took before the failure is lost, so anything heard
    /// later would be the end of an utterance, not the utterance.
    case again
}

/// One recognition of speech: the system's, or a stand-in under test.
protocol SpeechRecognizing: AnyObject, Sendable {
    /// Whether this device can recognize speech without the network.
    var supportsOnDevice: Bool { get }
    /// Starts capturing and recognizing. `heard` gets the words so far,
    /// whether the recognizer finished, and why it failed if it did, on a
    /// queue of the recognizer's.
    func begin(onDevice: Bool, heard: @escaping @Sendable (String?, Bool, String?) -> Void) throws
    /// No more audio: the recognizer finishes what it has.
    func endAudio()
    /// Stops capturing and drops the recognition.
    func cancel()
}

/// Speech to text, for the whole app: one capture at a time, owned by
/// whoever started it. What is said appears as it is said; a capture ends
/// when its owner finishes it, after a pause in speech, or when canceled.
@MainActor @Observable
final class Dictation {
    static let shared = Dictation()

    /// Who captures now, nil when no one does.
    private(set) var owner: String?
    /// Why dictation could not start, in words for the person.
    var problem: String?
    /// Speech cannot be recognized on this device: the person is asked
    /// whether to use Apple's servers, and nothing is sent until they agree.
    var asksForNetwork = false

    /// The person agreed to have speech recognized on Apple's servers.
    static var networkAllowed: Bool {
        get {
            UserDefaults.standard.bool(forKey: "dictation.network")
                || ProcessInfo.processInfo.environment["EV_DICTATE_NETWORK"] != nil
        }
        set { UserDefaults.standard.set(newValue, forKey: "dictation.network") }
    }

    /// How long a silence ends a capture, and how long the recognizer may
    /// take to finish once the audio ended.
    static let pauseToStop: Duration = .seconds(1.8)
    static let finishWithin: Duration = .seconds(4)

    @ObservationIgnored private let permitted: @Sendable () async -> Bool
    @ObservationIgnored private let makeSpeech: @MainActor () -> SpeechRecognizing?
    @ObservationIgnored private var speech: SpeechRecognizing?
    /// Retires what belongs to an earlier capture: a permission answer, a
    /// recognizer's callback, a timer.
    @ObservationIgnored private var generation = 0
    @ObservationIgnored private var partial = ""
    /// This capture is recognized on the device.
    @ObservationIgnored private var local = false
    /// Whose next capture is tried over the network: the owner whose
    /// local recognition just failed before a word, where the person
    /// chose the network for that. One capture, and only that owner's: any
    /// other start drops it, so does leaving the page, and nothing is
    /// remembered beyond it. A failure before the first word may be an
    /// interruption, which says nothing about the device's speech model.
    @ObservationIgnored private var retryOverNetwork: String?
    /// This capture is that retry.
    @ObservationIgnored private var overNetwork = false
    /// The audio ended and the recognizer is asked for what it heard.
    @ObservationIgnored private var finishing = false
    @ObservationIgnored private var write: ((String) -> Void)?
    @ObservationIgnored private var ended: ((Heard) -> Void)?
    @ObservationIgnored private var timer: Task<Void, Never>?

    init(
        permitted: @escaping @Sendable () async -> Bool = SystemSpeech.permitted,
        makeSpeech: @escaping @MainActor () -> SpeechRecognizing? = { SystemSpeech() }
    ) {
        self.permitted = permitted
        self.makeSpeech = makeSpeech
    }

    /// Starts a capture for `owner`; false when another owner captures.
    /// `write` gets the words so far; `ended` is called once, with how the
    /// capture ended.
    @discardableResult
    func start(owner: String, write: @escaping (String) -> Void, ended: @escaping (Heard) -> Void) -> Bool {
        guard self.owner == nil else { return false }
        self.owner = owner
        overNetwork = retryOverNetwork == owner
        retryOverNetwork = nil
        self.write = write
        self.ended = ended
        partial = ""
        finishing = false
        problem = nil
        generation += 1
        let mine = generation
        Task { await begin(mine) }
        return true
    }

    /// The owner is done speaking: the recognizer finishes what it heard.
    func finish(owner: String) {
        guard self.owner == owner, let speech else { return }
        speech.endAudio()
        finishing = true
        let mine = generation
        timer?.cancel()
        timer = Task {
            // a recognizer that never finishes did not hear a whole
            // utterance: what it has is kept, not acted on.
            try? await Task.sleep(for: Self.finishWithin)
            if !Task.isCancelled, mine == generation {
                end(.canceled(partial: partial))
            }
        }
    }

    /// Drops the owner's capture, wherever it stands: awaiting permission,
    /// capturing, or finishing.
    func cancel(owner: String) {
        guard self.owner == owner else { return }
        end(.canceled(partial: partial))
    }

    /// What a field holds: what was there, then what was heard.
    nonisolated static func merge(before: String, heard: String) -> String {
        let before = before.trimmingCharacters(in: .whitespaces)
        if before.isEmpty || heard.isEmpty {
            return before + heard
        }
        return before + (before.hasSuffix("\n") ? "" : " ") + heard
    }

    private func begin(_ mine: Int) async {
        let allowed = await permitted()
        // ended while the permission was asked: the microphone never starts.
        guard mine == generation else { return }
        guard allowed else {
            problem = "Allow the microphone and speech recognition in Settings to dictate."
            return end(.failed(partial: "", reason: "not permitted"))
        }
        guard let speech = makeSpeech() else {
            problem = "Dictation is not available right now."
            return end(.failed(partial: "", reason: "unavailable"))
        }
        // on the device, so nothing said leaves it. where the device cannot,
        // the network is used only if the person chose that.
        guard speech.supportsOnDevice || Self.networkAllowed else {
            asksForNetwork = true
            return end(.failed(partial: "", reason: "not available on this device"))
        }
        // the choice as it stands now, not as it stood when the last
        // capture failed.
        local = speech.supportsOnDevice && !(overNetwork && Self.networkAllowed)
        do {
            try speech.begin(onDevice: local) { [weak self] words, final, failure in
                Task { @MainActor in self?.heard(mine, words, final: final, failure: failure) }
            }
        } catch {
            // a start that failed part way took something: give it back.
            speech.cancel()
            problem = "The microphone could not start: \(error.localizedDescription)"
            return end(.failed(partial: "", reason: error.localizedDescription))
        }
        self.speech = speech
        restartPause(mine)
    }

    private func heard(_ mine: Int, _ words: String?, final: Bool, failure: String?) {
        // a recognition that was retired still calls back.
        guard mine == generation else { return }
        if let words, !words.isEmpty {
            partial = words
            write?(words)
            restartPause(mine)
        }
        if let failure {
            if partial.isEmpty, finishing {
                // asked for what it heard after a silence, a recognizer
                // answers with an error: no one spoke, and nothing failed.
                return end(.empty)
            }
            // the device claims it can recognize speech and cannot start:
            // its speech model is not there yet.
            let localFailed = partial.isEmpty && local
            if localFailed, Self.networkAllowed {
                // the person already chose apple's servers for when the
                // device cannot: this is that case. not within this
                // capture, though: the microphone may have taken the start
                // of what was said before the failure, and a recognition
                // begun now would hear the rest as if it were the whole.
                // this capture ends with nothing; the next one starts over
                // the network from its first sound, if the same owner
                // starts it; the one after tries the device again.
                retryOverNetwork = owner
                return end(.again)
            }
            if localFailed {
                asksForNetwork = true
            } else {
                problem = "Dictation stopped: \(failure)"
            }
            end(.failed(partial: partial, reason: failure))
        } else if final {
            end(partial.isEmpty ? .empty : .final(partial))
        }
    }

    private func end(_ outcome: Heard) {
        guard owner != nil else { return }
        generation += 1
        timer?.cancel()
        speech?.cancel()
        speech = nil
        owner = nil
        write = nil
        let ended = ended
        self.ended = nil
        ended?(outcome)
    }

    /// A pause in speech ends the capture, so it needs no second tap.
    private func restartPause(_ mine: Int) {
        timer?.cancel()
        timer = Task {
            // longer before the first word: a person takes a breath.
            try? await Task.sleep(for: partial.isEmpty ? .seconds(6) : Self.pauseToStop)
            if !Task.isCancelled, mine == generation, let owner {
                finish(owner: owner)
            }
        }
    }
}

/// The system's recognizer and the microphone. The frameworks call back on
/// threads of their own, so this is isolated to nothing and hands on plain
/// values; a closure written inside a main-actor class would be taken for
/// main-actor code and stop the app when called elsewhere.
final class SystemSpeech: SpeechRecognizing, @unchecked Sendable {
    private let recognizer: SFSpeechRecognizer
    private var request: SFSpeechAudioBufferRecognitionRequest?
    private var task: SFSpeechRecognitionTask?
    private var engine: AVAudioEngine?
    private nonisolated(unsafe) static var fileHeard = false

    init?() {
        guard let recognizer = SFSpeechRecognizer(), recognizer.isAvailable else { return nil }
        self.recognizer = recognizer
    }

    var supportsOnDevice: Bool {
        recognizer.supportsOnDeviceRecognition
    }

    static let permitted: @Sendable () async -> Bool = {
        let speech = await withCheckedContinuation { (continuation: CheckedContinuation<Bool, Never>) in
            SFSpeechRecognizer.requestAuthorization { continuation.resume(returning: $0 == .authorized) }
        }
        guard speech else { return false }
        if ProcessInfo.processInfo.environment["EV_DICTATE_FILE"] != nil {
            return true
        }
        return await AVAudioApplication.requestRecordPermission()
    }

    func begin(onDevice: Bool, heard: @escaping @Sendable (String?, Bool, String?) -> Void) throws {
        let request = SFSpeechAudioBufferRecognitionRequest()
        request.shouldReportPartialResults = true
        request.addsPunctuation = true
        request.requiresOnDeviceRecognition = onDevice
        self.request = request
        if let path = ProcessInfo.processInfo.environment["EV_DICTATE_FILE"] {
            // a development run: a spoken file stands in for the microphone,
            // heard once; a conversation that listens again hears silence.
            if !Self.fileHeard {
                Self.fileHeard = true
                let file = try AVAudioFile(forReading: URL(fileURLWithPath: path))
                if let buffer = AVAudioPCMBuffer(
                    pcmFormat: file.processingFormat, frameCapacity: AVAudioFrameCount(file.length)
                ) {
                    try file.read(into: buffer)
                    request.append(buffer)
                    request.endAudio()
                }
            }
        } else {
            let session = AVAudioSession.sharedInstance()
            try VoiceTrace.during("listen: category") {
                try session.setCategory(.record, mode: .measurement, options: .duckOthers)
            }
            let engine = AVAudioEngine()
            // owned from here: whatever fails next, `cancel` finds the
            // engine and gives back all that was taken, the tap and the
            // audio session with it.
            self.engine = engine
            do {
                try VoiceTrace.during("listen: activate") {
                    try session.setActive(true, options: .notifyOthersOnDeactivation)
                }
                try hear(with: engine, into: request)
            } catch {
                cancel()
                throw error
            }
        }
        task = recognizer.recognitionTask(with: request) { result, error in
            heard(
                result?.bestTranscription.formattedString, result?.isFinal == true,
                error.map { "\($0.localizedDescription) (\(($0 as NSError).domain) \(($0 as NSError).code))" }
            )
        }
    }

    /// Taps the microphone into the request and starts the engine.
    private func hear(with engine: AVAudioEngine, into request: SFSpeechAudioBufferRecognitionRequest) throws {
        let input = engine.inputNode
        // appending to a request is safe from the audio thread.
        nonisolated(unsafe) let sink = request
        let first = VoiceTrace.Once("listen: first sound")
        try VoiceTrace.during("listen: engine") {
            input.installTap(onBus: 0, bufferSize: 1024, format: input.outputFormat(forBus: 0)) { buffer, _ in
                first.mark()
                sink.append(buffer)
                // how loud it is, for whoever shows the microphone at work.
                Loudness.shared.hear(buffer)
            }
            engine.prepare()
            try engine.start()
        }
    }

    func endAudio() {
        stopEngine()
        request?.endAudio()
    }

    func cancel() {
        stopEngine()
        task?.cancel()
        task = nil
        request = nil
        // the microphone is released, and whatever played before resumes.
        VoiceTrace.during("listen: deactivate") {
            _ = try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
        }
    }

    private func stopEngine() {
        guard let engine else { return }
        VoiceTrace.during("listen: stop") {
            engine.stop()
            engine.inputNode.removeTap(onBus: 0)
        }
        self.engine = nil
    }
}

extension DictationButton {
    private func capture() {
        field = DictatedField(before: text)
        dictation.start(
            owner: owner,
            write: { heard in
                if let next = field?.write(heard, current: text) {
                    text = next
                } else {
                    dictation.cancel(owner: owner)
                }
            },
            // whatever was heard stays in the field, to edit or send.
            ended: { outcome in
                field = nil
                // the device could not start: once more, the other way.
                if outcome == .again {
                    return capture()
                }
                if let problem = dictation.problem {
                    report(problem)
                }
            }
        )
    }
}

/// The microphone in a composer's field: tap to dictate, tap again when
/// done. It is dimmed while something else in the app holds the microphone.
struct DictationButton: View {
    @Binding var text: String
    /// Starts a capture when set, as a tap would, and is cleared.
    var begin: Binding<Bool> = .constant(false)
    /// Says why dictation failed, in the composer's own error line.
    let report: (String) -> Void

    @State private var owner = "composer-\(UUID().uuidString)"
    /// The field as the capture last wrote it, while one runs.
    @State private var field: DictatedField?
    private let dictation = Dictation.shared

    private var listening: Bool {
        dictation.owner == owner
    }

    var body: some View {
        Button {
            if listening {
                dictation.finish(owner: owner)
            } else {
                capture()
            }
        } label: {
            // the microphone itself, filled, while it listens: the waveform
            // is live voice's sign, beside it in the composer.
            Image(systemName: listening ? "mic.fill" : "mic")
                .font(.system(size: 17, weight: .medium))
                .contentTransition(.symbolEffect(.replace))
                .foregroundStyle(listening ? AnyShapeStyle(.tint) : AnyShapeStyle(Theme.inkDim))
                // the voice shows behind it, as in the live room: a disc
                // that swells with each word, drawn only while it listens.
                .background {
                    if listening {
                        Breath(liveliness: .lively)
                            .frame(width: 30, height: 30)
                            .transition(.scale(scale: 0.4).combined(with: .opacity))
                    }
                }
                .animation(.snappy(duration: 0.25), value: listening)
                .frame(width: 44, height: 44)
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .disabled(dictation.owner != nil && !listening)
        .sensoryFeedback(.selection, trigger: listening)
        .accessibilityLabel(listening ? "Stop dictation" : "Dictate")
        // asked for from outside, as by the widget's microphone.
        .onChange(of: begin.wrappedValue, initial: true) { _, wanted in
            guard wanted else { return }
            begin.wrappedValue = false
            if dictation.owner == nil {
                capture()
            }
        }
        // typing, sending or clearing takes the field from the capture at
        // once, so a later word cannot undo it.
        .onChange(of: text) {
            if listening, let field, field.written != text {
                dictation.cancel(owner: owner)
            }
        }
        .onDisappear { dictation.cancel(owner: owner) }
        .modifier(NetworkDictationChoice())
    }
}

/// A field a capture writes into while the person may type in it too. The
/// capture owns the field only as long as it still reads as the capture
/// last wrote it: once the person types, sends or clears, their text
/// stands, and nothing heard later replaces it.
struct DictatedField: Equatable {
    private let before: String
    private(set) var written: String

    init(before: String) {
        self.before = before
        written = before
    }

    /// The field with `heard` after what it held, or nil when `current`
    /// is no longer what the capture wrote.
    mutating func write(_ heard: String, current: String) -> String? {
        guard current == written else { return nil }
        written = Dictation.merge(before: before, heard: heard)
        return written
    }
}

/// Asks, once, whether speech may be recognized on Apple's servers when
/// this device cannot do it itself. Nothing is sent before the answer.
struct NetworkDictationChoice: ViewModifier {
    private let dictation = Dictation.shared

    func body(content: Content) -> some View {
        content.confirmationDialog(
            "Dictation on this device isn't available",
            isPresented: Binding(get: { dictation.asksForNetwork }, set: { dictation.asksForNetwork = $0 }),
            titleVisibility: .visible
        ) {
            Button("Use Apple's Servers") { Dictation.networkAllowed = true }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text(
                "ev can send what you say to Apple to turn it into text. "
                    + "Nothing is sent unless you allow it; then tap the microphone again."
            )
        }
    }
}
