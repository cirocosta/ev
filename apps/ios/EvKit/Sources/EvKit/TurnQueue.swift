import Foundation

/// One turn at a time, for work of which only one piece may run: the
/// newest waiter goes first, as it is the one still on screen. A waiter
/// whose task is cancelled leaves at once, without waiting for the turn
/// to come round: it would hold what it captured for as long as the work
/// in flight takes, and the newer waiters ahead of it.
@MainActor
public final class TurnQueue {
    private var busy = false
    private var waiting: [(id: UInt64, continuation: CheckedContinuation<Bool, Never>)] = []
    private var last: UInt64 = 0

    public init() {}

    /// The waiters parked for the turn.
    public var pending: Int {
        waiting.count
    }

    /// Waits for the turn. True when it is the caller's, who then calls
    /// `pass` when done; false when the caller's task was cancelled
    /// before the turn came, in which case there is nothing to pass.
    public func turn() async -> Bool {
        guard !Task.isCancelled else { return false }
        if !busy {
            busy = true
            return true
        }
        last += 1
        let id = last
        let mine = await withTaskCancellationHandler {
            await withCheckedContinuation { continuation in
                waiting.append((id, continuation))
            }
        } onCancel: {
            // off the main actor, at any moment: the waiter is taken out
            // there, where the queue is. it is resumed once, by this or
            // by a handoff, whichever finds it still parked.
            Task { @MainActor in self.leave(id) }
        }
        // handed the turn in the moment it was cancelled: it goes on to
        // the next waiter, and this one does not run.
        if mine, Task.isCancelled {
            pass()
            return false
        }
        return mine
    }

    /// Gives the turn to the newest waiter, or frees it.
    public func pass() {
        if let next = waiting.popLast() {
            next.continuation.resume(returning: true)
        } else {
            busy = false
        }
    }

    private func leave(_ id: UInt64) {
        if let i = waiting.firstIndex(where: { $0.id == id }) {
            waiting.remove(at: i).continuation.resume(returning: false)
        }
    }
}
