@testable import ev
import Foundation
import Testing

/// A rounding error is not a new place for the held message (#1839): these
/// two values alternated for minutes. A real move or another message is.
@Test
func aRoundingErrorIsNotANewPlace() {
    let held = (id: "a", y: CGFloat(5203.222222222223))
    #expect(!HeldPlace.remeasured(held, target: "a", y: 5203.222222222221))
    #expect(HeldPlace.remeasured(held, target: "a", y: 5203.75))
    #expect(HeldPlace.remeasured(nil, target: "a", y: 5203.222222222223))
    #expect(HeldPlace.remeasured(held, target: "b", y: 5203.222222222223))
}

/// The deadband is measured from the last place accepted, as `mark` keeps
/// it: small steps leave the floor alone until together they reach half a
/// point, and then the floor follows. A filter against the last sample
/// would swallow a slow, real move.
@Test
func smallStepsAddUpToAMove() {
    var accepted: (id: String, y: CGFloat)? = (id: "a", y: 100)
    var floors: [CGFloat] = []
    for y: CGFloat in [100.2, 100.4, 100.1, 100.55, 100.7, 100.9, 101.1] {
        guard HeldPlace.remeasured(accepted, target: "a", y: y) else { continue }
        accepted = (id: "a", y: y)
        floors.append(HeldPlace.floor(target: "a", measured: accepted, visible: 600, peek: 40))
    }
    #expect(floors.count == 2)
    #expect(zip(floors, [660.55, 661.1]).allSatisfy { abs($0 - $1) < 0.001 })
}
