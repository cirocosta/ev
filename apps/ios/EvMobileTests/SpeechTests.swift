@testable import ev
import Foundation
import Testing

/// A level from the microphone never waits for a reader: with the lock
/// taken it is dropped, and the next one lands (#1284).
@Test
func aLevelIsDroppedRatherThanWaitedFor() {
    let loudness = Loudness()
    let dropped = loudness.held { !loudness.feed(0.9, at: 1) }
    #expect(dropped)
    #expect(loudness.value(at: 1) == 0)
    #expect(loudness.feed(0.9, at: 1))
    #expect(loudness.value(at: 1) == 0.9)
}

/// A capture lost to a recognizer that could not start sends nothing: the
/// room asks for it again, and the whole of it, said again, is sent once.
@MainActor
@Test
func aLostCaptureIsAskedForAgainAndSentOnce() {
    let listener = FakeListener()
    let session = FakeSession()
    let live = LiveVoice(listener: listener, speaker: FakeSpeaker())
    live.start(with: session.voice)
    #expect(listener.captures == 1)
    listener.end(.again)
    #expect(session.sent.isEmpty)
    #expect(session.kept.isEmpty)
    #expect(listener.captures == 2)
    #expect(live.repeats)
    #expect(live.phase == .listening)
    listener.end(.final("Compare the two branches"))
    #expect(session.sent == ["Compare the two branches"])
    #expect(!live.repeats)
}

/// However text arrives, in one burst or as a steady stream of small
/// chunks that outruns the fades, no more than a bounded number of glyphs
/// fade at once; the ones over the bound, the oldest, show whole, and the
/// newest still fade (#1301).
@Test
func theRevealIsBoundedHoweverTextArrives() {
    let burst = Arrivals()
    let all = burst.snapshot(total: 5000, at: 0, arrived: 0)
    #expect(burst.fading == Arrivals.budget)
    #expect(all.progress(of: 0, at: 0) == 1)
    #expect(all.progress(of: 5000 - Arrivals.budget - 1, at: 0) == 1)
    #expect(all.progress(of: 4999, at: 0) < 1)

    // ten glyphs every five milliseconds: each chunk alone is small.
    let stream = Arrivals()
    var most = 0
    for n in 1 ... 200 {
        let time = Double(n) * 0.005
        let now = stream.snapshot(total: n * 10, at: time, arrived: time)
        most = max(most, stream.fading)
        // the chunk that just arrived is not yet whole.
        #expect(now.progress(of: n * 10 - 1, at: time) < 1)
    }
    #expect(most <= Arrivals.budget)
    // and a small burst is left as it was: all of it fades.
    let small = Arrivals()
    _ = small.snapshot(total: 40, at: 0, arrived: 0)
    #expect(small.fading == 40)
}

/// Each callback is judged by the deadline the one before it was given,
/// in both directions of a change of rate: on that deadline it is on time,
/// past it by a slot it missed a refresh. The first callback, and the
/// first after the app was inactive, are not judged (#1296).
@Test
func aFrameIsJudgedByTheDeadlineItWasGiven() throws {
    let slow = 1.0 / 60, fast = 1.0 / 120
    func late(_ samples: [(Double, Double)]) -> [Double?] {
        var cadence = Cadence()
        return samples.map { cadence.lateness(at: $0.0, due: $0.1) }
    }
    // steady at either rate: on time.
    #expect(late([(0, slow), (slow, 2 * slow), (2 * slow, 3 * slow)]).allSatisfy { $0 == nil })
    #expect(late([(0, fast), (fast, 2 * fast), (2 * fast, 3 * fast)]).allSatisfy { $0 == nil })
    // 60 -> 120 on schedule: the frame after the change came on its deadline.
    #expect(late([(0, slow), (slow, slow + fast), (slow + fast, slow + 2 * fast)]).allSatisfy { $0 == nil })
    // 120 -> 60 on schedule.
    #expect(late([(0, fast), (fast, fast + slow), (fast + slow, fast + 2 * slow)]).allSatisfy { $0 == nil })
    // 120 -> 60 with a 120 Hz slot missed: 16.7 ms after an 8.3 ms deadline.
    let missedSlowing = try #require(late([(0, fast), (slow, 2 * slow)])[1])
    #expect(abs(missedSlowing - fast) < 1e-9)
    // 60 -> 120 with a 60 Hz slot missed, and a miss at a steady rate.
    #expect(late([(0, slow), (2 * slow, 2 * slow + fast)])[1] != nil)
    let missedSteady = try #require(late([(0, fast), (2 * fast, 3 * fast)])[1])
    #expect(abs(missedSteady - fast) < 1e-9)
    // the first callback after inactivity seeds the deadline, unjudged.
    var cadence = Cadence()
    _ = cadence.lateness(at: 0, due: fast)
    cadence.reset()
    #expect(cadence.lateness(at: 5, due: 5 + fast) == nil)
    #expect(cadence.lateness(at: 5 + fast, due: 5 + 2 * fast) == nil)
}

/// Through the meter itself: the first callback after launch, and after
/// the app was inactive, seeds the deadline, and the second is judged by
/// it, so a slot missed right away counts (#1296).
@MainActor @Test
func theSecondCallbackIsJudged() {
    let fast = 1.0 / 120
    let meter = FrameMeter()
    meter.sample(at: 1, due: 1 + fast, entered: 1)
    meter.sample(at: 1 + 2 * fast, due: 1 + 3 * fast, entered: 1 + 2 * fast)
    #expect(meter.late == 1, "a slot missed on the second callback")
    meter.resign()
    meter.sample(at: 5, due: 5 + fast, entered: 5)
    #expect(meter.late == 1, "the first after resuming is not judged")
    meter.sample(at: 5 + 2 * fast, due: 5 + 3 * fast, entered: 5 + 2 * fast)
    #expect(meter.late == 2, "the second after resuming is")
    meter.sample(at: 5 + 3 * fast, due: 5 + 4 * fast, entered: 5 + 3 * fast)
    #expect(meter.late == 2, "on time")
}

/// A row's place is taken only when it can be one: inside its stack. The
/// places measured on a phone during the freeze were thousands of points
/// down a stack a few lines tall.
@Test
func aPlaceOutsideTheStackIsNotTaken() {
    #expect(AnchorMark.place(0, inStackOf: 79) == 0)
    #expect(AnchorMark.place(64, inStackOf: 79) == 64)
    #expect(AnchorMark.place(1973.8, inStackOf: 79) == nil)
    #expect(AnchorMark.place(99_999_137, inStackOf: 2248) == nil)
    #expect(AnchorMark.place(-40, inStackOf: 79) == nil)
}
