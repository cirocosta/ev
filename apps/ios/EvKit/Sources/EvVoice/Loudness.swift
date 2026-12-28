import AVFoundation
import os

/// How loud the room is right now, from 0 to 1: the microphone's level
/// while the person speaks, and a beat for each word the session says.
/// Written from the audio thread and the synthesizer's, read by the view
/// once a frame, so it is a lock around two numbers and nothing observed:
/// a level that changes fifty times a second must not redraw anything but
/// the ring that shows it. It falls away by itself when nothing feeds it.
public final class Loudness: Sendable {
    public init() {}

    public static let shared = Loudness()

    private struct State {
        var level = 0.0
        var at = 0.0
    }

    private let state = OSAllocatedUnfairLock(initialState: State())
    /// The time a level takes to fall to about a third.
    public static let fall = 0.16

    /// The level at `time`, fallen from when it was last fed.
    public func value(at time: Double = CACurrentMediaTime()) -> Double {
        // the lock is held for a copy of two numbers, no more.
        let now = state.withLock { $0 }
        return now.level * exp(-max(0, time - now.at) / Self.fall)
    }

    /// Feeds a level; a quieter one than what is still falling is ignored,
    /// so a loud word is not cut off by the silence right after it.
    ///
    /// Never waits: it is called from the audio tap, which must not stand
    /// behind a frame being drawn. A level that finds the lock taken is
    /// dropped, and says so; the next one is a few milliseconds away.
    @discardableResult
    public func feed(_ level: Double, at time: Double = CACurrentMediaTime()) -> Bool {
        state.withLockIfAvailable { state -> Bool in
            let now = state.level * exp(-max(0, time - state.at) / Self.fall)
            if level >= now {
                state = State(level: min(1, level), at: time)
            }
            return true
        } ?? false
    }

    /// Holds the lock while `body` runs: for a test to stand in for a
    /// reader that was descheduled with it.
    public func held<T: Sendable>(_ body: @Sendable () -> T) -> T {
        state.withLock { _ in body() }
    }

    /// The level of a buffer of microphone audio.
    public func hear(_ buffer: AVAudioPCMBuffer) {
        if let level = Self.level(of: buffer) {
            feed(level)
        }
    }

    /// Read channel zero once, even when the device exposes auxiliary channels.
    public static func level(of buffer: AVAudioPCMBuffer) -> Double? {
        guard let samples = buffer.floatChannelData?[0], buffer.frameLength > 0 else { return nil }
        var sum: Float = 0
        for i in 0 ..< Int(buffer.frameLength) {
            sum += samples[i] * samples[i]
        }
        return level(rms: Double((sum / Float(buffer.frameLength)).squareRoot()))
    }

    /// A root-mean-square amplitude as a level: silence at -50 dB and
    /// below, full at -12 dB, even steps of loudness between.
    public static func level(rms: Double) -> Double {
        guard rms > 0 else { return 0 }
        let decibels = 20 * log10(rms)
        return min(1, max(0, (decibels + 50) / 38))
    }
}
