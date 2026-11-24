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
    ///
    /// The lock is held for two copies at most, into the ring's own
    /// storage, however long the packet: the speaker asks for it without
    /// waiting, and every moment it is held is one in which a buffer may
    /// be silence. The bytes go in as they came: the wire is little-endian
    /// and so is every machine this runs on.
    public func write(_ audio: Data) {
        audio.withUnsafeBytes { raw in
            // whole samples, and no more than the ring holds: of a longer
            // stretch only the end would be left anyway.
            let whole = raw.count / 2
            let n = min(whole, Self.most)
            guard n > 0, let start = raw.baseAddress else { return }
            nonisolated(unsafe) let from = start + (whole - n) * 2
            state.withLock { ring in
                // the oldest gives way to what does not fit.
                let over = max(0, ring.count + n - Self.most)
                ring.head = (ring.head + over) % Self.most
                ring.count -= over
                let at = (ring.head + ring.count) % Self.most
                // up to the ring's end, then the rest from its start.
                let first = min(n, Self.most - at)
                ring.samples.withUnsafeMutableBytes { into in
                    guard let to = into.baseAddress else { return }
                    (to + at * 2).copyMemory(from: from, byteCount: first * 2)
                    to.copyMemory(from: from + first * 2, byteCount: (n - first) * 2)
                }
                ring.count += n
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
