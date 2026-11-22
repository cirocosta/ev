import AVFoundation
import Speech
import SwiftUI

/// Speech to text for a composer: what is said appears in the field as it
/// is said. Recognition runs on the device where the device can; it stops
/// when tapped again or after a pause in speech.
@MainActor @Observable
final class Dictation {
    private(set) var listening = false
    /// Why dictation could not start, in words for the person.
    var problem: String?

    @ObservationIgnored private var engine: AVAudioEngine?
    @ObservationIgnored private var request: SFSpeechAudioBufferRecognitionRequest?
    @ObservationIgnored private var task: SFSpeechRecognitionTask?
    @ObservationIgnored private var pause: Task<Void, Never>?
    /// Puts what was heard so far into the field.
    @ObservationIgnored private var write: ((String) -> Void)?
    /// Called once when a dictation ends, with whether anything was heard.
    @ObservationIgnored var ended: ((_ heardSomething: Bool) -> Void)?
    @ObservationIgnored private var heardSomething = false
    /// The field being dictated into, and whether this try recognizes on
    /// the device: what a second try with the servers needs to know.
    @ObservationIgnored private var target: Binding<String>?
    @ObservationIgnored private var local = false
    @ObservationIgnored private var attempt = 0

    private static var fileHeard = false

    /// How long a silence ends a dictation.
    static let pauseToStop: Duration = .seconds(1.8)

    func toggle(into text: Binding<String>) {
        if listening {
            stop()
        } else {
            Task { await start(into: text) }
        }
    }

    func start(into text: Binding<String>) async {
        await start(into: text, onDevice: true)
    }

    private func start(into text: Binding<String>, onDevice: Bool) async {
        guard !listening else { return }
        problem = nil
        guard await Self.permitted() else {
            problem = "Allow the microphone and speech recognition in Settings to dictate."
            return
        }
        guard let recognizer = SFSpeechRecognizer(), recognizer.isAvailable else {
            problem = "Dictation is not available right now."
            return
        }
        let request = SFSpeechAudioBufferRecognitionRequest()
        request.shouldReportPartialResults = true
        request.addsPunctuation = true
        // on the device when it can: nothing said leaves the phone. a
        // device may claim it can before its speech model is there; then
        // the recognizer fails to start and `heard` tries apple's servers.
        request.requiresOnDeviceRecognition = onDevice && recognizer.supportsOnDeviceRecognition
        local = request.requiresOnDeviceRecognition
        target = text
        do {
            try listen(for: request)
        } catch {
            problem = "The microphone could not start: \(error.localizedDescription)"
            return
        }
        let before = text.wrappedValue
        write = { text.wrappedValue = Self.merge(before: before, heard: $0) }
        self.request = request
        heardSomething = false
        listening = true
        attempt += 1
        let attempt = attempt
        task = Self.recognize(request, with: recognizer) { [weak self] words, done, failure in
            Task { @MainActor in
                // a recognition that was dropped still calls back.
                if self?.attempt == attempt {
                    self?.heard(words, done: done, failure: failure)
                }
            }
        }
        restartPause()
    }

    func stop() {
        guard listening else { return }
        listening = false
        pause?.cancel()
        engine?.stop()
        engine?.inputNode.removeTap(onBus: 0)
        engine = nil
        // the recognizer still sends its final words, then `heard` finishes.
        request?.endAudio()
    }

    /// What the field holds: what was there, then what was heard.
    nonisolated static func merge(before: String, heard: String) -> String {
        let before = before.trimmingCharacters(in: .whitespaces)
        if before.isEmpty || heard.isEmpty {
            return before + heard
        }
        return before + (before.hasSuffix("\n") ? "" : " ") + heard
    }

    private func heard(_ words: String?, done: Bool, failure: String?) {
        if let failure, !heardSomething, listening {
            if local, let target {
                // the recognizer on the device could not start: once more,
                // with the one on apple's servers.
                abandon()
                Self.fileHeard = false
                Task { await start(into: target, onDevice: false) }
                return
            }
            // a recognizer that fails before any word says why; one that
            // ends on silence has nothing to report.
            problem = "Dictation stopped: \(failure)"
        }
        if let words, !words.isEmpty {
            heardSomething = true
            write?(words)
            if listening {
                restartPause()
            }
        }
        if done {
            finish()
        }
    }

    /// Drops a recognition that will not be used, without ending the
    /// dictation for whoever waits on it.
    private func abandon() {
        stop()
        task?.cancel()
        task = nil
        request = nil
    }

    private func finish() {
        stop()
        task = nil
        request = nil
        write = nil
        target = nil
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
        ended?(heardSomething)
    }

    /// A pause in speech ends the dictation, so it needs no second tap.
    private func restartPause() {
        pause?.cancel()
        pause = Task { [weak self] in
            // longer before the first word: a person takes a breath.
            try? await Task.sleep(for: self?.heardSomething == true ? Self.pauseToStop : .seconds(6))
            if !Task.isCancelled {
                self?.stop()
            }
        }
    }

    /// Feeds the request from the microphone, or in a development run from
    /// the audio file `EV_DICTATE_FILE` names, through the same recognizer.
    private func listen(for request: SFSpeechAudioBufferRecognitionRequest) throws {
        if let path = ProcessInfo.processInfo.environment["EV_DICTATE_FILE"] {
            // heard once: a conversation that listens again hears silence
            // then, as from a person who has said their piece.
            guard !Self.fileHeard else { return }
            Self.fileHeard = true
            let file = try AVAudioFile(forReading: URL(fileURLWithPath: path))
            guard let buffer = AVAudioPCMBuffer(
                pcmFormat: file.processingFormat, frameCapacity: AVAudioFrameCount(file.length)
            ) else { return }
            try file.read(into: buffer)
            request.append(buffer)
            request.endAudio()
            return
        }
        let session = AVAudioSession.sharedInstance()
        try session.setCategory(.record, mode: .measurement, options: .duckOthers)
        try session.setActive(true, options: .notifyOthersOnDeactivation)
        let engine = AVAudioEngine()
        Self.tap(engine, into: request)
        engine.prepare()
        try engine.start()
        self.engine = engine
    }
}

/// the frameworks call these back on threads of their own. a closure written
/// inside the main-actor class above would be taken for main-actor code and
/// stop the app when called elsewhere, so they are written here, isolated to
/// nothing, and hand only plain values on.
private extension Dictation {
    nonisolated static func permitted() async -> Bool {
        let speech = await withCheckedContinuation { (continuation: CheckedContinuation<Bool, Never>) in
            SFSpeechRecognizer.requestAuthorization { continuation.resume(returning: $0 == .authorized) }
        }
        guard speech else { return false }
        if ProcessInfo.processInfo.environment["EV_DICTATE_FILE"] != nil {
            return true
        }
        return await AVAudioApplication.requestRecordPermission()
    }

    /// Starts recognition; `heard` gets the words so far, whether that is
    /// the end, and why it failed if it did, on a queue of the recognizer's.
    nonisolated static func recognize(
        _ request: SFSpeechAudioBufferRecognitionRequest, with recognizer: SFSpeechRecognizer,
        heard: @escaping @Sendable (String?, Bool, String?) -> Void
    ) -> SFSpeechRecognitionTask {
        recognizer.recognitionTask(with: request) { result, error in
            heard(
                result?.bestTranscription.formattedString, result?.isFinal == true || error != nil,
                error.map { "\($0.localizedDescription) (\(($0 as NSError).domain) \(($0 as NSError).code))" }
            )
        }
    }

    /// Sends the microphone's audio to the request, from the audio thread;
    /// appending to a request is safe from any thread.
    nonisolated static func tap(_ engine: AVAudioEngine, into request: SFSpeechAudioBufferRecognitionRequest) {
        nonisolated(unsafe) let sink = request
        let input = engine.inputNode
        input.installTap(onBus: 0, bufferSize: 1024, format: input.outputFormat(forBus: 0)) { buffer, _ in
            sink.append(buffer)
        }
    }
}

/// The microphone in a composer's field: tap to dictate, tap again to stop.
struct DictationButton: View {
    let dictation: Dictation
    @Binding var text: String

    var body: some View {
        Button {
            dictation.toggle(into: $text)
        } label: {
            Image(systemName: dictation.listening ? "waveform" : "mic")
                .font(.system(size: 17, weight: .medium))
                // the waveform moves while it listens; no color is needed
                // to say so.
                .symbolEffect(.variableColor.iterative, isActive: dictation.listening)
                .contentTransition(.symbolEffect(.replace))
                .foregroundStyle(dictation.listening ? AnyShapeStyle(.primary) : AnyShapeStyle(.secondary))
                .frame(width: 44, height: 44)
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .sensoryFeedback(.selection, trigger: dictation.listening)
        .accessibilityLabel(dictation.listening ? "Stop dictation" : "Dictate")
    }
}
