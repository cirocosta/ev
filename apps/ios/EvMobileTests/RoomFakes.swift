@testable import ev
import EvKit
import Foundation
import os
import Testing

/// A room's server, microphone and speaker as stand-ins: they answer when
/// the test says, so an answer can arrive after what should have
/// overtaken it, and they count what was really captured and played.
final class FakeSound: RoomSound, @unchecked Sendable {
    private let state = OSAllocatedUnfairLock(initialState: (
        epoch: UInt64?.none,
        played: 0,
        flushed: 0,
        available: true
    ))
    var captured: (@Sendable (UInt64, Data) -> Void)?
    var failed: (@Sendable (String) -> Void)?
    var interrupted: (@Sendable () -> Void)?
    /// Runs once, right after the next read of `isAvailable`: what
    /// happens between a poll's read and its write.
    var afterAvailabilityRead: (() -> Void)?
    var isAvailable: Bool {
        let available = state.withLock { $0.available }
        if let after = afterAvailabilityRead {
            afterAvailabilityRead = nil
            after()
        }
        return available
    }

    /// Whether what the room said is still playing out.
    var speaking = false
    var isSpeaking: Bool {
        speaking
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
    func stop() {}

    func play(_: Data) {
        state.withLock { $0.played += 1 }
    }

    func flush() {
        state.withLock { $0.flushed += 1 }
    }

    /// The system takes the sound away, as `RoomAudio` does on an
    /// interruption: the tap shuts before the room is told, if it is.
    func interrupt(telling: Bool = true) {
        state.withLock {
            $0.available = false
            $0.epoch = nil
        }
        if telling {
            interrupted?()
        }
    }

    /// The microphone hears a packet's worth, as its tap would.
    func hear() {
        guard let captureEpoch else { return }
        captured?(captureEpoch, Data(count: LiveRoom.samples * 2))
    }
}

final class FakeSocket: RoomSocket, @unchecked Sendable {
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

    /// How often the room asked for the next packet: it asks again only
    /// once it has handled the one before, so `entered == n + 1` says the
    /// n-th packet was played or dropped.
    private let asked = OSAllocatedUnfairLock(initialState: 0)
    var entered: Int {
        asked.withLock { $0 }
    }

    func receive() async throws -> Data? {
        asked.withLock { $0 += 1 }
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

final class FakeLink: RoomLink, @unchecked Sendable {
    let socket = FakeSocket()
    private let state = OSAllocatedUnfairLock(initialState: (
        status: "ready",
        muted: false,
        epoch: UInt64(1),
        capture: UInt64(0),
        cause: String?.none,
        revision: UInt64(1),
        transcripts: [LiveRoom.Line]()
    ))
    /// A server that names its snapshot's revision and answers a status
    /// asked with the current one briefly (`voice-room-revision-v1`).
    var revises = false
    private let sinces = OSAllocatedUnfairLock(initialState: [UInt64?]())

    /// The revision each status was asked with, in order.
    var askedSince: [UInt64?] {
        sinces.withLock { $0 }
    }

    /// How many statuses were answered briefly.
    private(set) var briefs = 0
    let reply = AsyncStream<Bool>.makeStream()
    var heldAction: String?
    /// While set, an end waits for the test's word, which says whether
    /// the server let the room go; unset, it did at once.
    let heldEnd = AsyncStream<Bool>.makeStream()
    var holdsEnds = false
    /// While set, an open waits for the test's word after the server took it.
    let heldOpen = AsyncStream<Void>.makeStream()
    var holdsOpens = false
    private let counts = OSAllocatedUnfairLock(initialState: (opens: 0, ends: 0))
    private let attempts = OSAllocatedUnfairLock(initialState: [String]())
    /// What the next open throws, once: the server admitted the room and
    /// its answer was lost, or it refused.
    let openFailure = OSAllocatedUnfairLock<Error?>(initialState: nil)

    var openedAttempts: [String] {
        attempts.withLock { $0 }
    }

    var opened: Int {
        counts.withLock { $0.opens }
    }

    var ended: Int {
        counts.withLock { $0.ends }
    }

    private let controls = OSAllocatedUnfairLock(initialState: [String]())

    var asked: [String] {
        controls.withLock { $0 }
    }

    /// While set, a status is not answered: the network is gone.
    var failsStatus = false

    /// The server ends the room: a status says so from now on.
    func endsRoom() {
        state.withLock { ($0.status, $0.revision) = ("ended", $0.revision + 1) }
    }

    /// The room's media socket dropped, and the server says so.
    func dropsMedia() {
        state.withLock { ($0.status, $0.cause, $0.revision) = ("error", "media_lost", $0.revision + 1) }
    }

    /// While set, a status waits for the test's word.
    let heldStatus = AsyncStream<Void>.makeStream()
    var holdsStatus = false

    /// What the server will answer to a status from now on.
    func answers(muted: Bool, epoch: UInt64 = 1, capture: UInt64 = 0) {
        state.withLock {
            ($0.muted, $0.epoch, $0.capture, $0.revision) = (muted, epoch, capture, $0.revision + 1)
        }
    }

    func captions(_ lines: [LiveRoom.Line]) {
        state.withLock { ($0.transcripts, $0.revision) = (lines, $0.revision + 1) }
    }

    private func snapshot() throws -> LiveRoom.Snapshot {
        let now = state.withLock { $0 }
        let json = #"{"room":"r","generation":1,"state":"\#(now.status)","muted":\#(now.muted),"#
            + #""epoch":\#(now.epoch),"capture_epoch":\#(now.capture),"#
            + (now.cause.map { #""cause":"\#($0)","# } ?? "")
            + (revises ? #""revision":\#(now.revision),"# : "") + #""transcripts":[]}"#
        var snapshot = try JSONDecoder().decode(LiveRoom.Snapshot.self, from: Data(json.utf8))
        snapshot.transcripts = now.transcripts
        return snapshot
    }

    func open(session: String, attempt: String) async throws -> (RoomKey, LiveRoom.Snapshot) {
        counts.withLock { $0.opens += 1 }
        attempts.withLock { $0.append(attempt) }
        if let lost = openFailure.withLock({ failure in defer { failure = nil }; return failure }) {
            throw lost
        }
        if holdsOpens {
            var go = heldOpen.stream.makeAsyncIterator()
            guard await go.next() != nil else { throw URLError(.networkConnectionLost) }
        }
        return try (RoomKey(session: session, room: "r", generation: 1, attempt: attempt), snapshot())
    }

    /// How many status requests the room began: it begins the next only
    /// after it adopted the answer before.
    private let polls = OSAllocatedUnfairLock(initialState: 0)
    var polled: Int {
        polls.withLock { $0 }
    }

    func status(_: RoomKey, kept: LiveRoom.Snapshot?) async throws -> LiveRoom.Snapshot {
        polls.withLock { $0 += 1 }
        sinces.withLock { $0.append(kept?.revision) }
        if failsStatus {
            throw URLError(.notConnectedToInternet)
        }
        // the answer is the server's as it stood when asked: a held one
        // arrives as it was.
        let brief = revises && kept != nil && kept?.revision == state.withLock { $0.revision }
        let answer = try brief ? kept : snapshot()
        if holdsStatus {
            var go = heldStatus.stream.makeAsyncIterator()
            _ = await go.next()
        }
        if brief {
            briefs += 1
        }
        return try answer ?? snapshot()
    }

    func control(_: RoomKey, _ action: String) async throws -> LiveRoom.Snapshot {
        controls.withLock { $0.append(action) }
        if action == heldAction {
            var replies = reply.stream.makeAsyncIterator()
            guard await replies.next() == true else { throw CancellationError() }
        }
        return try snapshot()
    }

    func end(_: RoomKey) async -> Bool {
        counts.withLock { $0.ends += 1 }
        guard holdsEnds else { return true }
        var answers = heldEnd.stream.makeAsyncIterator()
        return await answers.next() ?? false
    }

    /// What a release by attempt answers: true, released; false, not
    /// confirmed; nil, a server that cannot.
    let releaseAnswer = OSAllocatedUnfairLock<Bool?>(initialState: nil)
    private let releases = OSAllocatedUnfairLock(initialState: [String]())

    var releasedAttempts: [String] {
        releases.withLock { $0 }
    }

    /// While set, a release by attempt waits for the test's answer.
    let heldRelease = AsyncStream<Bool>.makeStream()
    var holdsReleases = false

    func release(session _: String, attempt: String) async -> Bool? {
        if holdsReleases {
            releases.withLock { $0.append(attempt) }
            var answers = heldRelease.stream.makeAsyncIterator()
            return await answers.next() ?? false
        }
        let answer = releaseAnswer.withLock { $0 }
        if answer != nil {
            releases.withLock { $0.append(attempt) }
        }
        return answer
    }

    func socket(_: RoomKey) -> any RoomSocket {
        socket
    }
}

/// Waits until `done` holds, for at most two seconds by the clock: a
/// transition the test can see, not a guess at how long one takes. Fails
/// the test when it never holds; stops at once when the test is cancelled.
@MainActor
func until(_ what: String, _ done: () -> Bool, sourceLocation: SourceLocation = #_sourceLocation) async {
    let deadline = ContinuousClock.now + .seconds(2)
    while !done(), ContinuousClock.now < deadline {
        do {
            try await Task.sleep(for: .milliseconds(1))
        } catch {
            break
        }
    }
    #expect(done(), "never: \(what)", sourceLocation: sourceLocation)
}

/// Lets what was scheduled happen: the pacer's 20 ms, a poll, a hop.
func settle(_ milliseconds: Int = 120) async {
    try? await Task.sleep(for: .milliseconds(milliseconds))
}
