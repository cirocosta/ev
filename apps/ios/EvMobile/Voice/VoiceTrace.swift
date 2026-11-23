import os

/// Signposts for the handoff of sound between listening and speaking, on
/// the phone: taking the microphone, giving it back, the audio session
/// changing hands, the first sound in and the first word out. Instruments
/// shows them as points of interest beside the main thread's time, which
/// is how to tell what of a handoff is slow before any of it is moved.
/// Nothing is measured or kept in the app.
enum VoiceTrace {
    private static let poster = OSSignposter(subsystem: "dev.cirocosta.ev.mobile", category: .pointsOfInterest)

    /// Runs `body` as a named stretch of time.
    static func during<T>(_ name: StaticString, _ body: () throws -> T) rethrows -> T {
        try poster.withIntervalSignpost(name, around: body)
    }

    /// Marks a moment.
    static func mark(_ name: StaticString) {
        poster.emitEvent(name)
    }

    /// Marks a moment the first time it is asked to, and not again: the
    /// first of many buffers, the first of many words. Safe from any
    /// thread.
    final class Once: Sendable {
        private let done = OSAllocatedUnfairLock(initialState: false)
        private let name: StaticString

        init(_ name: StaticString) {
            self.name = name
        }

        func mark() {
            let first = done.withLock { done in
                defer { done = true }
                return !done
            }
            if first {
                VoiceTrace.mark(name)
            }
        }
    }
}
