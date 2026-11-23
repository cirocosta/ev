@testable import ev
import EvKit
import Foundation
import os
import Testing

/// A room's server, microphone and speaker as stand-ins: they answer when
/// the test says, so an answer can arrive after what should have
/// overtaken it, and they count what was really captured and played.
private final class FakeSound: RoomSound, @unchecked Sendable {
    private let state = OSAllocatedUnfairLock(initialState: (
        epoch: UInt64?.none,
        played: 0,
        flushed: 0,
        stopped: false
    ))
    var captured: (@Sendable (UInt64, Data) -> Void)?
    var failed: (@Sendable (String) -> Void)?
    var isSpeaking: Bool {
        false
    }

    var summary: String {
        ""
    }

    var captureEpoch: UInt64? {
        get { state.withLock { $0.epoch } }
        set { state.withLock { $0.epoch = newValue } }
    }

    var played: Int {
        state.withLock { $0.played }
    }

    var flushed: Int {
        state.withLock { $0.flushed }
    }

    func start() throws {}
    func stop() {
        state.withLock { $0.stopped = true }
    }

    func play(_: Data) {
        state.withLock { $0.played += 1 }
    }

    func flush() {
        state.withLock { $0.flushed += 1 }
    }

    /// The microphone hears a packet's worth, as its tap would.
    func hear() {
        guard let captureEpoch else { return }
        captured?(captureEpoch, Data(count: LiveRoom.samples * 2))
    }
}

private final class FakeSocket: RoomSocket, @unchecked Sendable {
    private let sent = OSAllocatedUnfairLock(initialState: [UInt64]())
    private let (stream, feed) = AsyncStream<Data>.makeStream()
    var closing: String {
        ""
    }

    var sends: Int {
        epochs.count
    }

    var epochs: [UInt64] {
        sent.withLock { $0 }
    }

    func send(_ packet: Data, done: @escaping @Sendable (Bool) -> Void) {
        if let epoch = LiveRoom.Packet(packet)?.epoch {
            sent.withLock { $0.append(epoch) }
        }
        done(false)
    }

    func receive() async throws -> Data? {
        for await data in stream {
            return data
        }
        throw CancellationError()
    }

    func close() {
        feed.finish()
    }

    /// The server sends a packet of the given epoch.
    func deliver(sequence: UInt64, epoch: UInt64) {
        if let data = LiveRoom.Packet(sequence: sequence, epoch: epoch, audio: Data(count: 960)).data {
            feed.yield(data)
        }
    }
}

private final class FakeLink: RoomLink, @unchecked Sendable {
    let socket = FakeSocket()
    private let state = OSAllocatedUnfairLock(initialState: (
        status: "ready",
        muted: false,
        epoch: UInt64(1),
        capture: UInt64(0)
    ))
    let reply = AsyncStream<Bool>.makeStream()
    var heldAction: String?
    private let controls = OSAllocatedUnfairLock(initialState: [String]())

    var asked: [String] {
        controls.withLock { $0 }
    }

    /// What the server will answer to a status from now on.
    func answers(muted: Bool, epoch: UInt64 = 1, capture: UInt64 = 0) {
        state.withLock { ($0.muted, $0.epoch, $0.capture) = (muted, epoch, capture) }
    }

    private func snapshot() throws -> LiveRoom.Snapshot {
        let now = state.withLock { $0 }
        let json = #"{"room":"r","generation":1,"state":"\#(now.status)","muted":\#(now.muted),"#
            + #""epoch":\#(now.epoch),"capture_epoch":\#(now.capture)}"#
        return try JSONDecoder().decode(LiveRoom.Snapshot.self, from: Data(json.utf8))
    }

    func open(session: String, attempt: String) async throws -> (RoomKey, LiveRoom.Snapshot) {
        try (RoomKey(session: session, room: "r", generation: 1, attempt: attempt), snapshot())
    }

    func status(_: RoomKey) async throws -> LiveRoom.Snapshot {
        try snapshot()
    }

    func control(_: RoomKey, _ action: String) async throws -> LiveRoom.Snapshot {
        controls.withLock { $0.append(action) }
        if action == heldAction {
            var replies = reply.stream.makeAsyncIterator()
            guard await replies.next() == true else { throw CancellationError() }
        }
        return try snapshot()
    }

    func end(_: RoomKey) async {}
    func socket(_: RoomKey) -> any RoomSocket {
        socket
    }
}

/// Lets what was scheduled happen: the pacer's 20 ms, a poll, a hop.
private func settle(_ milliseconds: Int = 120) async {
    try? await Task.sleep(for: .milliseconds(milliseconds))
}

@MainActor @Test func anOldStatusDoesNotOpenAMicrophoneThePersonShut() async {
    let (link, sound) = (FakeLink(), FakeSound())
    link.heldAction = "unmute"
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(20)) { true }
    await room.start()
    await settle()
    // joined and open: what the microphone hears goes out.
    sound.hear()
    await settle()
    #expect(link.socket.sends == 1)

    // the person mutes. the server, which has not heard yet, keeps
    // answering that the room is open, poll after poll.
    room.mute(true)
    link.answers(muted: false)
    await settle()
    // nothing is captured at the tap, and nothing forced past it is sent.
    sound.hear()
    sound.captured?(0, Data(count: 960))
    await settle()
    #expect(link.socket.sends == 1)
    #expect(sound.captureEpoch == nil)
    #expect(link.asked == ["mute"])

    // only the person's own unmute opens it again.
    room.mute(false)
    link.answers(muted: false, capture: 2)
    await settle()
    sound.hear()
    #expect(sound.captureEpoch == nil)
    link.reply.continuation.yield(true)
    await settle()
    sound.captured?(0, Data(count: 960))
    sound.hear()
    await settle()
    #expect(link.socket.epochs == [0, 2])
    room.end()
}

/// A quiet room polls on the main actor a few times a second: with the
/// diagnostics off, no answer is kept or compared for their notes.
@MainActor @Test(arguments: [false, true]) func pollsAreCountedOnlyForTheNotes(diagnosing: Bool) async {
    let link = FakeLink()
    let room = CodexRoom(
        link: link, session: "s", sound: FakeSound(), every: .milliseconds(20), diagnosing: diagnosing
    ) { true }
    await room.start()
    await settle()
    if diagnosing {
        #expect((room.traffic?.polls ?? 0) > 1)
    } else {
        #expect(room.traffic == nil)
    }
    room.end()
}

@MainActor @Test func afterACutInOldSoundIsNotPlayed() async {
    let (link, sound) = (FakeLink(), FakeSound())
    link.heldAction = "interrupt"
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(20)) { true }
    await room.start()
    await settle()
    link.socket.deliver(sequence: 1, epoch: 1)
    await settle()
    #expect(sound.played == 1)

    // the person cuts in; the server still sends what it had of the old
    // stretch, and still reports the old epoch.
    room.interrupt()
    link.socket.deliver(sequence: 2, epoch: 1)
    link.socket.deliver(sequence: 3, epoch: 1)
    await settle()
    #expect(sound.played == 1)
    #expect(link.asked == ["interrupt"])

    // what it says next, under a newer epoch, is played.
    link.answers(muted: false, epoch: 2)
    link.socket.deliver(sequence: 4, epoch: 2)
    await settle()
    #expect(sound.played == 1)
    link.answers(muted: false, epoch: 3)
    link.reply.continuation.yield(true)
    await settle()
    link.socket.deliver(sequence: 5, epoch: 2)
    link.socket.deliver(sequence: 6, epoch: 3)
    await settle()
    #expect(sound.played == 2)
    room.end()
}

@MainActor @Test func aLostInterruptReplyNeverReopensTheSpeaker() async {
    let (link, sound) = (FakeLink(), FakeSound())
    link.heldAction = "interrupt"
    let room = CodexRoom(link: link, session: "s", sound: sound, every: .milliseconds(20)) { true }
    var reason: String?
    room.ended = { reason = $0 }
    await room.start()
    await settle()
    room.interrupt()
    link.answers(muted: false, epoch: 2)
    link.socket.deliver(sequence: 1, epoch: 2)
    await settle()
    link.reply.continuation.yield(false)
    await settle()
    #expect(sound.played == 0)
    #expect(reason != nil)
}

@MainActor @Test func aRoomThatWasLeftBeforeItWasAdmittedNeverStartsItsSound() async {
    let (link, sound) = (FakeLink(), FakeSound())
    var reasons: [String?] = []
    // the question for the microphone is still open when the person leaves.
    let gate = AsyncStream<Bool>.makeStream()
    let room = CodexRoom(link: link, session: "s", sound: sound) {
        for await answer in gate.stream {
            return answer
        }
        return false
    }
    room.ended = { reasons.append($0) }
    // the server is never asked: no start of it can be in the journal,
    // and the next room's place there is not in doubt (#1422).
    var asked = 0
    room.asking = { asked += 1 }
    let starting = Task { await room.start() }
    await settle(30)
    room.end()
    gate.continuation.yield(true)
    await starting.value
    await settle()
    sound.hear()
    await settle()
    #expect(link.socket.sends == 0 && sound.played == 0)
    #expect(reasons == [nil] && asked == 0)
}

/// A room says it asks the server before it does: the phone counts it as
/// a room that may start, whatever it hears of it after (#1422).
@MainActor @Test func aRoomSaysItAsksTheServerFirst() async {
    let room = CodexRoom(link: FakeLink(), session: "s", sound: FakeSound(), every: .milliseconds(20)) { true }
    var told: [String] = []
    room.asking = { told.append("asking") }
    room.changed = { _, _ in
        if told.last != "admitted" {
            told.append("admitted")
        }
    }
    await room.start()
    room.end()
    await settle()
    #expect(told == ["asking", "admitted"])
}

/// Runs a room whose `ended` names the room itself, as a page's identity
/// check may, and ends it; gives what is left of it once all has settled.
@MainActor private func roomLeftBehind(allowed: Bool) async -> (room: CodexRoom?, ends: Int) {
    weak var left: CodexRoom?
    var ends = 0
    do {
        let room = CodexRoom(link: FakeLink(), session: "s", sound: FakeSound(), every: .milliseconds(20)) { allowed }
        left = room
        room.ended = { _ in
            ends += room.muted ? 0 : 1
        }
        await room.start()
        await settle()
        // a second end says nothing more.
        room.end()
        room.end()
    }
    // what was pending settles: the poll, the socket's reader, the end.
    await settle()
    return (left, ends)
}

@MainActor @Test func aRoomThatWasEndedIsLetGo() async {
    let after = await roomLeftBehind(allowed: true)
    #expect(after.room == nil)
    #expect(after.ends == 1)
}

@MainActor @Test func aRoomThatWasNotAdmittedIsLetGo() async {
    // the microphone is refused: the room ends itself, with a reason.
    let after = await roomLeftBehind(allowed: false)
    #expect(after.room == nil)
    #expect(after.ends == 1)
}
