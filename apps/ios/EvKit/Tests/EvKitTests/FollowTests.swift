@testable import EvKit
import Foundation
import os
import Testing

private let live = #"{"type":"live","live":{}}"#

private func record(_ seq: UInt64) -> String {
    #"{"seq":\#(seq),"type":"turn.start","turn_start":{"id":"t\#(seq)"}}"#
}

@Test func unicodeLineSeparatorsInsideAnEventDoNotSplitItsRecord() async {
    let text = "next\u{85}line\u{2028}new\u{2029}paragraph"
    let input = #"{"seq":2,"type":"input","input":{"text":"\#(text)"}}"#
    let body = Data("\(record(1))\r\n\r\n\(input)\n\(record(3))\r\n\(live)".utf8)
    let client = ServerStub.client { n, _ in
        guard n < 3 else { return ServerStub.Answer(status: 404) }
        return ServerStub.Answer(body: body)
    }
    var seqs: [UInt64] = []
    var receivedText: String?
    var caughtUp = false
    var disconnected = false
    for await element in client.follow("s") {
        if case .disconnected = element {
            disconnected = true
        }
        guard case let .event(event) = element else { continue }
        if case .live = event.payload {
            caughtUp = true
            break
        }
        seqs.append(event.seq)
        if case let .input(input) = event.payload {
            receivedText = input.text
        }
    }
    #expect(caughtUp)
    #expect(seqs == [1, 2, 3])
    #expect(receivedText == text)
    #expect(!disconnected)
}

/// Opens a session as a view does, from a launch that holds nothing in
/// memory: follows it until the replay is in. The server's first answer
/// is `lines` then `live`, after `arrived` ran. Gives the records
/// received and the cursor the server was asked from.
private func open(
    in dir: URL,
    answering lines: [UInt64],
    arrived: @escaping @Sendable () -> Void = {}
) async -> (seqs: [UInt64], after: String?) {
    let client = ServerStub.client(log: EventLog(directory: dir)) { n, _ in
        guard n == 0 else { return ServerStub.Answer() }
        arrived()
        return .lines(lines.map(record) + [live])
    }
    var seqs: [UInt64] = []
    for await element in client.follow("s") {
        if case let .events(kept) = element {
            seqs += kept.map(\.seq)
        }
        guard case let .event(e) = element else { continue }
        if case .live = e.payload {
            break
        }
        seqs.append(e.seq)
    }
    let asked = ServerStub.requests(of: client).first?.url
    let query = asked.flatMap { URLComponents(url: $0, resolvingAgainstBaseURL: false) }?.queryItems
    return (seqs, query?.first { $0.name == "after" }?.value)
}

/// A kept log deleted between a follower's read of it and the follower's
/// next records: the next open asks the server for the whole journal,
/// not for what follows the records the follower added (#1379).
@Test func aLogDeletedUnderAFollowerIsAskedForFromItsStart() async {
    let dir = FileManager.default.temporaryDirectory.appending(path: "follow-\(UUID().uuidString)")
    let first = await open(in: dir, answering: [1, 2])
    #expect(first.seqs == [1, 2] && first.after == "0")

    // the kept records are read, then their file goes, then 3 arrives.
    let second = await open(in: dir, answering: [3]) {
        for file in (try? FileManager.default.contentsOfDirectory(at: dir, includingPropertiesForKeys: nil)) ?? [] {
            try? FileManager.default.removeItem(at: file)
        }
    }
    #expect(second.seqs == [1, 2, 3])
    #expect(second.after == "2")

    let third = await open(in: dir, answering: [1, 2, 3])
    #expect(third.after == "0")
    #expect(third.seqs == [1, 2, 3])
    // and that open kept the journal from its start.
    let fourth = await open(in: dir, answering: [])
    #expect(fourth.seqs == [1, 2, 3] && fourth.after == "3")
}

/// The unreadable record and the valid line after it never reach the
/// cache. Reconnect asks after the accepted prefix and gets both records.
@Test func anUnreadableRecordLeavesTheBytesAndCursorAtTheLastGoodRecord() async throws {
    let dir = FileManager.default.temporaryDirectory.appending(path: "follow-\(UUID().uuidString)")
    defer { try? FileManager.default.removeItem(at: dir) }
    let log = EventLog(directory: dir)
    let key = try EventLog.key(base: #require(URL(string: "http://stub.test")), session: "s")
    let file = dir.appending(path: key + ".ndjson")
    let prefix = ["  " + record(1), record(2)]
    let suffix = [record(3), record(4)]
    let prefixBytes = Data((prefix.joined(separator: "\n") + "\n").utf8)

    let client = ServerStub.client(log: log, pause: { _ in }, script: { n, _ in
        switch n {
        case 0:
            return .lines(prefix + [#"{"seq":3,"type":"#, stale(4), live])
        case 1:
            #expect((try? Data(contentsOf: file)) == prefixBytes)
            #expect(log.kept(key).cursor == 2)
            return .lines(suffix + [live])
        default:
            return ServerStub.Answer(status: 404)
        }
    })

    var turns: [String] = []
    for await element in client.follow("s") {
        guard case let .event(event) = element else { continue }
        if case .live = event.payload {
            break
        }
        if case let .turnStart(turn) = event.payload {
            turns.append(turn.id)
        }
    }
    let after = ServerStub.requests(of: client).prefix(2).compactMap { request in
        request.url.flatMap { URLComponents(url: $0, resolvingAgainstBaseURL: false) }?
            .queryItems?.first { $0.name == "after" }?.value
    }
    #expect(after == ["0", "2"])
    #expect(turns == ["t1", "t2", "t3", "t4"])
    #expect(try Data(contentsOf: file) == Data(((prefix + suffix).joined(separator: "\n") + "\n").utf8))
}

/// A record of the journal as it was before it started over.
private func stale(_ seq: UInt64) -> String {
    #"{"seq":\#(seq),"type":"turn.start","turn_start":{"id":"old\#(seq)"}}"#
}

/// A view that comes back holding records `1 ... view` of a journal that
/// has since started over, from a kept log of `1 ... disk` of it. The
/// server answers as ev's does: the records after the cursor asked from,
/// then `live`, or 409 when the cursor is past its end; its journal is
/// `journal[n]` long at the n-th connection. Folds what the follower
/// gives as a view does, through three connections.
private func reopen(view: UInt64, disk: UInt64, journal: [UInt64]) async throws -> Reopened {
    let dir = FileManager.default.temporaryDirectory.appending(path: "follow-\(UUID().uuidString)")
    let kept = EventLog(directory: dir)
    let lines = disk == 0 ? [] : (1 ... disk).map { ($0, Data(stale($0).utf8)) }
    let key = try EventLog.key(base: #require(URL(string: "http://stub.test")), session: "s")
    kept.keep(key, lines, in: kept.kept(key).generation, lineage: "fixture-life")
    let client = ServerStub.client(log: EventLog(directory: dir)) { n, request in
        let query = request.url.flatMap { URLComponents(url: $0, resolvingAgainstBaseURL: false) }?.queryItems
        let after = query?.first { $0.name == "after" }?.value.flatMap { UInt64($0) } ?? 0
        let end = journal[min(n, journal.count - 1)]
        guard after <= end else {
            return ServerStub.Answer(status: 409, body: Data(#"{"error":"shorter","code":"cursor"}"#.utf8))
        }
        return .lines((after + 1 ..< end + 1).map(record) + [live])
    }
    var transcript = Transcript()
    for seq in 1 ... view {
        try transcript.apply(JSONDecoder().decode(Event.self, from: Data(stale(seq).utf8)))
    }
    let connections = 3
    var (connected, resets) = (0, 0)
    following: for await element in client.follow("s", after: transcript.cursor, lineage: "fixture-life") {
        switch element {
        case .connected: connected += 1
        case .reset: (transcript, resets) = (Transcript(), resets + 1)
        case let .events(kept): kept.forEach { transcript.apply($0) }
        case let .event(e):
            transcript.apply(e)
            if case .live = e.payload, connected >= connections {
                break following
            }
        default: break
        }
    }
    // the stub closes each reply, so a reconnect may already have been
    // sent before the consumer leaves the third replay.
    let asked = ServerStub.requests(of: client).prefix(connections).compactMap { request in
        request.url.flatMap { URLComponents(url: $0, resolvingAgainstBaseURL: false) }?
            .queryItems?.first { $0.name == "after" }?.value
    }
    let turns = EventLog(directory: dir).kept(key).events.compactMap { e -> String? in
        guard case let .turnStart(start) = e.payload else { return nil }
        return start.id
    }
    return Reopened(transcript: transcript, asked: asked, resets: resets, kept: turns)
}

/// What a view that came back holds, the cursors it asked the server
/// from, how many times it started over, and the turns the kept log
/// then starts.
private struct Reopened {
    var transcript: Transcript
    var asked: [String]
    var resets: Int
    var kept: [String]
}

/// The view holds 1 to 5, the kept log 1 and 2, and the server's journal
/// started over and is 4 long. Asking from 2 succeeds, but its replay
/// ends behind the view: the view holds records the journal does not.
/// It starts over from the server's replay, and takes the journal's
/// next record 5 when it comes (#1422).
@Test func aReplayThatEndsBehindTheViewStartsTheViewOver() async throws {
    let reopened = try await reopen(view: 5, disk: 2, journal: [4, 4, 5])
    #expect(reopened.resets == 1)
    #expect(reopened.asked == ["2", "0", "4"])
    #expect(reopened.transcript.cursor == 5 && reopened.transcript.runningTurn == "t5")
    // the kept log, read from the old journal, starts over with the view.
    #expect(reopened.kept == (1 ... 5).map { "t\($0)" })
}

/// The same, with the kept log gone: the view holds 1 to 100, the
/// journal is 60 long. The view ends at 60 and takes 61.
@Test func aReplayFromNothingKeptThatEndsBehindTheViewStartsItOver() async throws {
    let reopened = try await reopen(view: 100, disk: 0, journal: [60, 60, 61])
    #expect(reopened.resets == 1)
    #expect(reopened.asked == ["0", "0", "60"])
    #expect(reopened.transcript.cursor == 61 && reopened.transcript.runningTurn == "t61")
    #expect(reopened.kept == (1 ... 61).map { "t\($0)" })
}

/// The control: the journal holds all the view does and more. The view
/// is kept, and takes 6 and 7 as they come.
@Test func aReplayThatReachesTheViewKeepsIt() async throws {
    let reopened = try await reopen(view: 5, disk: 2, journal: [6, 6, 7])
    #expect(reopened.resets == 0)
    #expect(reopened.asked == ["2", "6", "6"])
    #expect(reopened.transcript.cursor == 7 && reopened.transcript.runningTurn == "t7")
    #expect(reopened.kept == ["old1", "old2"] + (3 ... 7).map { "t\($0)" })
}

/// Followers A and B of one session asked from a cursor the journal no
/// longer has, against the same kept log. B's error comes first: B
/// starts the log over and keeps record 1 of the new journal. A's error
/// comes after: A starts its own view over, and the log B started keeps
/// record 1, read anew with the server held (#1422).
@Test func aLateCursorErrorDoesNotEraseAnotherFollowersLog() async throws {
    let dir = FileManager.default.temporaryDirectory.appending(path: "follow-\(UUID().uuidString)")
    let log = EventLog(directory: dir)
    let key = try EventLog.key(base: #require(URL(string: "http://stub.test")), session: "s")
    log.keep(key, [1, 2].map { ($0, Data(stale($0).utf8)) }, in: log.kept(key).generation, lineage: "fixture-life")
    let shorter = ServerStub.Answer(status: 409, body: Data(#"{"error":"shorter","code":"cursor"}"#.utf8))
    let a = ServerStub.client(log: log) { n, _ in
        guard n == 0 else { return ServerStub.Answer() }
        // B, which read the same kept log, had its answer first.
        let asked = log.kept(key, after: 2).generation
        if let started = log.forget(key, from: asked) {
            log.keep(key, [(1, Data(record(1).utf8))], in: started, lineage: "fixture-life")
        }
        return shorter
    }
    var resets = 0
    for await element in a.follow("s", after: 2, lineage: "fixture-life") {
        if case .reset = element {
            resets += 1
        }
        if case .disconnected = element, resets > 0 {
            break
        }
    }
    #expect(resets == 1)
    let reopened = EventLog(directory: dir).kept(key)
    #expect(reopened.cursor == 1)
}

/// What the kept log gives goes to the view in slices, in order, each
/// waiting for room in the bounded handoff: a long log is never queued
/// whole for a busy reader. The reader folds each in slices of its own,
/// with its actor free between them (#1422, #1903).
@Test func keptRecordsAreHandedOverInBoundedSlices() async throws {
    let dir = FileManager.default.temporaryDirectory.appending(path: "follow-\(UUID().uuidString)")
    let kept = EventLog(directory: dir)
    let key = try EventLog.key(base: #require(URL(string: "http://stub.test")), session: "s")
    kept.keep(
        key,
        (1 ... 5000).map { ($0, Data(record($0).utf8)) },
        in: kept.kept(key).generation,
        lineage: "fixture-life"
    )
    let client = ServerStub.client(log: EventLog(directory: dir)) { _, _ in .lines([live]) }
    let handoff = Handoff()
    var handoffs: [[UInt64]] = []
    var names: [String?] = []
    var others = 0
    for await element in client.follow("s", after: 0, lineage: nil, handoff: handoff) {
        if case .connected = element {
            break
        }
        if case let .events(kept) = element {
            handoffs.append(kept.map(\.seq))
        } else if case let .named(lineage) = element {
            names.append(lineage)
        } else {
            others += 1
        }
    }
    #expect(others == 0)
    #expect(names == ["fixture-life"])
    #expect(handoffs.allSatisfy { $0.count <= EvClient.keptSlice })
    #expect(handoffs.flatMap(\.self) == Array(1 ... 5000))
    #expect(handoff.held.peakRecords <= handoff.limits.records)
}

/// A server or proxy that answers 200 and closes at once, again and
/// again, is waited on longer each time, to the cap; a stream that
/// catches up makes the next interruption a short one again (#1416).
@Test func anEmptyStreamDoesNotResetTheWait() async {
    let waits = OSAllocatedUnfairLock(initialState: [ClosedRange<Double>]())
    // six empty answers, then a stream that catches up and ends, then
    // empty answers again.
    let client = ServerStub.client(pause: { range in
        waits.withLock { $0.append(range) }
        await Task.yield()
    }, script: { n, _ in
        n == 6 ? .lines([record(1), live]) : ServerStub.Answer()
    })
    var connected = 0
    for await element in client.follow("s") {
        if case .connected = element {
            connected += 1
        }
        if waits.withLock(\.count) >= 9 {
            break
        }
    }
    let seen = waits.withLock { Array($0.prefix(9)) }
    #expect(seen == [
        0.2 ... 0.4, 0.4 ... 0.8, 0.8 ... 1.6, 1.6 ... 3.2, 2.5 ... 5, 2.5 ... 5,
        // the stream caught up, and was then lost.
        0.2 ... 0.4, 0.4 ... 0.8, 0.8 ... 1.6,
    ])
    // each open stream is still announced, for whoever shows the state.
    #expect(connected >= 9)
}
