@testable import ev
import EvKit
import Foundation
import os
import Testing

/// A room's server, microphone and speaker as stand-ins: they answer when
/// the test says, so an answer can arrive after what should have
/// overtaken it, and they count what was really captured and played.
private final class FakeSound: RoomSound, @unchecked Sendable {
    private let state = OSAllocatedUnfairLock(initialState: (muted: false, played: 0, flushed: 0, stopped: false))
    var captured: (@Sendable (Data) -> Void)?
    var failed: (@Sendable (String) -> Void)?
    var isSpeaking: Bool {
        false
    }

    var summary: String {
        ""
    }

    var muted: Bool {
        get { state.withLock { $0.muted } }
        set { state.withLock { $0.muted = newValue } }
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
        guard !muted else { return }
        captured?(Data(count: LiveRoom.samples * 2))
    }
}

private final class FakeSocket: RoomSocket, @unchecked Sendable {
    private let sent = OSAllocatedUnfairLock(initialState: 0)
    private let (stream, feed) = AsyncStream<Data>.makeStream()
    var closing: String {
        ""
    }

    var sends: Int {
        sent.withLock { $0 }
    }

    func send(_: Data, done: @escaping @Sendable (Bool) -> Void) {
        sent.withLock { $0 += 1 }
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
    private let state = OSAllocatedUnfairLock(initialState: (status: "ready", muted: false, epoch: UInt64(1)))
    private let controls = OSAllocatedUnfairLock(initialState: [String]())

    var asked: [String] {
        controls.withLock { $0 }
    }

    /// What the server will answer to a status from now on.
    func answers(muted: Bool, epoch: UInt64 = 1) {
        state.withLock { ($0.muted, $0.epoch) = (muted, epoch) }
    }

    private func snapshot() throws -> LiveRoom.Snapshot {
        let now = state.withLock { $0 }
        let json = #"{"room":"r","generation":1,"state":"\#(now.status)","muted":\#(now.muted),"epoch":\#(now.epoch)}"#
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
    sound.captured?(Data(count: 960))
    await settle()
    #expect(link.socket.sends == 1)
    #expect(sound.muted)
    #expect(link.asked == ["mute"])

    // only the person's own unmute opens it again.
    room.mute(false)
    await settle()
    sound.hear()
    await settle()
    #expect(link.socket.sends == 2)
    room.end()
}

@MainActor @Test func afterACutInOldSoundIsNotPlayed() async {
    let (link, sound) = (FakeLink(), FakeSound())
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
    #expect(sound.played == 2)
    room.end()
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
    let starting = Task { await room.start() }
    await settle(30)
    room.end()
    gate.continuation.yield(true)
    await starting.value
    await settle()
    sound.hear()
    await settle()
    #expect(link.socket.sends == 0 && sound.played == 0)
    #expect(reasons == [nil])
}
