import AVFoundation
import os

/// How loud the room is right now, from 0 to 1: the microphone's level
/// while the person speaks, and a beat for each word the session says.
/// Written from the audio thread and the synthesizer's, read by the view
/// once a frame, so it is a lock around two numbers and nothing observed:
/// a level that changes fifty times a second must not redraw anything but
/// the ring that shows it. It falls away by itself when nothing feeds it.
final class Loudness: Sendable {
    static let shared = Loudness()

    private struct State {
        var level = 0.0
        var at = 0.0
    }

    private let state = OSAllocatedUnfairLock(initialState: State())
    /// The time a level takes to fall to about a third.
    static let fall = 0.16

    /// The level at `time`, fallen from when it was last fed.
    func value(at time: Double = CACurrentMediaTime()) -> Double {
        state.withLock { $0.level * exp(-max(0, time - $0.at) / Self.fall) }
    }

    /// Feeds a level; a quieter one than what is still falling is ignored,
    /// so a loud word is not cut off by the silence right after it.
    func feed(_ level: Double, at time: Double = CACurrentMediaTime()) {
        state.withLock { state in
            let now = state.level * exp(-max(0, time - state.at) / Self.fall)
            if level >= now {
                state = State(level: min(1, level), at: time)
            }
        }
    }

    /// The level of a buffer of microphone audio.
    func hear(_ buffer: AVAudioPCMBuffer) {
        guard let samples = buffer.floatChannelData?[0], buffer.frameLength > 0 else { return }
        var sum: Float = 0
        for i in 0 ..< Int(buffer.frameLength) {
            sum += samples[i] * samples[i]
        }
        feed(Self.level(rms: Double((sum / Float(buffer.frameLength)).squareRoot())))
    }

    /// A root-mean-square amplitude as a level: silence at -50 dB and
    /// below, full at -12 dB, even steps of loudness between.
    static func level(rms: Double) -> Double {
        guard rms > 0 else { return 0 }
        let decibels = 20 * log10(rms)
        return min(1, max(0, (decibels + 50) / 38))
    }
}
