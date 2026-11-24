@testable import ev
import Foundation
import Testing

/// An audio session that records what was done to it, and fails at the
/// step a test names.
final class FakeRecordingSession: RecordingSession, @unchecked Sendable {
    enum Step: Equatable {
        case category, activate, deactivate, start, stop
    }

    private let lock = NSLock()
    private var log: [Step] = []
    var failsAt: Step?

    var steps: [Step] {
        lock.withLock { log }
    }

    func note(_ step: Step) throws {
        lock.withLock { log.append(step) }
        if step == failsAt {
            throw URLError(.cannotConnectToHost)
        }
    }

    func setRecordCategory() throws {
        try note(.category)
    }

    func activate() throws {
        try note(.activate)
    }

    func deactivate() {
        try? note(.deactivate)
    }
}

/// The audio session is the whole app's: dictation gives back only what
/// it took, once, however its start failed, so it never silences whoever
/// else holds the session (#1295).
struct MicrophoneTests {
    /// Opens a microphone that fails at `step`, then cancels it as
    /// dictation does after a failed start, and once more as a late end.
    private func failedStart(at step: FakeRecordingSession.Step) -> [FakeRecordingSession.Step] {
        let session = FakeRecordingSession()
        session.failsAt = step
        let microphone = Microphone(session: session)
        #expect(throws: (any Error).self) {
            try microphone.open(start: { try session.note(.start) }, stop: { try? session.note(.stop) })
        }
        microphone.close()
        microphone.close()
        return session.steps
    }

    @Test
    func aCategoryRefusedTakesNothingAndGivesNothingBack() {
        #expect(failedStart(at: .category) == [.category])
    }

    @Test
    func anActivationRefusedGivesNothingBack() {
        #expect(failedStart(at: .activate) == [.category, .activate])
    }

    @Test
    func anEngineThatCannotStartGivesBackTheTapAndSessionOnce() {
        #expect(failedStart(at: .start) == [.category, .activate, .start, .stop, .deactivate])
    }

    @Test
    func aCaptureAfterAFailedOneIsBalanced() {
        let session = FakeRecordingSession()
        session.failsAt = .start
        let failed = Microphone(session: session)
        _ = try? failed.open(start: { try session.note(.start) }, stop: { try? session.note(.stop) })
        failed.close()
        session.failsAt = nil
        let next = Microphone(session: session)
        #expect(throws: Never.self) {
            try next.open(start: { try session.note(.start) }, stop: { try? session.note(.stop) })
        }
        // the end of audio stops the engine and keeps the session.
        next.quiet()
        next.close()
        next.close()
        let steps = session.steps
        #expect(steps.count(where: { $0 == .activate }) == 2)
        #expect(steps.count(where: { $0 == .deactivate }) == 2)
        #expect(steps.suffix(4) == [.activate, .start, .stop, .deactivate])
    }
}
