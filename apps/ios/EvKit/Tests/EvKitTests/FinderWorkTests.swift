@testable import EvKit
import Foundation
import Testing

private typealias Work = FinderWork<String>

/// Waits, for two seconds at most, until `condition` holds.
private func settled(_ condition: () -> Bool) async -> Bool {
    for _ in 0 ..< 2000 where !condition() {
        try? await Task.sleep(for: .milliseconds(1))
    }
    return condition()
}

/// A flag a check sets from its own task.
private final class Flag: @unchecked Sendable {
    private let lock = NSLock()
    private var value = false

    var isSet: Bool {
        lock.withLock { value }
    }

    func set() {
        lock.withLock { value = true }
    }
}

/// A check holds a place while it runs and frees it when it ends: more
/// checks than the page may hold at once, one after another, are all
/// admitted. A check still open when the page closes is canceled.
@Test func aCheckFreesItsPlaceAndThePageCancelsTheOneHeld() async throws {
    let work = Work()
    // as the page holds its listener and its browser.
    work.hold {}
    work.hold {}
    let baseline = work.held
    for n in 0 ..< Work.limit + 6 {
        let ran = Flag()
        try #require(work.check { ran.set() }, "check \(n) was refused")
        try #require(await settled { ran.isSet && work.held == baseline }, "check \(n) kept its place")
    }

    // one that does not end by itself.
    let (began, ended) = (Flag(), Flag())
    let canceled = Flag()
    let admitted = work.check {
        began.set()
        try? await Task.sleep(for: .seconds(60))
        if Task.isCancelled {
            canceled.set()
        }
        ended.set()
    }
    #expect(admitted)
    #expect(await settled { began.isSet })
    #expect(work.held == baseline + 1)

    work.cancel()
    #expect(await settled { ended.isSet })
    #expect(canceled.isSet)
    // and the page that closed takes no more.
    #expect(!work.check {})
    #expect(work.held == 0)
}

/// A service the network lists is asked once; one that found no room is
/// asked again by the next list, though nothing in the list changed.
@Test func aServiceRefusedForWantOfRoomIsAskedAgain() {
    let work = Work()
    let places = (0 ..< Work.limit).compactMap { _ in work.hold {} }
    #expect(work.fresh(["a", "b"]) == ["a", "b"])
    // b was asked earlier; a finds no room.
    #expect(work.hold {} == nil)
    work.forget("a")
    // the same list, still with no room: asked for, and refused, again.
    #expect(work.fresh(["a", "b"]) == ["a"])
    #expect(work.hold {} == nil)
    work.forget("a")

    work.release(places[0])
    #expect(work.fresh(["a", "b"]) == ["a"])
    #expect(work.hold {} != nil)
    // asked now: the same list brings nothing more.
    #expect(work.fresh(["a", "b"]).isEmpty)
}

/// A check refused for want of room is not started at all: nothing runs
/// that the page could not cancel.
@Test func aCheckRefusedForWantOfRoomDoesNotRun() async {
    let work = Work()
    let places = (0 ..< Work.limit).compactMap { _ in work.hold {} }
    #expect(places.count == Work.limit)
    let ran = Flag()
    #expect(!work.check { ran.set() })
    try? await Task.sleep(for: .milliseconds(50))
    #expect(!ran.isSet)

    // room again: the next one is taken.
    work.release(places[0])
    #expect(work.check { ran.set() })
    #expect(await settled { ran.isSet && work.held == Work.limit - 1 })
}
