@testable import EvKit
import Foundation
import Testing

/// Waits in `queue` as a row's task does, and notes in `ran` when its
/// turn came.
@MainActor
private func waiter(_ name: String, in queue: TurnQueue, ran: Ran) -> Task<Bool, Never> {
    Task { @MainActor in
        guard await queue.turn() else { return false }
        defer { queue.pass() }
        ran.names.append(name)
        return true
    }
}

@MainActor
private final class Ran {
    var names: [String] = []
}

@MainActor
private func until(_ queue: TurnQueue, pending: Int) async {
    while queue.pending != pending {
        await Task.yield()
    }
}

/// While one request holds the turn, waiters that are cancelled leave at
/// once: their tasks end, and nothing of theirs is held, before the
/// request in flight is done (#1420).
@Test @MainActor
func cancelledWaitersLeaveWhileTheTurnIsHeld() async {
    let queue = TurnQueue()
    let ran = Ran()
    #expect(await queue.turn())
    let waiters = ["a", "b", "c"].map { waiter($0, in: queue, ran: ran) }
    await until(queue, pending: 3)
    for task in waiters {
        task.cancel()
    }
    // they end with the turn still held: nothing was passed.
    for task in waiters {
        #expect(await task.value == false)
    }
    #expect(queue.pending == 0 && ran.names.isEmpty)
    // the turn is still one: the next asker waits for it, and gets it.
    let next = waiter("d", in: queue, ran: ran)
    await until(queue, pending: 1)
    #expect(ran.names.isEmpty)
    queue.pass()
    #expect(await next.value)
    #expect(ran.names == ["d"])
    // and it was given back: the queue is free again.
    #expect(await queue.turn())
    queue.pass()
}

/// The newest waiter goes first: it is the row on screen. One cancelled
/// among them is passed over, and each of the rest runs once.
@Test @MainActor
func theNewestWaiterGoesFirst() async {
    let queue = TurnQueue()
    let ran = Ran()
    #expect(await queue.turn())
    var waiters: [Task<Bool, Never>] = []
    for (i, name) in ["a", "b", "c"].enumerated() {
        waiters.append(waiter(name, in: queue, ran: ran))
        await until(queue, pending: i + 1)
    }
    waiters[1].cancel()
    #expect(await waiters[1].value == false)
    queue.pass()
    #expect(await waiters[2].value)
    #expect(await waiters[0].value)
    #expect(ran.names == ["c", "a"])
}

/// A waiter cancelled in the same moment the turn is handed to it does
/// not run, and does not keep the turn: the next waiter runs, once.
@Test @MainActor
func aHandoffToACancelledWaiterGoesOn() async {
    let queue = TurnQueue()
    let ran = Ran()
    #expect(await queue.turn())
    let old = waiter("old", in: queue, ran: ran)
    await until(queue, pending: 1)
    let newest = waiter("newest", in: queue, ran: ran)
    await until(queue, pending: 2)
    // cancelled and handed the turn before either can act on it.
    newest.cancel()
    queue.pass()
    #expect(await newest.value == false)
    #expect(await old.value)
    #expect(ran.names == ["old"])
    #expect(queue.pending == 0)
    #expect(await queue.turn())
}
