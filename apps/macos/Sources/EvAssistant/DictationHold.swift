import AppKit

/// One hold, one editor. The recognizer can report after cancellation or
/// call back synchronously from finish. Neither may affect a later hold.
@MainActor
final class DictationHold {
    enum Display: Equatable {
        case preparing(CGRect?), listening(String), transcribing, ended(String?)
    }

    private enum Phase { case idle, preparing, listening, finishing, inserting, ended }

    private let voice: VoiceController
    private let destination: any DictationDestination
    private let show: (Display) -> Void
    private var phase = Phase.idle
    private var speech: (any Dictating)?
    private var work: Task<Void, Never>?
    private var monitor: Task<Void, Never>?

    init(
        voice: VoiceController, destination: any DictationDestination,
        show: @escaping (Display) -> Void,
    ) {
        self.voice = voice
        self.destination = destination
        self.show = show
    }

    func start(whileHeld: @escaping () -> Bool = DictationKeys.held) {
        guard phase == .idle, !voice.busy else { return }
        voice.shortcutActive = true
        phase = .preparing
        work = Task {
            guard phase == .preparing else { return }
            do {
                let caret = try await destination.locate()
                guard phase == .preparing else { return }
                guard whileHeld() else { return finish() }
                show(.preparing(caret))
                watch(whileHeld)
                let recognizer = voice.recognizer()
                speech = recognizer
                try await recognizer.start { [weak hold = self] text, final, error in
                    hold?.received(text, final: final, error: error)
                }
                guard phase == .preparing else { return }
                phase = .listening
                show(.listening(""))
                try await Task.sleep(for: voice.recordingLimit)
                finish()
            } catch {
                if !Task.isCancelled {
                    cancel(error.localizedDescription)
                }
            }
        }
    }

    private var needsKeys: Bool {
        phase == .preparing || phase == .listening
    }

    private func watch(_ held: @escaping () -> Bool) {
        // Only poll while a hold is active. Some editors publish no
        // selection-change notifications. Insertion always checks again.
        monitor = Task {
            do {
                while !Task.isCancelled {
                    try await Task.sleep(for: .milliseconds(200))
                    // Secure Event Input can hide both releases. Allow a
                    // normal key up already in the event queue to finish.
                    if needsKeys, !held() {
                        try await Task.sleep(for: .milliseconds(32))
                        if needsKeys, !held() {
                            return cancel("Shortcut interrupted. Dictation canceled.")
                        }
                    }
                    try await destination.validate()
                }
            } catch {
                if !Task.isCancelled {
                    cancel(error.localizedDescription)
                }
            }
        }
    }

    func finish() {
        if phase == .preparing {
            cancel("Hold both keys a little longer, then speak.")
            return
        }
        guard phase == .listening else { return }
        phase = .finishing
        work?.cancel()
        work = Task {
            do { try await Task.sleep(for: voice.finishTimeout) } catch { return }
            cancel("Dictation timed out. Try again.")
        }
        show(.transcribing)
        speech?.finish()
    }

    private func received(_ text: String?, final: Bool, error: String?) {
        guard phase != .ended, phase != .inserting else { return }
        if let error {
            return cancel(error)
        }
        guard final else {
            if phase == .listening, let text {
                show(.listening(text))
            }
            return
        }
        guard phase == .finishing else { return cancel("Dictation ended early. Try again.") }
        let words = (text ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        guard !words.isEmpty else { return cancel("No speech detected.") }
        phase = .inserting
        monitor?.cancel()
        work?.cancel()
        work = Task {
            guard !Task.isCancelled else { return }
            do {
                try await destination.insert(words)
                end()
            } catch {
                if !Task.isCancelled {
                    end(error.localizedDescription)
                }
            }
        }
    }

    func cancel(_ message: String? = nil) {
        // Once the edit is in flight, the editor may have accepted it.
        end(phase == .inserting ? FocusedText.Failure.unconfirmed.localizedDescription : message)
    }

    private func end(_ message: String? = nil) {
        guard phase != .idle, phase != .ended else { return }
        phase = .ended
        work?.cancel()
        monitor?.cancel()
        speech?.cancel()
        speech = nil
        voice.shortcutActive = false
        show(.ended(message))
    }
}
