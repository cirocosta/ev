import AVFoundation
import EvVoice
import Speech

/// Recognition is local. Only the composer may send the resulting text.
@MainActor
protocol Dictating: AnyObject {
    typealias Update = @MainActor @Sendable (_ text: String?, _ final: Bool, _ error: String?) -> Void
    func start(_ update: @escaping Update) async throws
    func finish()
    func cancel()
}

#if DEBUG
    /// The room replay must never ask for a real microphone, even if
    /// someone presses Dictate while comparing the two controls.
    @MainActor final class DictationDemo: Dictating {
        private var words = ""
        private var result: Update?
        private var task: Task<Void, Never>?

        func start(_ update: @escaping Update) async throws {
            result = update
            task = Task {
                for word in "Read the two failing tests and explain what changed.".split(separator: " ") {
                    do { try await Task.sleep(for: .milliseconds(430)) } catch { return }
                    words += (words.isEmpty ? "" : " ") + word
                    MacSound.inputLevel.feed(0.65)
                    update(words, false, nil)
                }
            }
        }

        func finish() {
            task?.cancel()
            result?(words, true, nil)
        }

        func cancel() {
            task?.cancel()
            result = nil
        }
    }
#endif

@MainActor
final class Dictation: Dictating {
    private let graph: AudioGraph
    private let request = SFSpeechAudioBufferRecognitionRequest()
    private var task: SFSpeechRecognitionTask?
    private var recognizer: SFSpeechRecognizer?

    init(selected: Microphone?) {
        graph = AudioGraph(selected: selected)
    }

    func start(_ update: @escaping Update) async throws {
        guard await Self.allowed() else { throw Problem.denied }
        try Task.checkCancellation()
        guard let recognizer = SFSpeechRecognizer(), recognizer.isAvailable, recognizer.supportsOnDeviceRecognition
        else { throw Problem.unavailable }
        self.recognizer = recognizer
        request.requiresOnDeviceRecognition = true
        request.shouldReportPartialResults = true
        request.addsPunctuation = true
        task = Self.recognize(recognizer, request, update)
        let input = Sink(request: request)
        try await Task.detached(priority: .userInitiated) { [graph] in
            try graph.start { _ in
                { buffer, _ in
                    input.request.append(buffer)
                    input.level.hear(buffer)
                }
            } lost: {
                Task { @MainActor in update(nil, false, SoundFailure.route.localizedDescription) }
            }
        }.value
    }

    func finish() {
        graph.stop()
        request.endAudio()
    }

    func cancel() {
        graph.stop()
        task?.cancel()
        task = nil
        recognizer = nil
    }

    /// The tap only appends audio. Recognition and cancellation stay on
    /// the main actor, and callbacks can arrive on a framework thread.
    private struct Sink: @unchecked Sendable {
        let request: SFSpeechAudioBufferRecognitionRequest
        let level = MacSound.inputLevel
    }

    private nonisolated static func recognize(
        _ recognizer: SFSpeechRecognizer, _ request: SFSpeechAudioBufferRecognitionRequest, _ update: @escaping Update,
    ) -> SFSpeechRecognitionTask {
        recognizer.recognitionTask(with: request) { result, error in
            let text = result?.bestTranscription.formattedString
            let final = result?.isFinal == true
            let problem = error?.localizedDescription
            Task { @MainActor in update(text, final, problem) }
        }
    }

    private nonisolated static func allowed() async -> Bool {
        await withCheckedContinuation { next in
            SFSpeechRecognizer.requestAuthorization { next.resume(returning: $0 == .authorized) }
        }
    }

    private enum Problem: LocalizedError {
        case denied, unavailable

        var errorDescription: String? {
            switch self {
            case .denied: "Allow Speech Recognition in System Settings → Privacy & Security to dictate."
            case .unavailable: "On-device dictation is unavailable for this language. Check Keyboard → Dictation."
            }
        }
    }
}
