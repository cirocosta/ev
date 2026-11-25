@testable import ev
import Foundation
import Testing

/// The audio session as the system holds it, with a pause that can be
/// held at the moment a room deactivates it.
private final class HeldSession: @unchecked Sendable {
    private let lock = NSLock()
    private var on = false
    private var holding = true
    let deactivating = DispatchSemaphore(value: 0)
    let proceed = DispatchSemaphore(value: 0)

    var holdsDeactivation: Bool {
        get { lock.withLock { holding } }
        set { lock.withLock { holding = newValue } }
    }

    var active: Bool {
        lock.withLock { on }
    }

    func set(_ active: Bool) {
        if !active, holdsDeactivation {
            deactivating.signal()
            proceed.wait()
        }
        lock.withLock { on = active }
    }
}

/// Room A ends while room B starts, each on its own queue: A is held just
/// as it deactivates the session, B asks for it, then A goes on. B ends
/// up with the session active, not deactivated by A's late step (#1563).
@Test func anOldRoomsTeardownLeavesTheReplacementItsSession() throws {
    let fake = HeldSession()
    let holds = AudioHolds { fake.set($0) }
    fake.holdsDeactivation = false
    try holds.acquire() // room A
    fake.holdsDeactivation = true

    let roomA = DispatchQueue(label: "room.a")
    let roomB = DispatchQueue(label: "room.b")
    roomA.async { holds.release() }
    #expect(fake.deactivating.wait(timeout: .now() + 5) == .success, "A reached deactivation")

    let acquired = DispatchSemaphore(value: 0)
    roomB.async {
        try? holds.acquire()
        acquired.signal()
    }
    // B waits for A's teardown to finish rather than slip in before it.
    #expect(acquired.wait(timeout: .now() + 0.2) == .timedOut, "B did not take the session mid-teardown")
    fake.proceed.signal()
    #expect(acquired.wait(timeout: .now() + 5) == .success)
    roomA.sync {}
    #expect(fake.active, "the replacement's session stays active")

    // and B's own end gives it back.
    fake.holdsDeactivation = false
    roomB.sync { holds.release() }
    #expect(!fake.active)
}
