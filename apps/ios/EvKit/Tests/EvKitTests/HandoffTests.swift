@testable import EvKit
import Foundation
import os
import Testing

private let live = #"{"type":"live","live":{}}"#

/// A record of about `size` bytes, as an input with long text.
private func big(_ seq: UInt64, size: Int = 4096) -> String {
    #"{"seq":\#(seq),"type":"input","input":{"id":"i\#(seq)","text":"\#(String(repeating: "x", count: size))"}}"#
}

private func scratch() -> URL {
    FileManager.default.temporaryDirectory.appending(path: "handoff-\(UUID().uuidString)")
}

/// The bytes of every kept log in `dir`.
private func keptBytes(_ dir: URL) -> Int {
    let files = (try? FileManager.default.contentsOfDirectory(at: dir, includingPropertiesForKeys: [.fileSizeKey])) ??
        []
    return files.filter { $0.pathExtension == "ndjson" }
        .compactMap { try? $0.resourceValues(forKeys: [.fileSizeKey]).fileSize }.reduce(0, +)
}

/// A reader that holds still mid-replay holds the follower back: a
/// replay of 2,000 records of 4 KiB is not read ahead into memory, nor
/// kept on disk, past a bounded handoff. Once the reader goes on, it
/// gets every record in order and the live marker (#1903).
@Test func aPausedReaderHoldsTheReplayBack() async throws {
    let dir = scratch()
    defer { try? FileManager.default.removeItem(at: dir) }
    let count: UInt64 = 2000
    let client = ServerStub.client(log: EventLog(directory: dir)) { n, _ in
        n == 0 ? .lines((1 ... count).map { big($0) } + [live]) : ServerStub.Answer()
    }
    var seqs: [UInt64] = []
    var paused = false
    var keptWhilePaused = 0
    for await element in client.follow("s") {
        guard case let .event(e) = element else { continue }
        if case .live = e.payload {
            break
        }
        seqs.append(e.seq)
        if !paused {
            paused = true
            // the reader is busy: the follower has all the time it needs
            // to read the rest of the answer.
            try await Task.sleep(for: .milliseconds(500))
            keptWhilePaused = keptBytes(dir)
        }
    }
    #expect(keptWhilePaused < 1 << 20, "read ahead: \(keptWhilePaused) bytes kept")
    #expect(seqs == Array(1 ... count))
}

/// A long kept log is read as lines, checked but not decoded: the
/// follower decodes it a slice at a time, each after the reader made
/// room, so it is never held whole as events (#1903).
@Test func aKeptLogIsDecodedASliceAtATime() async throws {
    let dir = scratch()
    defer { try? FileManager.default.removeItem(at: dir) }
    let log = EventLog(directory: dir)
    let key = try EventLog.key(base: #require(URL(string: "http://stub.test")), session: "s")
    log.keep(
        key,
        (1 ... 5000).map { ($0, Data(big($0, size: 64).utf8)) },
        in: log.kept(key).generation,
        lineage: "fixture-life"
    )
    let read = EventLog(directory: dir).kept(key)
    #expect(read.count == 5000 && read.cursor == 5000)
    #expect(read.lines.allSatisfy { $0.count <= EvClient.keptSlice }, "read whole, not in slices")
    #expect(read.lines.first?.events(0 ..< 2).map(\.seq) == [1, 2])

    let client = ServerStub.client(log: EventLog(directory: dir)) { _, _ in .lines([live]) }
    var slices: [[UInt64]] = []
    for await element in client.follow("s") {
        if case let .events(events) = element {
            slices.append(events.map(\.seq))
        }
        if case .connected = element {
            break
        }
    }
    #expect(slices.count == 5000 / EvClient.keptSlice + 1)
    #expect(slices.flatMap(\.self) == Array(1 ... 5000))
}

/// A stopped reader holds the disk read back too (#1903): of a kept log
/// of 5,000 or 20,000 records of mixed sizes, only a bounded slice is
/// read ahead while the reader holds still, and each slice is charged
/// its bytes in the handoff. Resumed, the reader gets every record, in
/// order, then the stream connects.
@Test(arguments: [5000, 20000])
func aStoppedReaderHoldsTheDiskReadBack(count: Int) async throws {
    let dir = scratch()
    defer { try? FileManager.default.removeItem(at: dir) }
    let seed = EventLog(directory: dir)
    let key = try EventLog.key(base: #require(URL(string: "http://stub.test")), session: "s")
    let sizes = [40, 400, 4096]
    let lines = (1 ... UInt64(count)).map { ($0, Data(big($0, size: sizes[Int($0) % 3]).utf8)) }
    seed.keep(key, lines, in: seed.kept(key).generation, lineage: "fixture-life")

    let checked = OSAllocatedUnfairLock(initialState: 0)
    let log = EventLog(directory: dir, limit: 256 << 20, pruneEvery: 8 << 20, checked: checked) { work in
        Task.detached(priority: .utility) { work() }
    }
    let client = ServerStub.client(log: log) { _, _ in .lines([live]) }
    let handoff = Handoff()
    var seqs: [UInt64] = []
    var checkedWhileStopped = 0
    for await element in client.follow("s", after: 0, lineage: nil, handoff: handoff) {
        if case let .events(events) = element {
            if seqs.isEmpty {
                try await Task.sleep(for: .milliseconds(300))
                checkedWhileStopped = checked.withLock(\.self)
            }
            seqs += events.map(\.seq)
        }
        if case .connected = element {
            break
        }
    }
    // the slice taken, the one waiting in the handoff, and the one its
    // producer read before it waited.
    #expect(checkedWhileStopped > 0, "the observer saw no lines")
    #expect(checkedWhileStopped <= 4 * EvClient.keptSlice, "read ahead: \(checkedWhileStopped) lines")
    #expect(handoff.held.peakBytes > 0, "disk slices charged no bytes")
    #expect(handoff.held.peakBytes <= handoff.limits.bytes + 4096 + 200)
    #expect(seqs == Array(1 ... UInt64(count)))
    #expect(checked.withLock(\.self) == count, "the observer did not see the complete read")
}

/// [dot]'s case on #1941: kept seq 2 is `{"seq":2,"type":17}`, which
/// passes the seq check but is no event, and a long valid suffix
/// follows. The log is cut back at seq 2, the server is asked after 1,
/// and its good copies are kept: the file then holds the server's 1 to
/// n, and a cold open hands all of them over from disk, asking only
/// after n.
@Test func aKeptLineThatIsNoEventIsCutAndRepaired() async throws {
    let dir = scratch()
    defer { try? FileManager.default.removeItem(at: dir) }
    let key = try EventLog.key(base: #require(URL(string: "http://stub.test")), session: "s")
    let count: UInt64 = 600
    let good = (1 ... count).map { big($0, size: 300) }
    let seed = EventLog(directory: dir)
    var kept = good.enumerated().map { (UInt64($0 + 1), Data($1.utf8)) }
    kept[1].1 = Data(#"{"seq":2,"type":17}"#.utf8)
    seed.keep(key, kept, in: seed.kept(key).generation, lineage: "fixture-life")

    func open() async -> (seqs: [UInt64], asked: [String]) {
        let client = ServerStub.client(log: EventLog(directory: dir)) { _, request in
            let after = request.url.flatMap { URLComponents(url: $0, resolvingAgainstBaseURL: false) }?
                .queryItems?.first { $0.name == "after" }?.value.flatMap { Int($0) } ?? 0
            return .lines(Array(good[after...]) + [live])
        }
        var seqs: [UInt64] = []
        for await element in client.follow("s") {
            if case let .events(events) = element {
                seqs += events.map(\.seq)
            }
            if case let .event(e) = element {
                if case .live = e.payload {
                    break
                }
                seqs.append(e.seq)
            }
        }
        let asked = ServerStub.requests(of: client).compactMap { request in
            request.url.flatMap { URLComponents(url: $0, resolvingAgainstBaseURL: false) }?
                .queryItems?.first { $0.name == "after" }?.value
        }
        return (seqs, asked)
    }

    let repaired = await open()
    #expect(repaired.seqs == Array(1 ... count))
    #expect(repaired.asked.first == "1")
    let file = dir.appending(path: key + ".ndjson")
    #expect(try Data(contentsOf: file) == Data((good.joined(separator: "\n") + "\n").utf8), "not repaired on disk")
    let cold = await open()
    #expect(cold.seqs == Array(1 ... count))
    #expect(cold.asked.first == "\(count)", "the repaired suffix was fetched again")
}

/// A kept line that is valid JSON with the next seq, but no record this
/// app can decode: the records before it are handed over, and the
/// server is asked from the last of them, not from the end of the file.
@Test func aKeptLineThatDoesNotDecodeEndsTheHandover() async throws {
    let dir = scratch()
    defer { try? FileManager.default.removeItem(at: dir) }
    let log = EventLog(directory: dir)
    let key = try EventLog.key(base: #require(URL(string: "http://stub.test")), session: "s")
    let lines = [big(1, size: 8), big(2, size: 8), #"{"seq":3}"#, big(4, size: 8)]
    log.keep(
        key,
        lines.enumerated().map { (UInt64($0 + 1), Data($1.utf8)) },
        in: log.kept(key).generation,
        lineage: "fixture-life"
    )
    let client = ServerStub.client(log: EventLog(directory: dir)) { _, _ in .lines([live]) }
    var kept: [UInt64] = []
    for await element in client.follow("s") {
        if case let .events(events) = element {
            kept += events.map(\.seq)
        }
        if case .connected = element {
            break
        }
    }
    let asked = ServerStub.requests(of: client).first?.url
        .flatMap { URLComponents(url: $0, resolvingAgainstBaseURL: false) }?.queryItems?
        .first { $0.name == "after" }?.value
    #expect(kept == [1, 2])
    #expect(asked == "2")
}

/// The mixed replay of the issue: every thousand records end with six of
/// 96 KiB, the rest are 400 B or 4 KiB, and one record is larger than
/// the whole byte budget. With the reader taking one element per turn,
/// what waits in the handoff stays under its record and byte limits; the
/// oversized record goes alone. Every record arrives, in order (#1903).
@Test func theHandoffStaysBoundedInRecordsAndBytes() async {
    let count: UInt64 = 5000
    let oversized: UInt64 = 2500
    func line(_ seq: UInt64) -> String {
        if seq == oversized {
            return big(seq, size: 400 << 10)
        }
        if seq % 1000 >= 994 || seq % 1000 == 0 {
            return big(seq, size: 96 << 10)
        }
        return big(seq, size: seq.isMultiple(of: 2) ? 400 : 4096)
    }
    let client = ServerStub.client { n, _ in
        n == 0 ? .lines((1 ... count).map(line) + [live]) : ServerStub.Answer()
    }
    let handoff = Handoff()
    var seqs: [UInt64] = []
    for await element in client.follow("s", after: 0, lineage: nil, handoff: handoff) {
        guard case let .event(e) = element else { continue }
        if case .live = e.payload {
            break
        }
        seqs.append(e.seq)
        await Task.yield()
    }
    let held = handoff.held
    #expect(seqs == Array(1 ... count))
    #expect(held.peakRecords <= handoff.limits.records)
    // the oversized record exceeds the budget, so it went alone.
    #expect(held.peakBytes <= max(handoff.limits.bytes, line(oversized).utf8.count))
    #expect(held.peakBytes > 0)
}

/// A reader that leaves mid-replay, holding records the follower decoded
/// but it never took, and a new follower from what it folded: the folded
/// sequence is the same as one uninterrupted follow, with no record lost
/// or folded twice. The first follower stops once its reader is gone
/// (#1903).
@Test func aFollowerLeftMidReplayResumesFromWhatWasFolded() async {
    let count: UInt64 = 3000
    let lines = (1 ... count).map { big($0, size: 1024) } + [live]
    let first = ServerStub.client { _, _ in .lines(lines) }
    var transcript = Transcript()
    var folded: [UInt64] = []
    var lineage: String?
    for await element in first.follow("s") {
        if case let .named(named) = element {
            lineage = named
        }
        guard case let .event(e) = element else { continue }
        transcript.apply(e)
        folded.append(e.seq)
        if folded.count == 700 {
            break
        }
    }
    let asked = ServerStub.requests(of: first).count
    for _ in 0 ..< 200 {
        await Task.yield()
    }
    #expect(ServerStub.requests(of: first).count == asked, "the first follower stopped")

    let second = ServerStub.client { _, request in
        let query = request.url.flatMap { URLComponents(url: $0, resolvingAgainstBaseURL: false) }?.queryItems
        let after = query?.first { $0.name == "after" }?.value.flatMap { Int($0) } ?? 0
        return .lines(Array(lines[after...]))
    }
    for await element in second.follow("s", after: transcript.cursor, lineage: lineage) {
        guard case let .event(e) = element else { continue }
        if case .live = e.payload {
            break
        }
        transcript.apply(e)
        folded.append(e.seq)
    }
    #expect(folded == Array(1 ... count))
    #expect(transcript.cursor == count)
}
