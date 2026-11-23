@testable import EvKit
import Foundation
import os
import Testing

private let live = #"{"type":"live","live":{}}"#

private func record(_ seq: UInt64) -> String {
    #"{"seq":\#(seq),"type":"turn.start","turn_start":{"id":"t\#(seq)"}}"#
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
