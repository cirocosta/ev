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
