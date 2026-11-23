import Foundation
import os

/// What a live room has still to play: sound that arrived and was not yet
/// heard. Written as packets arrive, read by the speaker once for every
/// buffer it renders, so it is a lock around a ring and nothing more.
///
/// It holds little on purpose. Sound that waited is late: when more than
/// `most` is queued the oldest goes, so a stall is heard as a skip and
/// never as the room falling seconds behind.
public final class Playout: Sendable {
    /// The most that waits: 600 ms.
    public static let most = 14400

    private struct Ring {
        var samples = [Int16](repeating: 0, count: Playout.most)
        var head = 0
        var count = 0
    }

    private let state = OSAllocatedUnfairLock(initialState: Ring())

    public init() {}

    public var waiting: Int {
        state.withLock { $0.count }
    }

    /// Queues signed 16-bit little-endian samples.
    public func write(_ audio: Data) {
        let samples = audio.withUnsafeBytes { Array($0.bindMemory(to: Int16.self)) }
        state.withLock { ring in
            for sample in samples {
                if ring.count == Self.most {
                    ring.head = (ring.head + 1) % Self.most
                    ring.count -= 1
                }
                ring.samples[(ring.head + ring.count) % Self.most] = Int16(littleEndian: sample)
                ring.count += 1
            }
        }
    }

    /// Drops what waits: the person cut in, or the room is over.
    public func flush() {
        state.withLock { $0.count = 0 }
    }

    /// Fills `out` with what waits and silence after it; returns how loud
    /// what it gave is, as a root-mean-square amplitude. Never waits: it
    /// is called by the speaker, and a buffer that finds the lock taken is
    /// silence.
    public func read(into out: UnsafeMutablePointer<Float>, count: Int) -> Double {
        // a pointer into the speaker's own buffer, used only inside this call.
        nonisolated(unsafe) let out = out
        let level = state.withLockIfAvailable { ring -> Double in
            let given = min(count, ring.count)
            var sum = 0.0
            for i in 0 ..< given {
                let value = Float(ring.samples[(ring.head + i) % Self.most]) / 32768
                out[i] = value
                sum += Double(value * value)
            }
            for i in given ..< count {
                out[i] = 0
            }
            ring.head = (ring.head + given) % Self.most
            ring.count -= given
            return given > 0 ? (sum / Double(given)).squareRoot() : 0
        }
        if level == nil {
            for i in 0 ..< count {
                out[i] = 0
            }
        }
        return level ?? 0
    }
}
