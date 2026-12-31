import AssistantKit
import AVFoundation
import os

/// A confirmed transcript is delivered to its owner. Audio capture never sends a chat message.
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
    private let daemon: Daemon
    private let capture: DictationCapture
    private var stream: DictationStream?
    private var transfer: Task<Void, Never>?

    init(daemon: Daemon, selected: Microphone?) {
        self.daemon = daemon
        capture = DictationCapture(selected: selected)
    }

    func start(_ update: @escaping Update) async throws {
        let stream = try DictationStream(daemon: daemon)
        self.stream = stream
        try await stream.ready()
        try Task.checkCancellation()
        try await Task.detached(priority: .userInitiated) { [capture] in
            try capture.start()
        }.value
        try Task.checkCancellation()
        transfer = Task { [capture] in
            do {
                let final = try await stream.transcribe(capture.audio) { await update($0, false, nil) }
                try Task.checkCancellation()
                update(final, true, nil)
            } catch {
                if !Task.isCancelled {
                    update(nil, false, error.localizedDescription)
                }
            }
        }
    }

    func finish() {
        capture.finish()
    }

    func cancel() {
        transfer?.cancel()
        stream?.close()
        capture.stop(throwing: CancellationError())
    }
}

/// Only captured samples cross from the audio tap to the socket writer.
/// Finishing shuts the tap and seals the queue before awaiting a final.
final class DictationCapture: Sendable {
    private let graph: AudioGraph
    private let converter = OSAllocatedUnfairLock(initialState: VoiceInput?.none)
    private let sink: DictationStream.Audio.Continuation
    let audio: DictationStream.Audio

    init(selected: Microphone?) {
        graph = AudioGraph(selected: selected)
        (audio, sink) = DictationStream.Audio.makeStream(bufferingPolicy: .bufferingOldest(64))
    }

    var active: Bool {
        graph.active
    }

    func start() throws {
        try graph.start(tap: makeTap) { [weak self] in self?.stop(throwing: SoundFailure.route) }
    }

    func stop(throwing failure: any Error) {
        graph.stop()
        sink.finish(throwing: failure)
    }

    func finish() {
        // Close the microphone first. Take the converter from the last
        // tap only after its in-flight callback has queued the samples.
        graph.stop()
        let last = converter.withLock { input in
            defer { input = nil }
            return input
        }
        do {
            try last?.drain(consume: enqueue)
            sink.finish()
        } catch {
            sink.finish(throwing: error)
        }
    }

    private func enqueue(_ pcm: UnsafeBufferPointer<Int16>) {
        guard !pcm.isEmpty else { return }
        if case .dropped = sink.yield(Data(buffer: pcm)) {
            stop(throwing: DaemonError.unavailable("Dictation could not keep up. Try again."))
        }
    }

    func makeTap(_ source: AVAudioFormat) throws -> AudioGraph.Tap {
        let input = try VoiceInput(source)
        try converter.withLock {
            guard active else { throw CancellationError() }
            $0 = input
        }
        return { [weak self] buffer, _ in
            guard let self else { return }
            // The non-Sendable tap buffer stays on this callback's thread.
            converter.withLockUnchecked { current in
                guard current === input, active else { return }
                do {
                    try input.samples(buffer, consume: enqueue)
                } catch {
                    stop(throwing: error)
                }
            }
        }
    }
}
