@testable import AssistantKit
@testable import EvAssistant
import EvKit
import EvVoice
import Foundation
import os
import Testing

@MainActor
final class Recognition: Dictating {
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
    var foreground = true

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
        }, valid: { self.visible }, foreground: { self.foreground })
    }
}

@MainActor
func waitForAudio(sourceLocation: SourceLocation = #_sourceLocation, _ ready: () -> Bool) async throws {
    // synchronous layout tests can occupy the main actor for several seconds.
    // count opportunities for audio callbacks to run.
    for _ in 0 ..< 400 {
        if ready() {
            return
        }
        try await Task.sleep(for: .milliseconds(5))
    }
    try #require(ready(), sourceLocation: sourceLocation)
}

@Test(arguments: [true, false]) @MainActor
func `dictation adds editable text only after recognition and never submits`(switchApps: Bool) async throws {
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
    if switchApps {
        sample.foreground = false
        voice.deactivate()
        #expect(voice.stage == .finishing && mic.cancelled == 0)
    }
    update("and add this.", true, nil)
    #expect(!voice.busy)
    #expect(sample.draft.text == "Keep my draft and add this.")
    update("ignore this late callback", true, nil)
    #expect(sample.draft.text == "Keep my draft and add this.")
    #expect(sample.draft.pending == nil && !sample.draft.busy)
}

@Test @MainActor func `a final before Finish cannot edit the draft`() async throws {
    let sample = try PageAudio()
    let mic = Recognition()
    let voice = VoiceController(allow: { true }, make: { _ in mic })
    sample.draft.text = "Keep this"
    voice.dictate(sample.context())
    try await waitForAudio { voice.stage == .recording }
    let update = try #require(mic.updates.first)
    update("early", true, nil)
    #expect(!voice.busy && mic.cancelled == 1 && voice.notice != nil)
    #expect(sample.draft.text == "Keep this")
    #expect(sample.draft.pending == nil && !sample.draft.busy)
}

@Test @MainActor func `dictation never promotes a preview on failure or an empty final`() async throws {
    let sample = try PageAudio()
    let mic = Recognition()
    let voice = VoiceController(allow: { true }, make: { _ in mic })
    sample.draft.text = "Keep this"
    for problem: String? in [nil, "Connection lost"] {
        voice.dictate(sample.context())
        try await waitForAudio { voice.stage == .recording }
        let update = try #require(mic.updates.last)
        update("unfinished", false, nil)
        voice.finishDictating()
        update("", problem == nil, problem)
        #expect(sample.draft.text == "Keep this")
        #expect(voice.notice == (problem ?? "No speech detected."))
        #expect(!voice.busy && voice.partial.isEmpty)
    }
}

@Test @MainActor func `dictation timeout drops the preview and fences the late final`() async throws {
    let sample = try PageAudio()
    let mic = Recognition()
    let voice = VoiceController(allow: { true }, make: { _ in mic }, finishTimeout: .zero)
    sample.draft.text = "Keep this"
    voice.dictate(sample.context())
    try await waitForAudio { voice.stage == .recording }
    let expired = try #require(mic.updates.first)
    expired("in progress", false, nil)
    voice.finishDictating()
    try await waitForAudio { !voice.busy }
    #expect(voice.notice?.contains("timed out") == true)
    #expect(voice.partial.isEmpty && mic.cancelled == 1)
    #expect(sample.draft.text == "Keep this")
    #expect(sample.draft.pending == nil && !sample.draft.busy)

    voice.dictate(sample.context())
    try await waitForAudio { voice.stage == .recording }
    expired("late final", true, nil)
    #expect(sample.draft.text == "Keep this" && voice.stage == .recording)
    #expect(sample.draft.pending == nil && !sample.draft.busy)
    let current = try #require(mic.updates.last)
    voice.finishDictating()
    current("current final", true, nil)
    #expect(sample.draft.text == "Keep this current final")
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

@MainActor private func withSound(_ sound: CallFixture) -> VoiceController {
    VoiceController(allow: { true }, rooms: { endpoint, session, muted in
        CodexRoom(
            link: endpoint.link, session: session, sound: sound, every: .milliseconds(10),
            muted: muted, trace: nil, allowed: { true },
        )
    })
}

@Test @MainActor func `live voice has an explicit microphone lifecycle and cut-in`() async throws {
    let page = try PageAudio()
    let sound = CallFixture()
    let voice = withSound(sound)
    defer { voice.leave() }
    let context = page.context(using: sound)
    #expect(!voice.busy && sound.current.opens == 0 && sound.current.starts == 0)
    voice.join(context)
    voice.join(context)
    try await waitForAudio { voice.connected && sound.captureEpoch != nil && sound.current.starts == 1 }
    #expect(sound.current.opens == 1)
    voice.call.toggleMute()
    #expect(voice.call.muted && sound.captureEpoch == nil)
    try await waitForAudio { sound.current.muted }
    voice.call.toggleMute()
    try await waitForAudio { sound.captureEpoch != nil }
    sound.state.withLock { $0.speaking = true }
    try await waitForAudio { voice.call.phase == .speaking }
    voice.call.interrupt()
    try await waitForAudio { sound.current.cuts == 1 && voice.call.phase == .listening }
    voice.stop()
    #expect(sound.captureEpoch == nil && sound.current.stops == 1)
    try await waitForAudio { sound.current.ends == 1 }
    #expect(!voice.busy && page.draft.text.isEmpty && page.draft.pending == nil)
}

@Test @MainActor func `switching apps keeps the same call and mute state`() async throws {
    let page = try PageAudio()
    let sound = CallFixture()
    let voice = withSound(sound)
    defer { voice.leave() }
    voice.join(page.context(using: sound))
    try await waitForAudio { sound.captureEpoch != nil }
    let epoch = sound.captureEpoch
    voice.deactivate()
    try #require(voice.connected && sound.captureEpoch == epoch)
    voice.call.toggleMute()
    try await waitForAudio { sound.current.muted }
    voice.deactivate()
    #expect(voice.connected && voice.call.muted && sound.captureEpoch == nil)
    sound.state.withLock { $0.speaking = true }
    try await waitForAudio { voice.call.phase == .speaking }
    #expect(voice.status == "Speaking" && voice.microphoneStatus == "Muted")
    #expect(voice.notice == nil && sound.current.opens == 1 && sound.current.stops == 0)
    voice.stop()
    try await waitForAudio { sound.current.ends == 1 }
    #expect(!voice.busy && sound.current.stops == 1)
}

@Test @MainActor func `switching apps during capture discards the recording`() async throws {
    let page = try PageAudio()
    let mic = Recognition()
    let voice = VoiceController(allow: { true }, make: { _ in mic })
    voice.dictate(page.context())
    try await waitForAudio { voice.stage == .recording }
    let update = try #require(mic.updates.first)
    update("private", false, nil)
    page.foreground = false
    voice.deactivate()
    update("private", true, nil)
    #expect(!voice.busy && voice.partial.isEmpty && mic.cancelled == 1)
    #expect(page.draft.text.isEmpty && voice.notice?.contains("stopped") == true)
    voice.dictate(page.context())
    #expect(!voice.busy && mic.updates.count == 1)
}

@Test @MainActor func `locking or sleeping ends the background call without a restart`() async throws {
    let page = try PageAudio()
    let sound = CallFixture()
    let voice = withSound(sound)
    defer { voice.leave() }
    voice.join(page.context(using: sound))
    try await waitForAudio { sound.captureEpoch != nil }
    voice.deactivate()
    voice.suspend()
    #expect(sound.captureEpoch == nil && !voice.busy)
    try await waitForAudio { sound.current.ends == 1 }
    voice.suspend()
    #expect(voice.notice?.contains("stopped") == true)
    #expect(sound.current.opens == 1 && sound.current.stops == 1)
}

@Test @MainActor func `leaving a background call shuts capture before releasing the room`() async throws {
    let page = try PageAudio()
    let sound = CallFixture()
    let voice = withSound(sound)
    voice.join(page.context(using: sound))
    try await waitForAudio { sound.captureEpoch != nil }
    voice.deactivate()
    try #require(voice.connected && sound.captureEpoch != nil)
    voice.leave()
    #expect(!voice.busy && voice.owner == nil && sound.captureEpoch == nil && sound.current.stops == 1)
    try await waitForAudio { sound.current.ends == 1 }
}

@Test @MainActor func `a silent background call follows the chapter even without a visible window`() async throws {
    let page = try PageAudio()
    let sound = CallFixture()
    let voice = withSound(sound)
    defer { voice.leave() }
    voice.join(page.context(using: sound))
    try await waitForAudio { sound.captureEpoch != nil }
    voice.call.toggleMute()
    try await waitForAudio { sound.current.muted }
    voice.deactivate()
    page.visible = false
    try await waitForAudio { sound.current.ends == 1 }
    #expect(!voice.busy && sound.current.stops == 1)
}

@Test @MainActor func `a caption that ends its own room cannot start audio or repopulate the preview`() async throws {
    let page = try PageAudio()
    let sound = CallFixture()
    let voice = withSound(sound)
    let user = #"{"id":"t1","role":"user","text":"Hello","final":true}"#
    let reply = #"{"id":"t2","role":"assistant","text":"Hi","final":false}"#
    let lines = try JSONDecoder().decode([LiveRoom.Line].self, from: Data("[\(user),\(reply)]".utf8))
    sound.state.withLock { $0.lines = lines }
    voice.call.start(
        room: VoiceEndpoint(link: sound, microphone: nil), session: page.draft.target.session,
        hold: { _ in voice.leave() }, report: { _ in },
    )
    try await waitForAudio { sound.current.ends == 1 && !voice.busy }
    #expect(voice.call.partials.isEmpty && voice.call.said.isEmpty)
    #expect(sound.current.starts == 0 && sound.current.stops == 1)
}

@Test @MainActor func `a silent daemon stops capture even with a connected media socket`() async throws {
    let page = try PageAudio()
    let sound = CallFixture()
    let voice = withSound(sound)
    defer { voice.leave() }
    voice.join(page.context(using: sound))
    try await waitForAudio { sound.captureEpoch != nil }
    voice.deactivate()
    sound.state.withLock { $0.silent = true }
    try await waitForAudio { voice.call.phase == .interrupted }
    #expect(sound.captureEpoch == nil && sound.current.stops == 1)
    #expect(sound.current.opens == 1)
}

@Test @MainActor func `a lost connection silences the device and requires an explicit rejoin`() async throws {
    let page = try PageAudio()
    let sound = CallFixture()
    let voice = withSound(sound)
    defer { voice.leave() }
    voice.join(page.context(using: sound))
    try await waitForAudio { sound.captureEpoch != nil }
    sound.close()
    try await waitForAudio { voice.call.phase == .interrupted }
    #expect(sound.captureEpoch == nil && sound.current.stops == 1)
    #expect(sound.current.opens == 1)
    voice.leave()
    try await waitForAudio { sound.current.ends == 1 }
    #expect(!voice.busy && voice.owner == nil && sound.current.opens == 1)
}

@Test(arguments: [true, false]) @MainActor
func `switching apps or chapters before permission prevents a late start`(changeChapter: Bool) async throws {
    let page = try PageAudio()
    let sound = CallFixture()
    let prompt = AsyncStream<Bool>.makeStream()
    let requested = OSAllocatedUnfairLock(initialState: false)
    let voice = VoiceController(allow: {
        requested.withLock { $0 = true }
        for await decision in prompt.stream {
            return decision
        }
        return false
    }, rooms: { endpoint, session, muted in
        CodexRoom(link: endpoint.link, session: session, sound: sound, muted: muted, trace: nil, allowed: { true })
    })
    defer { voice.leave() }
    voice.join(page.context(using: sound))
    try await waitForAudio { requested.withLock { $0 } }
    if changeChapter {
        page.visible = false
    } else {
        voice.deactivate()
    }
    prompt.continuation.yield(true)
    prompt.continuation.finish()
    try await waitForAudio { !voice.busy }
    #expect(sound.current.opens == 0 && sound.current.starts == 0)
    if changeChapter {
        #expect(voice.owner == nil)
    }
}

@Test func `the level history scrolls at the same speed at 60 and 120 Hz`() {
    func replay(_ rate: Int) -> [Double] {
        var history = LevelHistory()
        for frame in 0 ..< rate {
            let time = Double(frame) / Double(rate)
            history.append(time >= 0.5 && time < 0.6 ? 1 : 0, at: time)
        }
        history.append(0, at: 1)
        return (0 ..< 22).map(history.sample)
    }
    #expect(replay(60) == replay(120))
    #expect(replay(120).filter { $0 > 0 }.count == 3)
}

@Test @MainActor func `voice previews yield exactly once to matching journal rows`() async throws {
    let page = try PageAudio()
    let sound = CallFixture()
    let voice = withSound(sound)
    defer { voice.leave() }
    let chapter = SampleChapter()
    var journal = try chapter.journal()
    let before = try #require(try journal.receive(
        lineage: chapter.log, bytes: chapter.line(chapter.start + "\n" + chapter.live),
    ))
    let user = #"{"id":"t2","role":"user","text":"Okay","final":false}"#
    let reply = #"{"id":"t10","role":"assistant","text":"Okay","final":true}"#
    let lines = try JSONDecoder().decode([LiveRoom.Line].self, from: Data("[\(reply),\(user)]".utf8))
    sound.state.withLock { $0.lines = lines }
    voice.join(page.context(using: sound))
    try await waitForAudio { voice.call.said.mine == "Okay" && voice.tail.held.count == 1 }
    let partials = voice.captions(for: before, page: page.page)
    #expect(partials.map(\.key.id) == ["t2", "t10"])
    #expect(partials.map(\.mine) == [true, false])
    #expect(voice.captions(for: before, page: UUID()).isEmpty)
    sound.state.withLock {
        $0.lines[1].final = true
        $0.revision += 1
    }
    try await waitForAudio { voice.tail.held.count == 2 }
    #expect(voice.captions(for: before, page: page.page) == partials)
    func publish(_ seq: Int, _ generation: Int, _ key: String, _ role: String) throws -> Conversation {
        let row = """
        {"seq":\(seq),"type":"voice","voice":{"action":"utterance","role":"\(role)","text":"Okay",
        "room":"r","generation":\(generation),"utterance_id":"\(key)"}}
        """.replacingOccurrences(of: "\n", with: "")
        return try #require(try journal.receive(lineage: chapter.log, bytes: chapter.line(row)))
    }
    let previous = try publish(2, 2, "t2", "user")
    #expect(voice.captions(for: previous, page: page.page) == partials)
    let first = try publish(3, 1, "t2", "user")
    #expect(voice.captions(for: first, page: page.page).map(\.key.id) == ["t10"])
    voice.published(first, page: page.page)
    #expect(voice.captions(for: first, page: page.page).map(\.key.id) == ["t10"])
    voice.stop()
    #expect(voice.captions(for: first, page: page.page).map(\.key.id) == ["t10"])
    let last = try publish(4, 1, "t10", "assistant")
    #expect(voice.captions(for: last, page: page.page).isEmpty)
    voice.published(last, page: page.page)
    #expect(voice.tail.held.isEmpty)
    #expect(voice.tail.warning == nil)
    #expect(last.rows.count == 3)
}

@Test @MainActor func `a row published before the room result is never previewed twice`() async throws {
    let page = try PageAudio()
    let sound = CallFixture()
    let voice = withSound(sound)
    defer { voice.leave() }
    var context = page.context(using: sound)
    let key = LiveRoom.LineKey(room: LiveRoom.Identity(room: "r", generation: 1), id: "t1")
    context.record = { $0 == key ? .recorded : .pending }
    let row = #"[{"id":"t1","role":"assistant","text":"Hello","final":true}]"#
    let lines = try JSONDecoder().decode([LiveRoom.Line].self, from: Data(row.utf8))
    sound.state.withLock { $0.lines = lines }
    voice.join(context)
    try await waitForAudio { voice.call.said.voice == "Hello" }
    #expect(voice.tail.held.isEmpty)
}

@Test @MainActor func `speaking over a reply keeps the interrupted line until it settles`() async throws {
    let page = try PageAudio()
    let sound = CallFixture()
    let voice = withSound(sound)
    defer { voice.leave() }
    let chapter = SampleChapter()
    var journal = try chapter.journal()
    let view = try #require(try journal.receive(
        lineage: chapter.log, bytes: chapter.line(chapter.start + "\n" + chapter.live),
    ))
    let snapshot = """
    [{"id":"t2","role":"assistant","text":"That took","final":false},
     {"id":"t3","role":"user","text":"Hang on","final":false}]
    """
    let lines = try JSONDecoder().decode([LiveRoom.Line].self, from: Data(snapshot.utf8))
    sound.state.withLock { $0.lines = lines }
    voice.join(page.context(using: sound))
    try await waitForAudio { voice.call.said.mine == "Hang on" }
    #expect(voice.captions(for: view, page: page.page).map(\.text) == ["That took", "Hang on"])
    sound.state.withLock {
        $0.lines[0].text = "That took…"
        $0.lines[0].final = true
        $0.revision += 1
    }
    try await waitForAudio { voice.tail.held.count == 1 }
    #expect(voice.captions(for: view, page: page.page).map(\.text) == ["That took…", "Hang on"])
    voice.stop()
    #expect(voice.captions(for: view, page: page.page).map(\.text) == ["That took…"])
}

@Test @MainActor func `a room end retires unrecorded captions from that generation only`() async throws {
    let page = try PageAudio()
    let sound = CallFixture()
    let voice = withSound(sound)
    defer { voice.leave() }
    let chapter = SampleChapter()
    var journal = try chapter.journal()
    _ = try journal.receive(lineage: chapter.log, bytes: chapter.line(chapter.start + "\n" + chapter.live))
    let user = #"{"id":"t1","role":"user","text":"Hello","final":true}"#
    let reply = #"{"id":"t2","role":"assistant","text":"Hi","final":false}"#
    let lines = try JSONDecoder().decode([LiveRoom.Line].self, from: Data("[\(user),\(reply)]".utf8))
    sound.state.withLock { $0.lines = lines }
    voice.join(page.context(using: sound))
    try await waitForAudio { voice.tail.held.count == 1 && voice.call.partials.count == 1 }
    func end(_ seq: Int, generation: Int) throws -> Conversation {
        let row = #"{"seq":\#(seq),"type":"voice","voice":{"action":"end","room":"r","generation":\#(generation)}}"#
        return try #require(try journal.receive(lineage: chapter.log, bytes: chapter.line(row)))
    }
    let other = try end(2, generation: 2)
    voice.published(other, page: page.page)
    #expect(voice.captions(for: other, page: page.page).count == 2)
    let closed = try end(3, generation: 1)
    #expect(voice.captions(for: closed, page: page.page).isEmpty)
    voice.published(closed, page: page.page)
    #expect(voice.tail.held.isEmpty)
    #expect(voice.tail.warning == .missing)
    voice.dismissCaptionWarning()
    #expect(voice.tail.warning == nil)
}

@Test @MainActor func `the recording limit finishes the current draft once`() async throws {
    let sample = try PageAudio()
    let mic = Recognition()
    let voice = VoiceController(allow: { true }, make: { _ in mic }, recordingLimit: .zero)
    voice.dictate(sample.context())
    try await waitForAudio { voice.stage == .finishing }
    voice.finishDictating()
    #expect(mic.finished == 1)
    let update = try #require(mic.updates.first)
    update("last words", true, nil)
    #expect(!voice.busy && sample.draft.text == "last words" && sample.draft.pending == nil)
}

@Test(arguments: ["cancel", "lock", "owner"])
@MainActor func `leaving a finishing dictation discards its late final`(reason: String) async throws {
    let sample = try PageAudio()
    let mic = Recognition()
    let voice = VoiceController(allow: { true }, make: { _ in mic })
    sample.draft.text = "Keep this"
    voice.dictate(sample.context())
    try await waitForAudio { voice.stage == .recording }
    let update = try #require(mic.updates.first)
    update("preview", false, nil)
    voice.finishDictating()
    #expect(mic.finished == 1 && voice.stage == .finishing)
    switch reason {
    case "lock": voice.suspend()
    case "owner": sample.visible = false
    default: voice.stop()
    }
    update("late", true, nil)
    #expect(!voice.busy && voice.partial.isEmpty && mic.cancelled == 1)
    #expect(sample.draft.text == "Keep this")
    #expect(sample.draft.pending == nil && !sample.draft.busy)
}
