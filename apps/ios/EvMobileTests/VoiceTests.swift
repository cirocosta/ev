@testable import ev
import EvKit
import Foundation
import Testing

/// Lets the tasks under test run until `done` holds.
@MainActor
func until(_ done: () -> Bool) async {
    for _ in 0 ..< 10000 where !done() {
        await Task.yield()
    }
}

/// A capture writes into a field only while the field is as the capture
/// left it: typing between words, or a send that clears the field, takes
/// the field from it for good.
@Test
func aFieldThePersonChangedIsNoLongerTheCaptures() {
    var field = DictatedField(before: "Please")
    #expect(field.write("compare", current: "Please") == "Please compare")
    #expect(field.write("compare the two", current: "Please compare") == "Please compare the two")
    // typed between two words.
    #expect(field.write("compare the two branches", current: "Please compare the two!") == nil)
    // sent: the field was cleared, and a late final does not refill it.
    var sent = DictatedField(before: "")
    #expect(sent.write("run it", current: "") == "run it")
    #expect(sent.write("run it now", current: "") == nil)
}

/// The room's level rises at once, is not cut by a quieter sound right
/// after a loud one, and falls away by itself.
@Test
func aLevelRisesAtOnceAndFallsAway() {
    let loudness = Loudness()
    #expect(loudness.value(at: 10) == 0)
    loudness.feed(0.8, at: 10)
    #expect(loudness.value(at: 10) == 0.8)
    // quieter than what still sounds: ignored.
    loudness.feed(0.2, at: 10.02)
    #expect(loudness.value(at: 10.02) > 0.6)
    // louder: taken.
    loudness.feed(1.4, at: 10.03)
    #expect(loudness.value(at: 10.03) == 1)
    #expect(loudness.value(at: 10.03 + Loudness.fall) < 0.4)
    #expect(loudness.value(at: 12) < 0.001)
    // silence is none, a loud voice is full, and between they are ordered.
    #expect(Loudness.level(rms: 0) == 0)
    #expect(Loudness.level(rms: 0.001) == 0)
    #expect(Loudness.level(rms: 0.5) == 1)
    #expect(Loudness.level(rms: 0.02) < Loudness.level(rms: 0.08))
}
