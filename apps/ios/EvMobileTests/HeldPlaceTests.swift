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
