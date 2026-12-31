import Foundation
import os

/// What one presentation of the finder has running, so that closing the
/// page stops all of it. Touched from the main actor and from the
/// network's queue, hence the lock. `Endpoint` names a service the
/// network lists.
public final class FinderWork<Endpoint: Hashable & Sendable>: Sendable {
    /// The most held at once: a stranger knocking over and over does not
    /// grow the work without bound.
    public static var limit: Int {
        64
    }

    private struct State: Sendable {
        var cancels: [UUID: @Sendable () -> Void] = [:]
        var seen = Seen<Endpoint>()
        var done = false
    }

    private let state = OSAllocatedUnfairLock(initialState: State())

    public init() {}

    /// How much is held now.
    var held: Int {
        state.withLock { $0.cancels.count }
    }

    /// Keeps a way to stop something; nil, with nothing kept, when the
    /// page has closed or too much is held.
    @discardableResult
    public func hold(_ cancel: @escaping @Sendable () -> Void) -> UUID? {
        state.withLock { state in
            guard !state.done, state.cancels.count < Self.limit else { return nil }
            let id = UUID()
            state.cancels[id] = cancel
            return id
        }
    }

    /// Lets go of what finished by itself; false when the page closed
    /// first, and its result is no longer wanted.
    @discardableResult
    public func release(_ id: UUID) -> Bool {
        state.withLock { $0.cancels.removeValue(forKey: id) != nil && !$0.done }
    }

    /// Asks an address what it is, as the page's work. A place is taken
    /// before the check starts and given back when it ends, and closing
    /// the page cancels it. False, with nothing started, when the page
    /// has closed or too much is held: a check that could not be
    /// canceled is not run.
    public func check(_ operation: @escaping @Sendable () async -> Void) -> Bool {
        state.withLock { state in
            guard !state.done, state.cancels.count < Self.limit else { return false }
            let id = UUID()
            // made under the lock, so its place is kept before it can
            // end: it gives back this place and no other.
            let check = Task {
                await operation()
                self.release(id)
            }
            state.cancels[id] = { check.cancel() }
            return true
        }
    }

    /// The services of `endpoints` to ask now: those the list before did
    /// not have, and those it had that were let go of unasked.
    public func fresh(_ endpoints: Set<Endpoint>) -> Set<Endpoint> {
        state.withLock { $0.seen.fresh(endpoints) }
    }

    /// A service found had no room to be asked: it is asked again when
    /// the network next lists it, changed or not.
    public func forget(_ endpoint: Endpoint) {
        state.withLock { $0.seen.forget(endpoint) }
    }

    public func cancel() {
        let all = state.withLock { state in
            state.done = true
            defer { state.cancels.removeAll() }
            return Array(state.cancels.values)
        }
        all.forEach { $0() }
    }
}
