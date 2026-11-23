@testable import ev
import Foundation
import Testing

/// The synthesizer counts UTF-16 units; the room colours characters. An
/// emoji before a word must not carry the highlight past it (#1281).
@Test
func spokenProgressCountsCharacters() {
    let text = "👩🏽‍💻 go now"
    let go = (text as NSString).range(of: "go")
    #expect(go.upperBound == 10)
    #expect(Speaker.characters(upTo: go.upperBound, in: text) == 4)
    #expect(Speaker.characters(upTo: 0, in: text) == 0)
    // past the end, or inside a character, stays within the text.
    #expect(Speaker.characters(upTo: 999, in: text) == text.count)
    #expect(Speaker.characters(upTo: 3, in: text) <= 1)
    #expect(Speaker.characters(upTo: 5, in: "plain") == 5)
}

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

/// A display that goes from 60 to 120 Hz hands out an 8.3 ms interval
/// right after a 16.7 ms one. The frame that follows came 16.7 ms after
/// the last, on time for the interval it was given: not late. A frame
/// that misses a whole refresh still is, by one refresh (#1296).
@Test
func aFrameIsJudgedByTheIntervalItWasGiven() throws {
    let slow = 1.0 / 60, fast = 1.0 / 120
    // the frame after the change of rate: 16.7 ms since the last.
    #expect(FrameMeter.lateness(gap: slow, interval: fast, previous: slow) == nil)
    // steady rates: on time, and one refresh missed.
    #expect(FrameMeter.lateness(gap: fast, interval: fast, previous: fast) == nil)
    let missed = try #require(FrameMeter.lateness(gap: 2 * fast, interval: fast, previous: fast))
    #expect(abs(missed - fast) < 1e-9)
    #expect(FrameMeter.lateness(gap: 2 * slow, interval: slow, previous: slow) != nil)
    // slowing down: 8.3 ms was allowed before, 16.7 ms now; a frame 16.7 ms on is on time.
    #expect(FrameMeter.lateness(gap: slow, interval: slow, previous: fast) == nil)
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
