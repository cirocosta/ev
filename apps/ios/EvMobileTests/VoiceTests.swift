@testable import ev
import EvKit
import Foundation
import Testing

/// A microphone under the test's control: it records each capture and ends
/// it with whatever outcome the test gives.
@MainActor
final class FakeListener: Listening {
    private(set) var captures = 0
    private(set) var canceled = 0
    private var write: ((String) -> Void)?
    private var ended: ((Heard) -> Void)?
    /// Kept after an end, to call back late as a retired capture would.
    private(set) var retired: [(Heard) -> Void] = []

    func start(owner _: String, write: @escaping (String) -> Void, ended: @escaping (Heard) -> Void) -> Bool {
        captures += 1
        self.write = write
        self.ended = ended
        return true
    }

    func cancel(owner _: String) {
        canceled += 1
        if let ended {
            retired.append(ended)
        }
        ended = nil
    }

    func say(_ words: String) {
        write?(words)
    }

    func end(_ outcome: Heard) {
        let ended = ended
        self.ended = nil
        if let ended {
            retired.append(ended)
        }
        ended?(outcome)
    }
}

final class FakeSpeaker: Speaking, @unchecked Sendable {
    private(set) var spoken: [String] = []
    private(set) var stops = 0
    private var done: (@Sendable () -> Void)?

    private var progress: (@Sendable (Int) -> Void)?

    func speak(_ text: String, progress: @escaping @Sendable (Int) -> Void, done: @escaping @Sendable () -> Void) {
        spoken.append(text)
        self.progress = progress
        self.done = done
    }

    func said(_ count: Int) {
        progress?(count)
    }

    func stop() {
        stops += 1
        done = nil
    }

    func finish() {
        let done = done
        self.done = nil
        done?()
    }
}

/// A session under the test's control: what was sent, kept and reported.
@MainActor
final class FakeSession {
    var sent: [String] = []
    var kept: [String] = []
    var reports: [String] = []
    var replies: [String: InputReply] = [:]
    var failures: Set<String> = []

    var voice: VoiceSession {
        VoiceSession(
            send: { [self] text in
                sent.append(text)
                return "input-\(sent.count)"
            },
            reply: { [self] in replies[$0] ?? .pending },
            failed: { [self] in failures.contains($0) },
            keep: { [self] in kept.append($0) },
            report: { [self] in reports.append($0) }
        )
    }
}

/// A room with stand-ins for the microphone, the voice and the session.
@MainActor
private struct Room {
    let listener = FakeListener()
    let speaker = FakeSpeaker()
    let session = FakeSession()
    let live: LiveVoice

    init() {
        live = LiveVoice(listener: listener, speaker: speaker)
        live.start(with: session.voice)
    }
}

/// Lets the room's tasks run until `done` holds.
@MainActor
func until(_ done: () -> Bool) async {
    for _ in 0 ..< 10000 where !done() {
        await Task.yield()
    }
}

@MainActor
@Test
func aWholeUtteranceIsSentOnce() {
    let room = Room()
    let live = room.live
    let listener = room.listener
    let session = room.session
    listener.say("Compare the two")
    #expect(live.heard == "Compare the two")
    listener.end(.final("Compare the two branches"))
    #expect(session.sent == ["Compare the two branches"])
    #expect(live.phase == .working)
    // a recognizer that reports its end twice does not send twice.
    listener.retired.last?(.final("Compare the two branches"))
    #expect(session.sent.count == 1)
}

/// Words from a capture that failed or was cut short are not the person's
/// whole instruction: they are kept as text to edit, and nothing is sent.
@MainActor
@Test(arguments: [
    Heard.failed(partial: "Compare the", reason: "recognizer error"),
    Heard.canceled(partial: "Compare the"),
])
func anUnfinishedUtteranceIsKeptAndNeverSent(outcome: Heard) {
    let room = Room()
    let live = room.live
    let listener = room.listener
    let session = room.session
    listener.say("Compare the")
    listener.end(outcome)
    #expect(session.sent.isEmpty)
    #expect(session.kept == ["Compare the"])
    #expect(live.phase == .off)
}

@MainActor
@Test
func aSilenceSendsNothingAndListensAgain() {
    let room = Room()
    let live = room.live
    let listener = room.listener
    let session = room.session
    listener.end(.empty)
    #expect(session.sent.isEmpty)
    #expect(live.phase == .listening)
    #expect(listener.captures == 2)
}

/// A capture that outlived the room: its late end sends nothing.
@MainActor
@Test
func aRetiredCaptureCannotSend() {
    let room = Room()
    let live = room.live
    let listener = room.listener
    let session = room.session
    live.end()
    #expect(listener.canceled == 1)
    listener.retired.last?(.final("Delete everything"))
    #expect(session.sent.isEmpty)
    #expect(live.phase == .off)
}

/// Only the reply to what was sent is spoken, once; then it listens again.
@MainActor
@Test
func theReplyToWhatWasSentIsSpokenOnce() async {
    let room = Room()
    let live = room.live
    let listener = room.listener
    let speaker = room.speaker
    let session = room.session
    listener.end(.final("What is two plus two"))
    live.sessionChanged()
    #expect(speaker.spoken.isEmpty, "its turn still runs")

    session.replies["input-1"] = .text("**Four.**")
    live.sessionChanged()
    await until { !speaker.spoken.isEmpty }
    #expect(speaker.spoken == ["Four."])
    #expect(live.phase == .speaking)
    // another change of the session does not say it again.
    live.sessionChanged()
    #expect(speaker.spoken.count == 1)

    speaker.finish()
    await until { live.phase == .listening }
    #expect(listener.captures == 2)
}

/// A turn that was interrupted, failed, or said nothing has no answer: the
/// room says nothing, least of all an earlier answer, and listens again.
@MainActor
@Test
func aTurnWithoutAnAnswerSaysNothing() {
    let room = Room()
    let live = room.live
    let listener = room.listener
    let speaker = room.speaker
    let session = room.session
    listener.end(.final("Stop that"))
    session.replies["input-1"] = InputReply.none
    live.sessionChanged()
    #expect(speaker.spoken.isEmpty)
    #expect(live.phase == .listening)
}

/// A send that failed must not leave the room waiting on an answer.
@MainActor
@Test
func aFailedSendDoesNotStrandTheRoom() {
    let room = Room()
    let live = room.live
    let listener = room.listener
    let speaker = room.speaker
    let session = room.session
    listener.end(.final("Run the tests"))
    session.failures = ["input-1"]
    live.sessionChanged()
    #expect(live.phase == .off)
    #expect(speaker.spoken.isEmpty)
    #expect(session.sent.count == 1, "it is not sent again under a new id")
}

/// Ending while an answer is prepared or spoken says nothing afterwards.
@MainActor
@Test
func endingStopsSpeechAndNothingIsSaidLate() async {
    let room = Room()
    let live = room.live
    let listener = room.listener
    let speaker = room.speaker
    let session = room.session
    listener.end(.final("Explain"))
    session.replies["input-1"] = .text("A long answer.")
    live.sessionChanged()
    live.end()
    for _ in 0 ..< 200 {
        await Task.yield()
    }
    #expect(speaker.spoken.isEmpty)
    #expect(speaker.stops == 1)
    #expect(live.phase == .off)
}

/// Ended by the person mid-sentence: the words so far go to the draft
/// once, nothing is sent, and the microphone stops.
@MainActor
@Test
func endingWhileListeningKeepsWhatWasSaid() {
    let room = Room()
    let live = room.live
    let listener = room.listener
    let session = room.session
    listener.say("Compare the")
    live.end()
    #expect(session.kept == ["Compare the"])
    #expect(session.sent.isEmpty)
    #expect(listener.canceled == 1)
    // the capture's own late ending does not keep the words again.
    listener.retired.last?(.canceled(partial: "Compare the"))
    #expect(session.kept.count == 1)
    #expect(live.phase == .off)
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

/// The room keeps what was said, by whom, and how far the answer being
/// spoken has got: what it shows while the conversation lasts.
@MainActor
@Test
func theRoomKeepsTheExchange() async {
    let room = Room()
    let live = room.live
    room.listener.end(.final("What is two plus two"))
    #expect(live.exchange.map(\.text) == ["What is two plus two"])
    #expect(live.exchange[0].mine)
    room.session.replies["input-1"] = .text("**Four.** Plainly.")
    live.sessionChanged()
    await until { !room.speaker.spoken.isEmpty }
    #expect(live.exchange.map(\.text) == ["What is two plus two", "Four. Plainly."])
    #expect(!live.exchange[1].mine)
    #expect(live.spoken == 0)
    room.speaker.said(5)
    await until { live.spoken == 5 }
    room.speaker.finish()
    await until { live.phase == .listening }
    #expect(live.spoken == "Four. Plainly.".count)
}

/// Muted, the room hears nothing and sends nothing; unmuted, it listens.
@MainActor
@Test
func aMutedRoomHearsNothing() {
    let room = Room()
    let live = room.live
    room.listener.say("Delete the")
    live.toggleMute()
    #expect(live.muted)
    #expect(room.listener.canceled == 1)
    #expect(live.heard.isEmpty)
    // the dropped capture's late end sends nothing.
    room.listener.retired.last?(.final("Delete the branch"))
    #expect(room.session.sent.isEmpty)
    #expect(room.session.kept.isEmpty)
    #expect(live.phase == .listening)
    live.toggleMute()
    #expect(room.listener.captures == 2)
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

// MARK: the microphone's owner
