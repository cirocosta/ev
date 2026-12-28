@testable import AssistantKit
@testable import EvAssistant
import EvKit
import EvVoice
import Foundation
import os
import Testing

@MainActor
private final class Recognition: Dictating {
    var updates: [Update] = []
    var finished = 0
    var cancelled = 0

    func start(_ update: @escaping Update) async throws {
        updates.append(update)
    }

    func finish() {
        finished += 1
    }

    func cancel() {
        cancelled += 1
    }
}

@MainActor
private final class PageAudio {
    let page = UUID()
    let draft: Draft
    let link: LocalRoom
    var visible = true

    init() throws {
        let sample = SampleChapter()
        let target = try Target(domain: sample.domain, chapter: sample.chapter())
        draft = Draft(target: target, outbox: TemporaryOutbox().store)
        link = LocalRoom(daemon: Daemon(http: ScriptedHTTP(on: sample.domain)), target: target)
    }

    func context(
        using room: (any RoomLink)? = nil, check: @escaping () async throws -> Void = {},
    ) -> VoiceController.Context {
        VoiceController.Context(page: page, draft: draft, link: room ?? link, check: check, insert: { [draft] words in
            draft.text += (draft.text.isEmpty ? "" : " ") + words
            return true
        }, valid: { self.visible })
    }
}

@MainActor
private func waitForAudio(_ ready: () -> Bool) async throws {
    let deadline = ContinuousClock.now + .seconds(2)
    while !ready(), ContinuousClock.now < deadline {
        try await Task.sleep(for: .milliseconds(5))
    }
    try #require(ready())
}

@Test @MainActor func `dictation adds editable text only after recognition and never submits`() async throws {
    let sample = try PageAudio()
    let mic = Recognition()
    let voice = VoiceController(allow: { true }, make: { _ in mic })
    sample.draft.text = "Keep my draft"
    #expect(!voice.busy && mic.updates.isEmpty)
    voice.dictate(sample.context())
    try await waitForAudio { voice.stage == .recording }
    let update = try #require(mic.updates.first)
    update("some", false, nil)
    #expect(voice.partial == "some")
    #expect(sample.draft.text == "Keep my draft")
    voice.finishDictating()
    #expect(mic.finished == 1 && voice.stage == .finishing)
    update("and add this.", true, nil)
    #expect(!voice.busy)
    #expect(sample.draft.text == "Keep my draft and add this.")
    update("ignore this late callback", true, nil)
    #expect(sample.draft.text == "Keep my draft and add this.")
    #expect(sample.draft.pending == nil && !sample.draft.busy)
}

@Test @MainActor func `a switch drops partial speech and invalidates earlier callbacks`() async throws {
    let earlier = try PageAudio()
    let current = try PageAudio()
    let mic = Recognition()
    let voice = VoiceController(allow: { true }, make: { _ in mic })
    voice.dictate(earlier.context())
    try await waitForAudio { voice.stage == .recording }
    let old = try #require(mic.updates.first)
    old("unfinished", false, nil)
    earlier.visible = false
    voice.leave()
    #expect(mic.cancelled == 1 && voice.partial.isEmpty)
    voice.dictate(current.context())
    try await waitForAudio { voice.stage == .recording }
    old("stale", true, nil)
    #expect(voice.stage == .recording)
    let now = try #require(mic.updates.last)
    current.visible = false
    now("also stale", true, nil)
    #expect(!voice.busy)
    #expect(earlier.draft.text.isEmpty && current.draft.text.isEmpty)
}

@Test @MainActor func `denial and disabled voice never start capture`() async throws {
    let sample = try PageAudio()
    let requests = OSAllocatedUnfairLock(initialState: 0)
    let mic = Recognition()
    let voice = VoiceController(allow: {
        requests.withLock { $0 += 1 }
        return false
    }, make: { _ in mic })
    #expect(requests.withLock { $0 } == 0)
    voice.join(sample.context { throw DaemonError.invalid("Voice disabled") })
    try await waitForAudio { !voice.busy }
    #expect(voice.notice == "Voice disabled")
    #expect(requests.withLock { $0 } == 0)
    voice.dictate(sample.context())
    try await waitForAudio { !voice.busy }
    #expect(voice.notice?.contains("Microphone") == true)
    voice.join(sample.context())
    try await waitForAudio { !voice.busy }
    #expect(voice.notice?.contains("Microphone") == true)
    #expect(requests.withLock { $0 } == 2)
    #expect(mic.updates.isEmpty)
}

@Test @MainActor func `releasing the mic before authorization cannot start it later`() async throws {
    let sample = try PageAudio()
    let prompt = AsyncStream<Bool>.makeStream()
    let mic = Recognition()
    let voice = VoiceController(allow: {
        for await answer in prompt.stream {
            return answer
        }
        return false
    }, make: { _ in mic })
    voice.dictate(sample.context())
    await Task.yield()
    #expect(voice.stage == .preparing)
    voice.finishDictating()
    prompt.continuation.yield(true)
    prompt.continuation.finish()
    await Task.yield()
    #expect(!voice.busy && mic.updates.isEmpty)
}
