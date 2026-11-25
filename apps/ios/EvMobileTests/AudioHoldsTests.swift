@testable import ev
import Foundation
import Testing

/// Pause after physical activation or just before physical deactivation.
private final class HeldSession: @unchecked Sendable {
    private let lock = NSLock()
    private var on = false
    private var holding: Bool?
    let entered = DispatchSemaphore(value: 0)
    let proceed = DispatchSemaphore(value: 0)

    var pauseOn: Bool? {
        get { lock.withLock { holding } }
        set { lock.withLock { holding = newValue } }
    }

    var active: Bool {
        lock.withLock { on }
    }

    func set(_ active: Bool) {
        if active {
            lock.withLock { on = true }
        }
        if pauseOn == active {
            entered.signal()
            proceed.wait()
        }
        if !active {
            lock.withLock { on = false }
        }
    }
}

/// Hold either room inside its OS call while the other tries to change ownership.
@Test(arguments: [true, false])
func anOldRoomsTeardownLeavesTheReplacementItsSession(startingFirst: Bool) throws {
    let fake = HeldSession()
    let holds = AudioHolds { fake.set($0) }
    try holds.acquire() // room A
    fake.pauseOn = startingFirst

    let roomA = DispatchQueue(label: "room.a")
    let roomB = DispatchQueue(label: "room.b")
    let end = DispatchWorkItem { holds.release() }
    let start = DispatchWorkItem { try? holds.acquire() }
    let (first, second) = startingFirst ? (start, end) : (end, start)
    let (firstQueue, secondQueue) = startingFirst ? (roomB, roomA) : (roomA, roomB)
    firstQueue.async(execute: first)
    #expect(fake.entered.wait(timeout: .now() + 5) == .success)
    secondQueue.async(execute: second)
    #expect(second.wait(timeout: .now() + 0.2) == .timedOut)
    fake.proceed.signal()
    #expect(first.wait(timeout: .now() + 5) == .success)
    #expect(second.wait(timeout: .now() + 5) == .success)
    #expect(fake.active, "the replacement's session stays active")

    // and B's own end gives it back.
    fake.pauseOn = nil
    roomB.sync { holds.release() }
    #expect(!fake.active)
}

@Test func aFailedAudioActivationLeavesNoOwner() throws {
    enum Unavailable: Error { case interrupted }
    var failActivation = true
    var active = false
    let holds = AudioHolds { on in
        if on, failActivation {
            throw Unavailable.interrupted
        }
        active = on
    }
    #expect(throws: Unavailable.self) { try holds.acquire() }
    failActivation = false
    try holds.acquire()
    holds.release()
    #expect(!active)
}
