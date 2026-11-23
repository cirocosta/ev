@testable import ev
import EvKit
import Foundation
import Testing

/// A recognizer under the test's control.
final class FakeSpeech: SpeechRecognizing, @unchecked Sendable {
    var supportsOnDevice = true
    /// The microphone's start throws, as an engine that cannot start does.
    var failsToStart = false
    private(set) var began = 0
    private(set) var onDevice: Bool?
    private(set) var canceled = 0
    private var heard: (@Sendable (String?, Bool, String?) -> Void)?

    func begin(onDevice: Bool, heard: @escaping @Sendable (String?, Bool, String?) -> Void) throws {
        began += 1
        if failsToStart {
            throw URLError(.cannotConnectToHost)
        }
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

    /// A capture by `owner`, on `dictation` when a test follows one
    /// capture with another.
    init(_ speech: FakeSpeech, gate: Gate? = nil, on dictation: Dictation? = nil, owner: String = "test") {
        self.dictation = dictation ?? Dictation(permitted: {
            await gate?.pass()
            return true
        }, makeSpeech: { speech })
        self.dictation.start(owner: owner, write: { self.text = $0 }, ended: { self.outcomes.append($0) })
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
    /// that case, but not within the capture: the microphone may already
    /// hold the start of what was said. The capture ends with nothing,
    /// and the next one starts over the network from its first sound.
    @Test
    func aLocalStartFailureMovesTheNextCaptureToTheNetwork() async {
        let speech = FakeSpeech()
        Dictation.networkAllowed = true
        defer {
            Dictation.networkAllowed = false
        }
        let capture = Capture(speech)
        await until { speech.began == 1 }
        #expect(speech.onDevice == true)
        speech.report(nil, failure: "Failed to initialize recognizer")
        await until { !capture.outcomes.isEmpty }
        #expect(capture.outcomes == [.again])
        #expect(speech.began == 1)
        #expect(!capture.dictation.asksForNetwork)
        // the first recognition, late, with the end of what was said.
        speech.report("the two branches", final: true)
        #expect(capture.outcomes == [.again])
        #expect(capture.text.isEmpty)

        let next = Capture(speech, on: capture.dictation)
        await until { speech.began == 2 }
        #expect(speech.onDevice == false)
        speech.report("Compare the two branches", final: true)
        await until { !next.outcomes.isEmpty }
        #expect(next.outcomes == [.final("Compare the two branches")])
    }

    /// One local failure before a word may be an interruption: the same
    /// owner's repeat goes over the network, and the capture after it
    /// tries the device again, however often that happens. Another owner's
    /// capture drops the retry. The person's choice is read when a capture
    /// starts: taken back, the repeat stays on the device (#1305).
    @Test
    func aNetworkRetryIsOneCaptureOfOneOwner() async {
        let speech = FakeSpeech()
        Dictation.networkAllowed = true
        defer { Dictation.networkAllowed = false }
        let dictation = Dictation(permitted: { true }, makeSpeech: { speech })
        // each capture: where it began, and how the test ends it.
        func capture(_ n: Int, by owner: String = "room", fails: Bool) async -> Bool? {
            let capture = Capture(speech, on: dictation, owner: owner)
            await until { speech.began == n }
            let onDevice = speech.onDevice
            if fails {
                speech.report(nil, failure: "interrupted")
            } else {
                speech.report("Compare the two", final: true)
            }
            await until { !capture.outcomes.isEmpty }
            return onDevice
        }
        // fails locally; the repeat is over the network; then local again.
        #expect(await capture(1, fails: true) == true)
        #expect(await capture(2, fails: false) == false)
        #expect(await capture(3, fails: false) == true)
        // again and again: nothing is remembered past the one retry.
        #expect(await capture(4, fails: true) == true)
        #expect(await capture(5, fails: true) == false)
        #expect(await capture(6, fails: false) == true)
        // another owner starts next: the retry is not theirs, and is gone.
        #expect(await capture(7, fails: true) == true)
        #expect(await capture(8, by: "composer", fails: false) == true)
        #expect(await capture(9, fails: false) == true)
        // the choice taken back before the repeat starts.
        #expect(await capture(10, fails: true) == true)
        Dictation.networkAllowed = false
        #expect(await capture(11, fails: false) == true)
    }

    /// A start that throws part way has taken the audio session or more:
    /// it is given back, once, and the capture ends as a failure that
    /// says why (#1295).
    @Test
    func aStartThatThrowsGivesBackWhatItTook() async {
        let speech = FakeSpeech()
        speech.failsToStart = true
        let capture = Capture(speech)
        await until { !capture.outcomes.isEmpty }
        #expect(speech.began == 1)
        #expect(speech.canceled == 1)
        #expect(capture.dictation.owner == nil)
        #expect(capture.dictation.problem?.hasPrefix("The microphone could not start") == true)
        if case .failed = capture.outcomes[0] {} else {
            Issue.record("not a failure: \(capture.outcomes)")
        }
        // and the next capture starts clean.
        speech.failsToStart = false
        let next = Capture(speech, on: capture.dictation)
        await until { speech.began == 2 }
        speech.report("Compare the two", final: true)
        await until { !next.outcomes.isEmpty }
        #expect(next.outcomes == [.final("Compare the two")])
    }
}
