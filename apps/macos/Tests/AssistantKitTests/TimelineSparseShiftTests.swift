@testable import EvAssistant
import Testing

@MainActor struct TimelineSparseShiftTests {
    @Test func sparseShiftMatchesDirectionalDenseMoves() {
        // A small exhaustive range oracle, covering a gap, replacement,
        // insertion at the start/end, deletion and overlapping shifts.
        let count = 7
        for first in 0 ... count {
            for end in first ... count {
                for added in 0 ... 8 {
                    let shift = added - (end - first)
                    guard shift != 0 else { continue }
                    for mask in 0 ..< (1 << count) {
                        var before: [Int: Int] = [:]
                        for row in 0 ..< count where mask & (1 << row) != 0 && !(first ..< end).contains(row) {
                            before[row] = row + 1
                        }
                        var dense = before
                        var sparse = before
                        for offset in 0 ..< (count - end) {
                            let row = shift > 0 ? count - offset - 1 : end + offset
                            dense[row + shift] = dense.removeValue(forKey: row)
                        }
                        MessageScroll.shiftCachedRows(&sparse, from: end, by: shift)
                        #expect(sparse == dense, "first=\(first) end=\(end) added=\(added) mask=\(mask)")
                    }
                }
            }
        }
    }

    @Test func sparseGuardPreservesDenseSemanticsWithStaleKeys() {
        let tail = 4 ..< 100
        for shift in [-3, 2] {
            for stale in 0 ... 2 {
                var sparseHeights = [0: 11, 4: 40, 7: 70, 99: 990]
                var sparsePrepared = [0: "prefix", 5: "middle", 99: "last"]
                if stale == 1 {
                    sparseHeights[100] = 1000
                    sparseHeights[102] = 1020
                } else if stale == 2 {
                    sparsePrepared[100] = "stale"
                    sparsePrepared[102] = "later stale"
                }
                var denseHeights = sparseHeights
                var densePrepared = sparsePrepared
                for row in shift > 0 ? Array(tail.reversed()) : Array(tail) {
                    denseHeights[row + shift] = denseHeights.removeValue(forKey: row)
                    densePrepared[row + shift] = densePrepared.removeValue(forKey: row)
                }
                MessageScroll.shiftCaches(&sparseHeights, &sparsePrepared, tail: tail, by: shift)
                #expect(sparseHeights == denseHeights)
                #expect(sparsePrepared == densePrepared)
            }
        }
    }
}
