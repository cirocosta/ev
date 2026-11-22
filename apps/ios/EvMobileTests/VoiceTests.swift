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
private func until(_ done: () -> Bool) async {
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

/// A recognizer under the test's control.
final class FakeSpeech: SpeechRecognizing, @unchecked Sendable {
    var supportsOnDevice = true
    private(set) var began = 0
    private(set) var onDevice: Bool?
    private(set) var canceled = 0
    private var heard: (@Sendable (String?, Bool, String?) -> Void)?

    func begin(onDevice: Bool, heard: @escaping @Sendable (String?, Bool, String?) -> Void) throws {
        began += 1
        self.onDevice = onDevice
        self.heard = heard
    }

    func endAudio() {}

    func cancel() {
        canceled += 1
    }

    func report(_ words: String?, final: Bool = false, failure: String? = nil) {
        heard?(words, final, failure)
    }
}

/// A gate the test opens: permission that is still being asked.
actor Gate {
    private var waiting: [CheckedContinuation<Void, Never>] = []
    private var open = false

    func pass() async {
        if !open {
            await withCheckedContinuation { waiting.append($0) }
        }
    }

    func release() {
        open = true
        waiting.forEach { $0.resume() }
        waiting = []
    }
}

/// A capture by "test", with what it wrote and how it ended.
@MainActor
private final class Capture {
    let dictation: Dictation
    private(set) var outcomes: [Heard] = []
    private(set) var text = ""

    init(_ speech: FakeSpeech, gate: Gate? = nil) {
        dictation = Dictation(permitted: {
            await gate?.pass()
            return true
        }, makeSpeech: { speech })
        dictation.start(owner: "test", write: { self.text = $0 }, ended: { self.outcomes.append($0) })
    }
}

/// One after another: two of these set the shared choice about the network.
@MainActor
@Suite(.serialized)
struct DictationTests {
    @Test
    func wordsThenAnErrorIsAFailureNotAnUtterance() async {
        let speech = FakeSpeech()
        let capture = Capture(speech)
        let dictation = capture.dictation
        await until { speech.began == 1 }
        speech.report("Compare the")
        await until { capture.text == "Compare the" }
        speech.report(nil, failure: "recognizer error")
        await until { !capture.outcomes.isEmpty }
        #expect(capture.outcomes == [.failed(partial: "Compare the", reason: "recognizer error")])
        #expect(dictation.owner == nil)
        // words and an error on one callback are a failure too.
        let both = FakeSpeech()
        let more = Capture(both)
        await until { both.began == 1 }
        both.report("Compare", failure: "cut off")
        await until { !more.outcomes.isEmpty }
        #expect(more.outcomes == [.failed(partial: "Compare", reason: "cut off")])
    }

    @Test
    func aFinishedRecognitionIsTheUtteranceOnce() async {
        let speech = FakeSpeech()
        let capture = Capture(speech)
        await until { speech.began == 1 }
        speech.report("Compare the two branches", final: true)
        await until { !capture.outcomes.isEmpty }
        // a late callback of the retired recognition changes nothing.
        speech.report("Compare the two branches again", final: true)
        for _ in 0 ..< 100 {
            await Task.yield()
        }
        #expect(capture.outcomes == [.final("Compare the two branches")])
    }

    /// A recognizer asked to finish a silence reports an error, not an empty
    /// result: that is no one speaking, not a failure to show the person.
    @Test
    func aSilenceThatEndsInAnErrorIsASilence() async {
        let speech = FakeSpeech()
        let capture = Capture(speech)
        let dictation = capture.dictation
        await until { speech.began == 1 }
        dictation.finish(owner: "test")
        speech.report(nil, failure: "No speech detected")
        await until { !capture.outcomes.isEmpty }
        #expect(capture.outcomes == [.empty])
        #expect(dictation.problem == nil)
        #expect(!dictation.asksForNetwork)
    }

    /// Ended while permission is still asked: the microphone never starts.
    @Test
    func cancelingDuringPermissionNeverStartsTheMicrophone() async {
        let (speech, gate) = (FakeSpeech(), Gate())
        let capture = Capture(speech, gate: gate)
        let dictation = capture.dictation
        dictation.cancel(owner: "test")
        #expect(capture.outcomes == [.canceled(partial: "")])
        await gate.release()
        for _ in 0 ..< 200 {
            await Task.yield()
        }
        #expect(speech.began == 0)
        #expect(dictation.owner == nil)
    }

    /// One capture at a time: a second owner is refused while the first holds
    /// the microphone.
    @Test
    func aSecondOwnerIsRefused() async {
        let speech = FakeSpeech()
        let capture = Capture(speech)
        let dictation = capture.dictation
        await until { speech.began == 1 }
        #expect(!dictation.start(owner: "other", write: { _ in }, ended: { _ in }))
        #expect(dictation.owner == "test")
        #expect(speech.began == 1)
    }

    /// A device that cannot recognize speech itself does not turn to the
    /// network on its own: the person is asked, and nothing starts.
    @Test
    func withoutOnDeviceSpeechThePersonIsAsked() async {
        let speech = FakeSpeech()
        speech.supportsOnDevice = false
        Dictation.networkAllowed = false
        let capture = Capture(speech)
        let dictation = capture.dictation
        await until { !capture.outcomes.isEmpty }
        #expect(speech.began == 0)
        #expect(dictation.asksForNetwork)
        // once the person allows it, a capture starts, and not on the device.
        Dictation.networkAllowed = true
        defer { Dictation.networkAllowed = false }
        let allowed = FakeSpeech()
        allowed.supportsOnDevice = false
        _ = Capture(allowed)
        await until { allowed.began == 1 }
        #expect(allowed.onDevice == false)
    }

    /// A device that claims on-device speech but cannot start it asks too; it
    /// does not retry over the network by itself.
    @Test
    func aLocalStartFailureAsksAndDoesNotRetry() async {
        let speech = FakeSpeech()
        Dictation.networkAllowed = false
        let capture = Capture(speech)
        let dictation = capture.dictation
        await until { speech.began == 1 }
        speech.report(nil, failure: "Failed to initialize recognizer")
        await until { !capture.outcomes.isEmpty }
        #expect(dictation.asksForNetwork)
        #expect(speech.began == 1)
    }

    /// The person chose Apple's servers for when the device cannot
    /// recognize speech. A device that claims it can and fails to start is
    /// that case: the capture goes on over the network, once, and the
    /// first recognition's late callbacks change nothing.
    @Test
    func aLocalStartFailureUsesTheNetworkOnceChosen() async {
        let speech = FakeSpeech()
        Dictation.networkAllowed = true
        defer { Dictation.networkAllowed = false }
        let capture = Capture(speech)
        await until { speech.began == 1 }
        #expect(speech.onDevice == true)
        speech.report(nil, failure: "Failed to initialize recognizer")
        await until { speech.began == 2 }
        #expect(speech.onDevice == false)
        #expect(capture.outcomes.isEmpty)
        speech.report("Compare the two branches", final: true)
        await until { !capture.outcomes.isEmpty }
        #expect(capture.outcomes == [.final("Compare the two branches")])
        #expect(!capture.dictation.asksForNetwork)
    }
}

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
