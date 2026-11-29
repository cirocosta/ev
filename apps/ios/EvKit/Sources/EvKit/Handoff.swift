import Foundation
import os

/// Bounds what a follower has read and its reader has not taken yet, in
/// records and in encoded bytes, so a reader that is busy (a main actor
/// folding a long replay) holds the network and disk reads back rather
/// than let them run ahead into memory (#1903).
///
/// Lossless: nothing is dropped, the follower waits. An element always
/// fits a handoff holding nothing, so one record larger than the byte
/// budget still goes, alone. Byte counts are of the server's lines, a
/// cheap signal of size, not a measure of heap use.
final class Handoff: Sendable {
    struct Limits: Sendable {
        var records: Int
        var bytes: Int

        static let standard = Limits(records: 256, bytes: 256 << 10)
    }

    /// What the reader has not taken, and the most it ever held, for
    /// tests.
    struct Held: Sendable, Equatable {
        var records = 0
        var bytes = 0
        var peakRecords = 0
        var peakBytes = 0
    }

    private struct State {
        var held = Held()
        var closed = false
        /// The follower, waiting for room.
        var waiting: Waiting?
    }

    private struct Waiting {
        var continuation: CheckedContinuation<Void, Never>
        var records: Int
        var bytes: Int
    }

    let limits: Limits
    private let state = OSAllocatedUnfairLock(initialState: State())

    init(limits: Limits = .standard) {
        self.limits = limits
    }

    var held: Held {
        state.withLock(\.held)
    }

    /// Waits until `records` and `bytes` fit, then counts them as held.
    /// Returns at once when the handoff was closed, as when the reader
    /// went away, or when the waiting task is cancelled.
    func reserve(records: Int, bytes: Int) async {
        await withTaskCancellationHandler {
            await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
                let admitted = state.withLock { state in
                    if state.closed || Self.fits(state.held, records, bytes, limits) {
                        Self.add(&state.held, records, bytes)
                        return true
                    }
                    state.waiting = Waiting(continuation: continuation, records: records, bytes: bytes)
                    return false
                }
                if admitted {
                    continuation.resume()
                }
            }
        } onCancel: {
            close()
        }
    }

    /// The reader took an element of `records` and `bytes`: room for the
    /// follower, if it waits for it.
    func release(records: Int, bytes: Int) {
        let resumed = state.withLock { state -> CheckedContinuation<Void, Never>? in
            state.held.records -= records
            state.held.bytes -= bytes
            guard let waiting = state.waiting, Self.fits(state.held, waiting.records, waiting.bytes, limits)
            else { return nil }
            state.waiting = nil
            Self.add(&state.held, waiting.records, waiting.bytes)
            return waiting.continuation
        }
        resumed?.resume()
    }

    /// Lets a waiting follower go, and any later reserve return at once:
    /// the reader is gone, or the follower is ending.
    func close() {
        let resumed = state.withLock { state -> CheckedContinuation<Void, Never>? in
            state.closed = true
            defer { state.waiting = nil }
            return state.waiting?.continuation
        }
        resumed?.resume()
    }

    private static func fits(_ held: Held, _ records: Int, _ bytes: Int, _ limits: Limits) -> Bool {
        held.records == 0 || (held.records + records <= limits.records && held.bytes + bytes <= limits.bytes)
    }

    private static func add(_ held: inout Held, _ records: Int, _ bytes: Int) {
        held.records += records
        held.bytes += bytes
        held.peakRecords = max(held.peakRecords, held.records)
        held.peakBytes = max(held.peakBytes, held.bytes)
    }
}

public extension EvClient {
    /// A session's stream as `follow` gives it: each element counted
    /// against a bounded handoff until the reader takes it.
    struct FollowStream: AsyncSequence, Sendable {
        public typealias Element = StreamElement

        /// An element and what it counts for in the handoff.
        struct Charged: Sendable {
            var element: StreamElement
            var records: Int
            var bytes: Int
        }

        let base: AsyncStream<Charged>
        let handoff: Handoff

        public func makeAsyncIterator() -> AsyncIterator {
            AsyncIterator(base: base.makeAsyncIterator(), handoff: handoff)
        }

        public struct AsyncIterator: AsyncIteratorProtocol {
            var base: AsyncStream<Charged>.Iterator
            let handoff: Handoff

            public mutating func next() async -> StreamElement? {
                await take(base.next())
            }

            public mutating func next(isolation actor: isolated (any Actor)?) async -> StreamElement? {
                await take(base.next(isolation: actor))
            }

            private func take(_ charged: Charged?) -> StreamElement? {
                guard let charged else { return nil }
                handoff.release(records: charged.records, bytes: charged.bytes)
                return charged.element
            }
        }
    }
}
