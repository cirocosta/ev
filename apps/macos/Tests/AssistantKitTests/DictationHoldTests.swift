@testable import EvAssistant
import Foundation
import Testing

private actor Editor: DictationDestination {
    var changed = false
    var revoked = false
    var text: [String] = []
    var secure = false
    private var beforeReply: (@MainActor @Sendable () -> Void)?

    func onWrite(_ action: @escaping @MainActor @Sendable () -> Void) {
        beforeReply = action
    }

    func move() {
        changed = true
    }

    func revoke() {
        revoked = true
    }

    func protect() {
        secure = true
    }

    func locate() throws -> CGRect? {
        if secure {
            throw FocusedText.Failure.secure
        }
        return nil
    }

    func validate() throws {
        if revoked {
            throw FocusedText.Failure.permissions
        }
        if changed {
            throw FocusedText.Failure.changed
        }
    }

    func insert(_ words: String) async throws {
        try validate()
        text.append(words)
        await beforeReply?()
        beforeReply = nil
    }
}

@MainActor private final class HoldFixture {
    let editor = Editor()
    let mic = Recognition()
    var held = { true }
    let voice: VoiceController
    var views: [DictationHold.Display] = []
    var last: DictationHold.Display? {
        views.last
    }

    init(timeout: Duration = .seconds(55)) {
        voice = VoiceController(make: { [mic] _ in mic }, finishTimeout: timeout)
    }

    func begin() -> DictationHold {
        let hold = DictationHold(
            voice: voice, destination: editor,
            show: { [weak self] display in self?.views.append(display) },
        )
        hold.start { [weak self] in self?.held() == true }
        return hold
    }

    func recording() async throws -> DictationHold {
        let previous = mic.updates.count
        let hold = begin()
        try await waitForAudio { self.mic.updates.count > previous && self.last == .listening("") }
        return hold
    }
}

@Test @MainActor func `an external hold excludes both composer capture and a new call`() async throws {
    let page = try PageAudio()
    let sample = HoldFixture()
    let hold = try await sample.recording()
    sample.voice.dictate(page.context())
    sample.voice.join(page.context())
    #expect(!sample.voice.live && !sample.voice.dictating && sample.voice.busy)
    hold.cancel()
    #expect(!sample.voice.busy)
}

@Test @MainActor func `a hold previews outside the draft and inserts only the confirmed final once`() async throws {
    let sample = HoldFixture()
    let hold = try await sample.recording()
    #expect(sample.voice.busy && !sample.voice.dictating && !sample.voice.live)
    let update = try #require(sample.mic.updates.first)
    update("preview", false, nil)
    #expect(sample.last == .listening("preview"))
    #expect(await sample.editor.text.isEmpty)
    sample.voice.leave()
    sample.voice.deactivate()
    #expect(sample.voice.busy)
    hold.finish()
    hold.finish()
    #expect(sample.mic.finished == 1 && sample.last == .transcribing)
    update("late preview", false, nil)
    #expect(sample.last == .transcribing)
    update("  Friday  ", true, nil)
    update("duplicate", true, nil)
    try await waitForAudio { !sample.voice.busy }
    #expect(await sample.editor.text == ["Friday"])
    #expect(sample.last == .ended(nil))
    #expect(sample.mic.cancelled == 1)
}

@Test @MainActor func `cancel during transcription fences the old final from the next hold`() async throws {
    let sample = HoldFixture()
    let hold = try await sample.recording()
    let late = try #require(sample.mic.updates.first)
    hold.finish()
    hold.cancel()
    let next = try await sample.recording()
    late("first", true, nil)
    #expect(await sample.editor.text.isEmpty)
    #expect(sample.voice.busy && sample.last == .listening(""))
    next.finish()
    let current = try #require(sample.mic.updates.last)
    current("next", true, nil)
    try await waitForAudio { !sample.voice.busy }
    #expect(await sample.editor.text == ["next"])
}

@Test @MainActor func `a missing key up stops capture without another key event`() async throws {
    let sample = HoldFixture()
    let hold = try await sample.recording()
    defer { hold.cancel() }
    sample.held = { false }
    try await waitForAudio { !sample.voice.busy }
    #expect(sample.mic.cancelled == 1 && sample.mic.finished == 0)
    sample.mic.updates.first?("late", true, nil)
    #expect(await sample.editor.text.isEmpty)
}

@Test @MainActor func `a queued key up still finishes a hold when the hardware reports release first`() async throws {
    let sample = HoldFixture()
    let hold = try await sample.recording()
    sample.held = {
        Task { hold.finish() }
        return false
    }
    try await waitForAudio { sample.mic.finished == 1 }
    #expect(sample.mic.cancelled == 0)
    sample.mic.updates.first?("confirmed", true, nil)
    try await waitForAudio { !sample.voice.busy }
    #expect(await sample.editor.text == ["confirmed"])
}

@Test @MainActor func `switching apps before the editor replies cannot promise the edit was discarded`() async throws {
    let sample = HoldFixture()
    let hold = try await sample.recording()
    await sample.editor.onWrite { hold.cancel(FocusedText.Failure.changed.localizedDescription) }
    hold.finish()
    sample.mic.updates.first?("inserted", true, nil)
    try await waitForAudio { !sample.voice.busy }
    #expect(await sample.editor.text == ["inserted"])
    #expect(sample.last == .ended(FocusedText.Failure.unconfirmed.localizedDescription))
}

@Test @MainActor func `secure fields and a short tap cannot start capture`() async throws {
    let sample = HoldFixture()
    sample.begin().finish()
    #expect(!sample.voice.busy)
    await sample.editor.protect()
    let hold = sample.begin()
    try await waitForAudio { !sample.voice.busy }
    #expect(sample.last == .ended(FocusedText.Failure.secure.localizedDescription))
    #expect(sample.mic.updates.isEmpty)
    hold.cancel()
}

@Test(arguments: [false, true]) @MainActor
func `moving the cursor stops recording and also blocks a final during release`(released: Bool) async throws {
    let sample = HoldFixture()
    let hold = try await sample.recording()
    let update = try #require(sample.mic.updates.first)
    if released {
        hold.finish()
    }
    await sample.editor.move()
    if released {
        update("wrong target", true, nil)
    }
    try await waitForAudio { !sample.voice.busy }
    #expect(sample.last == .ended(FocusedText.Failure.changed.localizedDescription))
    #expect(await sample.editor.text.isEmpty)
    #expect(sample.mic.cancelled == 1)
}

@Test @MainActor func `revocation and timeout both reject late speech`() async throws {
    let sample = HoldFixture(timeout: .zero)
    let hold = try await sample.recording()
    let update = try #require(sample.mic.updates.first)
    hold.finish()
    try await waitForAudio { !sample.voice.busy }
    update("expired", true, nil)
    let next = try await sample.recording()
    await sample.editor.revoke()
    next.finish()
    sample.mic.updates.last?("revoked", true, nil)
    try await waitForAudio { !sample.voice.busy }
    #expect(await sample.editor.text.isEmpty)
    #expect(sample.mic.cancelled == 2)
}

@Test @MainActor func `no preview is promoted after a failure or early end`() async throws {
    let sample = HoldFixture()
    for problem in [nil, "Interrupted"] {
        let hold = try await sample.recording()
        let update = try #require(sample.mic.updates.last)
        update("not final", false, nil)
        update("ends early", problem == nil, problem)
        hold.finish()
        #expect(!sample.voice.busy)
        #expect(await sample.editor.text.isEmpty)
    }
}
