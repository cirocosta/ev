@testable import EvKit
import Foundation
import Testing

/// Samples as the room's wire carries them.
private func sound(_ values: [Int16]) -> Data {
    values.withUnsafeBufferPointer { Data(buffer: $0) }
}

private func played(_ playout: Playout, _ count: Int) -> [Int16] {
    var out = [Float](repeating: -1, count: count)
    _ = out.withUnsafeMutableBufferPointer { playout.read(into: $0.baseAddress!, count: count) }
    return out.map { Int16(($0 * 32768).rounded()) }
}

@Test func whatArrivesIsPlayedInOrderThenSilence() {
    let playout = Playout()
    playout.write(sound([100, 200, 300]))
    playout.write(sound([400]))
    #expect(played(playout, 2) == [100, 200])
    #expect(played(playout, 4) == [300, 400, 0, 0])
    #expect(playout.waiting == 0)
}

@Test func soundThatWaitedTooLongIsSkippedNotPlayedLate() {
    let playout = Playout()
    // more than the room holds: the oldest goes.
    playout.write(sound([Int16](repeating: 1, count: Playout.most)))
    playout.write(sound([2, 2, 2]))
    #expect(playout.waiting == Playout.most)
    let all = played(playout, Playout.most)
    #expect(all.first == 1 && all.suffix(3) == [2, 2, 2])
}

@Test func aCutInDropsWhatWaits() {
    let playout = Playout()
    playout.write(sound([5, 6, 7]))
    playout.flush()
    #expect(played(playout, 2) == [0, 0])
}

@Test func aBufferThatFoundTheLockTakenIsNotAnEmptyRing() {
    let playout = Playout()
    playout.write(sound([1, 2, 3]))
    // a packet is being written as the speaker asks: it gets silence,
    // though sound waits, and what waits is still there for the next.
    playout.holding { #expect(played(playout, 2) == [0, 0]) }
    #expect(playout.shortfall == Playout.Shortfall(misses: 1, starved: 0))
    // the ring runs out part way through a buffer: only that is hunger.
    #expect(played(playout, 5) == [1, 2, 3, 0, 0])
    #expect(playout.shortfall == Playout.Shortfall(misses: 1, starved: 2))
    #expect(played(playout, 4) == [0, 0, 0, 0])
    #expect(playout.shortfall == Playout.Shortfall(misses: 1, starved: 6))
}
