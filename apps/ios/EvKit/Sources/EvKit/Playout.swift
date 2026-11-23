import Foundation
import os
import Synchronization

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
    /// Counted outside the ring's lock, and without one: the speaker's
    /// thread adds to them, and a miss is by its nature counted without
    /// the lock it missed.
    private let misses = Atomic<Int>(0)
    private let starved = Atomic<Int>(0)

    /// The two ways the speaker was given silence it did not ask for.
    /// They sound alike and are not: a miss is this ring's own doing, and
    /// hunger is sound that did not arrive in time.
    public struct Shortfall: Equatable, Sendable {
        /// Buffers that found the lock taken by a packet being written:
        /// silence, though sound may have waited.
        public var misses = 0
        /// Samples asked for when nothing waited. Before the room's first
        /// sound and after a cut-in this is expected.
        public var starved = 0
    }

    public var shortfall: Shortfall {
        Shortfall(misses: misses.load(ordering: .relaxed), starved: starved.load(ordering: .relaxed))
    }

    public init() {}

    /// Runs `body` as a packet being written would: with the ring's lock.
    func holding(_ body: () -> Void) {
        state.withLockUnchecked { _ in body() }
    }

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
    /// what it gave is, as a root-mean-square amplitude. Never waits,
    /// allocates or logs: it is called by the speaker, and a buffer that
    /// finds the lock taken is silence, counted as a miss.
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
            if given < count {
                starved.wrappingAdd(count - given, ordering: .relaxed)
            }
            return given > 0 ? (sum / Double(given)).squareRoot() : 0
        }
        if level == nil {
            misses.wrappingAdd(1, ordering: .relaxed)
            for i in 0 ..< count {
                out[i] = 0
            }
        }
        return level ?? 0
    }
}
