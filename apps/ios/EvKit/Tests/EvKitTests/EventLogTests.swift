@testable import EvKit
import Foundation
import os
import Testing

private func scratch() -> URL {
    FileManager.default.temporaryDirectory.appending(path: "event-log-\(UUID().uuidString)")
}

private func line(_ seq: UInt64, turn: String? = nil) -> (seq: UInt64, line: Data) {
    (seq, Data(#"{"seq":\#(seq),"type":"turn.start","turn_start":{"id":"\#(turn ?? "t\(seq)")"}}"#.utf8))
}

/// The turns the kept records start, to tell one log's records from
/// another's with the same seq.
private func turns(_ events: [Event]) -> [String] {
    events.compactMap {
        if case let .turnStart(start) = $0.payload {
            start.id
        } else {
            nil
        }
    }
}

private func deleteFiles(in dir: URL) throws {
    for file in try FileManager.default.contentsOfDirectory(at: dir, includingPropertiesForKeys: nil) {
        try FileManager.default.removeItem(at: file)
    }
}

@Test func aLogGivesBackWhatItWasGivenInOrder() {
    let dir = scratch()
    let log = EventLog(directory: dir)
    let read = log.kept("k")
    #expect(read.cursor == 0)
    log.keep("k", [line(1), line(2)], in: read.generation)
    log.keep("k", [line(3)], in: read.generation)
    // read by a later launch of the app, which holds nothing in memory.
    let later = EventLog(directory: dir).kept("k")
    #expect(later.events.map(\.seq) == [1, 2, 3])
    #expect(later.cursor == 3)
}

@Test func aRecordIsKeptOnceWhoeverSendsIt() {
    let log = EventLog(directory: scratch())
    let first = log.kept("k").generation
    log.keep("k", [line(1), line(2)], in: first)
    // a second follower of the same session, a little behind the first:
    // both add to the one file, whichever has the next record.
    let second = log.kept("k").generation
    log.keep("k", [line(2), line(3)], in: second)
    log.keep("k", [line(3), line(4)], in: first)
    #expect(log.kept("k").events.map(\.seq) == [1, 2, 3, 4])
}

@Test func nothingIsAddedToALogWhoseEndIsNotKnown() {
    let dir = scratch()
    EventLog(directory: dir).keep("k", [line(1)], in: 0)
    #expect(EventLog(directory: dir).kept("k").events.isEmpty)
}

@Test func aWriteCutShortIsCutAway() throws {
    let dir = scratch()
    let log = EventLog(directory: dir)
    log.keep("k", [line(1), line(2)], in: log.kept("k").generation)
    let file = try #require(FileManager.default.contentsOfDirectory(at: dir, includingPropertiesForKeys: nil).first)
    let handle = try FileHandle(forWritingTo: file)
    try handle.seekToEnd()
    try handle.write(contentsOf: Data(#"{"seq":3,"type":"tur"#.utf8))
    try handle.close()

    let again = EventLog(directory: dir)
    let read = again.kept("k")
    #expect(read.cursor == 2)
    // and the log goes on from there, whole.
    again.keep("k", [line(3)], in: read.generation)
    #expect(EventLog(directory: dir).kept("k").events.map(\.seq) == [1, 2, 3])
}

/// The view holds more than is on disk. An in-place overwrite kept the
/// file's length and inode: the last valid line still decides the cursor.
@Test func resumingAheadOfDiskRepairsASameLengthOverwrite() throws {
    let dir = scratch()
    defer { try? FileManager.default.removeItem(at: dir) }
    let log = EventLog(directory: dir)
    log.keep("k", [line(1), line(2)], in: log.kept("k").generation)
    let url = dir.appending(path: "k.ndjson")
    let handle = try FileHandle(forWritingTo: url)
    try handle.seek(toOffset: UInt64(line(1).line.count + 1))
    try handle.write(contentsOf: Data([0x21]))
    try handle.close()

    let resumed = log.kept("k", after: 3)
    #expect(resumed.events.isEmpty && resumed.cursor == 1)
    #expect(try Data(contentsOf: url) == line(1).line + [0x0A])
}

/// A file is the start of the journal or nothing: its first record is
/// seq 1 and each record is one after the last (#1379).
@Test func aLogIsOnlyEverTheStartOfTheJournal() throws {
    let dir = scratch()
    let log = EventLog(directory: dir)
    let read = log.kept("k")
    // a batch that does not start the log is not kept.
    log.keep("k", [line(7)], in: read.generation)
    #expect(log.kept("k").cursor == 0)
    // a record missing in the middle ends the batch before it.
    log.keep("k", [line(1), line(2), line(4)], in: read.generation)
    #expect(log.kept("k").events.map(\.seq) == [1, 2])
    log.keep("k", [line(3), line(4)], in: read.generation)
    #expect(log.kept("k").events.map(\.seq) == [1, 2, 3, 4])

    // a file left by an earlier build, holding only later records.
    let old = dir.appending(path: "old.ndjson")
    try Data([line(3), line(4)].flatMap { $0.line + [0x0A] }).write(to: old)
    #expect(log.kept("old").cursor == 0)
    #expect(EventLog(directory: dir).kept("old").events.isEmpty)
}

/// The file is deleted after a follower read it and before the follower
/// adds its next records: the file must not come back holding only those
/// (#1379).
@Test func aLogWhoseFileWasDeletedKeepsNoSuffix() throws {
    let dir = scratch()
    let log = EventLog(directory: dir)
    let follower = log.kept("k").generation
    log.keep("k", [line(1), line(2)], in: follower)
    try deleteFiles(in: dir)
    log.keep("k", [line(3), line(4)], in: follower)
    let later = EventLog(directory: dir).kept("k")
    #expect(later.events.isEmpty)
    #expect(later.cursor == 0)

    // the next to open the session starts the log over, whole; the
    // follower from before the deletion still adds nothing to it.
    let next = log.kept("k")
    #expect(next.cursor == 0)
    log.keep("k", [line(1), line(2)], in: next.generation)
    log.keep("k", [line(3), line(4), line(5)], in: follower)
    #expect(EventLog(directory: dir).kept("k").events.map(\.seq) == [1, 2])
}

/// The path names another file than the one read: one made by someone
/// else after the first was deleted. Nothing is added to it.
@Test func nothingIsAddedToAFileThatReplacedTheOneRead() throws {
    let dir = scratch()
    let log = EventLog(directory: dir)
    let follower = log.kept("k").generation
    log.keep("k", [line(1), line(2)], in: follower)
    try deleteFiles(in: dir)
    let other = EventLog(directory: dir)
    other.keep("k", [line(1, turn: "other")], in: other.kept("k").generation)
    log.keep("k", [line(3)], in: follower)
    let later = EventLog(directory: dir).kept("k")
    #expect(turns(later.events) == ["other"])
}

/// What a follower still held of a log that started over is not added
/// to the log that replaced it, though its seq would fit (#1379).
@Test func aForgottenLogStartsOver() {
    let dir = scratch()
    let log = EventLog(directory: dir)
    let old = log.kept("k").generation
    log.keep("k", [line(1), line(2)], in: old)
    #expect(log.kept("k").cursor == 2)
    let new = log.forget("k", from: old) ?? 0
    #expect(EventLog(directory: dir).kept("k").cursor == 0)
    // a batch of the old log, read before it started over.
    log.keep("k", [line(1, turn: "old"), line(2, turn: "old")], in: old)
    log.keep("k", [line(1, turn: "new")], in: new)
    log.keep("k", [line(2, turn: "old")], in: old)
    #expect(turns(EventLog(directory: dir).kept("k").events) == ["new"])
}

/// Followers A and B asked from an obsolete cursor, both against the
/// same kept log. B's error comes first: B starts the log over and keeps
/// record 1 of the new journal. A's error then comes late: it was about
/// the log B already replaced, and deletes nothing. Reopened, the log
/// still holds record 1, and A cannot add to it (#1422).
@Test func aLateCursorErrorKeepsTheLogAnotherStarted() {
    let dir = scratch()
    let log = EventLog(directory: dir)
    let asked = log.kept("k").generation
    log.keep("k", [line(1, turn: "old"), line(2, turn: "old")], in: asked)
    let b = log.forget("k", from: asked)
    #expect(b != nil)
    log.keep("k", [line(1, turn: "new")], in: b ?? 0)
    #expect(log.forget("k", from: asked) == nil)
    #expect(turns(EventLog(directory: dir).kept("k").events) == ["new"])
    // A replays its own view, and its records are not added.
    log.keep("k", [line(2, turn: "a")], in: asked)
    #expect(turns(EventLog(directory: dir).kept("k").events) == ["new"])
}

@Test func logsLongUnopenedAreDeleted() {
    let dir = scratch()
    let log = EventLog(directory: dir)
    log.keep("old", [line(1)], in: log.kept("old").generation)
    log.keep("new", [line(1)], in: log.kept("new").generation)
    log.prune(now: Date().addingTimeInterval(EventLog.unusedFor - 60))
    #expect(log.kept("old").cursor == 1)
    // `old` was just opened; a month on, both are long unopened.
    log.prune(now: Date().addingTimeInterval(EventLog.unusedFor + 60))
    #expect(log.kept("old").cursor == 0 && log.kept("new").cursor == 0)
}

/// A log deleted for room while its session is followed: the follower
/// keeps nothing more, rather than the records after the ones deleted.
@Test func aLogDeletedForRoomUnderAFollowerKeepsNoSuffix() {
    let dir = scratch()
    let log = EventLog(directory: dir)
    let follower = log.kept("k").generation
    log.keep("k", [line(1), line(2)], in: follower)
    log.prune(now: Date().addingTimeInterval(EventLog.unusedFor + 60))
    log.keep("k", [line(3)], in: follower)
    #expect(EventLog(directory: dir).kept("k").cursor == 0)
}

/// Looks for room, held until the test runs them.
private final class Looks: Sendable {
    private let queued = OSAllocatedUnfairLock(initialState: [@Sendable () -> Void]())

    var count: Int {
        queued.withLock(\.count)
    }

    func add(_ work: @escaping @Sendable () -> Void) {
        queued.withLock { $0.append(work) }
    }

    func run() {
        let all = queued.withLock { queued in
            defer { queued = [] }
            return queued
        }
        all.forEach { $0() }
    }
}

/// The limit holds within one launch: as logs grow past it, the one
/// opened longest ago goes, without waiting for the next launch. The
/// write that makes a look for room due does not wait for it: it is a
/// follower about to give its view `live`, and the look lists and sorts
/// every log of every session (#1422).
@Test func theLimitHoldsAsLogsGrow() {
    let dir = scratch()
    let size = line(1).line.count + 1
    let looks = Looks()
    let log = EventLog(directory: dir, limit: 5 * size, pruneEvery: size, background: looks.add)
    // the look at launch.
    #expect(looks.count == 1)
    looks.run()
    let old = log.kept("old").generation
    log.keep("old", [line(1), line(2)], in: old)
    let new = log.kept("new").generation
    log.keep("new", [line(1), line(2), line(3)], in: new)
    // two writes each made a look due: one is waiting, for both.
    #expect(looks.count == 1)
    looks.run()
    // five records in all: within the limit, and both are whole.
    #expect(log.kept("old").cursor == 2)
    _ = log.kept("new")
    log.keep("new", [line(4)], in: new)
    let files = { (try? FileManager.default.contentsOfDirectory(atPath: dir.path)) ?? [] }
    // the write is done, the look not yet begun.
    #expect(files().count == 2 && looks.count == 1)
    looks.run()
    #expect(files().count == 1)
    #expect(log.kept("new").events.map(\.seq) == [1, 2, 3, 4])
    // and the follower of the one that went adds no suffix to it.
    log.keep("old", [line(3)], in: old)
    #expect(EventLog(directory: dir).kept("old").cursor == 0)
}

/// Reads, which cut a file back to what they could read, and writes to
/// the same file do not cross: whatever the order, the file is the start
/// of the journal and holds every record the follower added.
@Test func readsAndWritesOfOneLogDoNotCross() async {
    let dir = scratch()
    let log = EventLog(directory: dir)
    let follower = log.kept("k").generation
    await withTaskGroup(of: Void.self) { group in
        group.addTask {
            for seq in 1 ... 400 {
                log.keep("k", [line(UInt64(seq))], in: follower)
            }
        }
        for _ in 0 ..< 4 {
            group.addTask {
                for _ in 0 ..< 100 {
                    let read = log.kept("k")
                    #expect(read.events.map(\.seq) == (0 ..< read.events.count).map { UInt64($0 + 1) })
                    #expect(read.cursor == UInt64(read.events.count))
                }
            }
        }
    }
    #expect(EventLog(directory: dir).kept("k").events.map(\.seq) == Array(1 ... 400))
}

/// A view that comes back holds its records already: the lines of a file
/// this launch read or wrote are passed over, not decoded to be thrown
/// away. A file not yet read, or changed since, is checked line by line
/// (#1409).
@Test func recordsAlreadyHeldAreNotDecodedAgain() throws {
    let dir = scratch()
    let log = EventLog(directory: dir)
    log.keep("k", (1 ... 5000).map { line($0) }, in: log.kept("k").generation)

    // nothing new since this launch read or wrote the file: not one of
    // its bytes is looked at, the end it held is the answer. it is still
    // opened now, the last to be deleted for room.
    let path = dir.appending(path: "k.ndjson").path
    try FileManager.default.setAttributes([.modificationDate: Date.distantPast], ofItemAtPath: path)
    let nothingNew = log.kept("k", after: 5000)
    #expect(nothingNew.decoded == 0 && nothingNew.passed == 0)
    #expect(nothingNew.events.isEmpty && nothingNew.cursor == 5000)
    let opened = try FileManager.default.attributesOfItem(atPath: path)[.modificationDate] as? Date
    #expect(try #require(opened).timeIntervalSinceNow > -60)
    let some = log.kept("k", after: 4900)
    #expect(some.decoded == 100 && some.passed > 0 && some.cursor == 5000)
    #expect(some.events.map(\.seq) == Array(4901 ... 5000))
    // the file is shorter than what the view holds: nothing to give, and
    // the server is asked from the file's end.
    let ahead = log.kept("k", after: 6000)
    #expect(ahead.events.isEmpty && ahead.cursor == 5000)

    // a launch that has not read the file checks all of it, once.
    let fresh = EventLog(directory: dir)
    let first = fresh.kept("k", after: 4900)
    #expect(first.decoded == 5000 && first.events.count == 100 && first.cursor == 5000)
    #expect(fresh.kept("k", after: 4900).decoded == 100)

    // a file that changed since is not taken on trust: a write cut short
    // is found and cut away, as on any read.
    let file = try #require(FileManager.default.contentsOfDirectory(at: dir, includingPropertiesForKeys: nil).first)
    let handle = try FileHandle(forWritingTo: file)
    try handle.seekToEnd()
    try handle.write(contentsOf: Data(#"{"seq":5001,"type":"tur"#.utf8))
    try handle.close()
    let changed = fresh.kept("k", after: 4900)
    #expect(changed.decoded == 5000 && changed.cursor == 5000 && changed.events.count == 100)
    #expect(try Data(contentsOf: file).last == 0x0A)
    #expect(fresh.kept("k", after: 5000).decoded == 0)
}

@Test func twoServersSessionsDoNotShareALog() throws {
    let a = try EventLog.key(base: #require(URL(string: "http://a:7448")), session: "s")
    let b = try EventLog.key(base: #require(URL(string: "http://b:7448")), session: "s")
    #expect(a == "d6cd01c941b32a9d7afd5788.e3b0c44298fc1c149afbf4c8.043a718774c572bd8a25adbe")
    #expect(a != b)
}

/// Forgetting a server waits for the logs being read, which can be a
/// long wait: it leaves the main actor while it does. A task queued on
/// the main actor before it runs before it is done (#1422).
@MainActor @Test func forgettingAServerLeavesTheMainActorFree() async throws {
    let log = EventLog(directory: scratch())
    let order = OSAllocatedUnfairLock(initialState: [String]())
    let other = Task { @MainActor in order.withLock { $0.append("main actor") } }
    try await log.forget(base: #require(URL(string: "http://a:7448")), pairing: "")
    order.withLock { $0.append("forgot") }
    await other.value
    #expect(order.withLock { $0 } == ["main actor", "forgot"])
}

@Test func forgettingAServerDeletesItsLogsAndNoOthers() async throws {
    let log = EventLog(directory: scratch())
    let (a, b) = try (#require(URL(string: "http://a:7448")), #require(URL(string: "http://b:7448")))
    let keys = [
        EventLog.key(base: a, session: "s"),
        EventLog.key(base: a, session: "t"),
        EventLog.key(base: b, session: "s"),
    ]
    for key in keys {
        log.keep(key, [line(1)], in: log.kept(key).generation)
    }
    await log.forget(base: a, pairing: "")
    #expect(keys.map { log.kept($0).cursor } == [0, 0, 1])
}

/// Forgetting one pairing of an address leaves what a later pairing at
/// the same address keeps (#1904).
@Test func forgettingAPairingLeavesTheNextOneAtItsAddress() async throws {
    let log = EventLog(directory: scratch())
    let a = try #require(URL(string: "http://a:7448"))
    let (old, new) = (
        EventLog.key(base: a, pairing: "p1", session: "s"),
        EventLog.key(base: a, pairing: "p2", session: "s")
    )
    #expect(old != new)
    for key in [old, new] {
        log.keep(key, [line(1)], in: log.kept(key).generation)
    }
    await log.forget(base: a, pairing: "p1")
    #expect([old, new].map { log.kept($0).cursor } == [0, 1])
}

/// A follower that opened a session with nothing kept has no file yet:
/// forgetting its server retires it all the same, and its first batch,
/// read before the forget, makes no file after it.
@Test func forgettingAServerRetiresAFollowerWithNoFileYet() async throws {
    let dir = scratch()
    let log = EventLog(directory: dir)
    let base = try #require(URL(string: "http://a:7448"))
    let key = EventLog.key(base: base, session: "s")
    let follower = log.kept(key).generation
    await log.forget(base: base, pairing: "")
    log.keep(key, [line(1)], in: follower)
    #expect(try FileManager.default.contentsOfDirectory(atPath: dir.path).isEmpty)
    #expect(EventLog(directory: dir).kept(key).cursor == 0)
}
