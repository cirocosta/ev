import AVFoundation

/// What dictation does with the app's one audio session: the system's, or
/// a stand-in under test.
protocol RecordingSession: Sendable {
    func setRecordCategory() throws
    func activate() throws
    func deactivate()
}

struct SystemRecordingSession: RecordingSession {
    func setRecordCategory() throws {
        try VoiceTrace.during("listen: category") {
            try AVAudioSession.sharedInstance().setCategory(.record, mode: .measurement, options: .duckOthers)
        }
    }

    func activate() throws {
        try VoiceTrace.during("listen: activate") {
            try AVAudioSession.sharedInstance().setActive(true, options: .notifyOthersOnDeactivation)
        }
    }

    func deactivate() {
        // the microphone is released, and whatever played before resumes.
        VoiceTrace.during("listen: deactivate") {
            _ = try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
        }
    }
}

/// The microphone held for one recognition: the audio session, and the
/// engine that taps it. It gives back exactly what it took, once, however
/// far its start got: the session is the whole app's, and one given back
/// that was never taken silences whoever does hold it.
final class Microphone: @unchecked Sendable {
    private let session: RecordingSession
    /// This microphone activated the session and has not given it back.
    private var active = false
    private var stop: (() -> Void)?

    init(session: RecordingSession = SystemRecordingSession()) {
        self.session = session
    }

    /// Takes the audio session, then runs `start`, which taps and starts
    /// the engine; `stop` undoes that. A step that throws gives back what
    /// was taken before the error is passed on.
    func open(start: () throws -> Void, stop: @escaping () -> Void) throws {
        try session.setRecordCategory()
        do {
            try session.activate()
            active = true
            // owned from here: a start that fails part way left a tap.
            self.stop = stop
            try start()
        } catch {
            close()
            throw error
        }
    }

    /// Stops the engine; the audio session is kept until `close`.
    func quiet() {
        stop?()
        stop = nil
    }

    /// Gives back all of it; a second time, nothing.
    func close() {
        quiet()
        if active {
            active = false
            session.deactivate()
        }
    }
}
