@testable import EvKit
import Foundation
import Testing

private func scratch() -> URL {
    FileManager.default.temporaryDirectory.appending(path: "event-log-\(UUID().uuidString)")
}

private func line(_ seq: UInt64) -> (seq: UInt64, line: Data) {
    (seq, Data(#"{"seq":\#(seq),"type":"turn_start","turn":"t\#(seq)"}"#.utf8))
}

@Test func aLogGivesBackWhatItWasGivenInOrder() {
    let dir = scratch()
    let log = EventLog(directory: dir)
    #expect(log.kept("k").cursor == 0)
    log.keep("k", [line(1), line(2)])
    log.keep("k", [line(3)])
    // read by a later launch of the app, which holds nothing in memory.
    let later = EventLog(directory: dir).kept("k")
    #expect(later.events.map(\.seq) == [1, 2, 3])
    #expect(later.cursor == 3)
}

@Test func aRecordIsKeptOnceWhoeverSendsIt() {
    let log = EventLog(directory: scratch())
    _ = log.kept("k")
    log.keep("k", [line(1), line(2)])
    // a second follower of the same session, a little behind the first.
    log.keep("k", [line(2), line(3)])
    #expect(log.kept("k").events.map(\.seq) == [1, 2, 3])
}

@Test func nothingIsAddedToALogWhoseEndIsNotKnown() {
    let dir = scratch()
    EventLog(directory: dir).keep("k", [line(5)])
    #expect(EventLog(directory: dir).kept("k").events.isEmpty)
}

@Test func aWriteCutShortIsCutAway() throws {
    let dir = scratch()
    let log = EventLog(directory: dir)
    _ = log.kept("k")
    log.keep("k", [line(1), line(2)])
    let file = try #require(FileManager.default.contentsOfDirectory(at: dir, includingPropertiesForKeys: nil).first)
    let handle = try FileHandle(forWritingTo: file)
    try handle.seekToEnd()
    try handle.write(contentsOf: Data(#"{"seq":3,"type":"tur"#.utf8))
    try handle.close()

    let again = EventLog(directory: dir)
    #expect(again.kept("k").cursor == 2)
    // and the log goes on from there, whole.
    again.keep("k", [line(3)])
    #expect(EventLog(directory: dir).kept("k").events.map(\.seq) == [1, 2, 3])
}

@Test func aForgottenLogStartsOver() {
    let log = EventLog(directory: scratch())
    _ = log.kept("k")
    log.keep("k", [line(7)])
    log.forget("k")
    log.keep("k", [line(1)])
    #expect(log.kept("k").events.map(\.seq) == [1])
}

@Test func logsLongUnopenedAreDeleted() {
    let dir = scratch()
    let log = EventLog(directory: dir)
    _ = log.kept("old")
    _ = log.kept("new")
    log.keep("old", [line(1)])
    log.keep("new", [line(1)])
    log.prune(now: Date().addingTimeInterval(EventLog.unusedFor - 60))
    #expect(log.kept("old").cursor == 1)
    // `old` was just opened; a month on, both are long unopened.
    log.prune(now: Date().addingTimeInterval(EventLog.unusedFor + 60))
    #expect(log.kept("old").cursor == 0 && log.kept("new").cursor == 0)
}

@Test func twoServersSessionsDoNotShareALog() throws {
    let a = try EventLog.key(base: #require(URL(string: "http://a:7448")), session: "s")
    let b = try EventLog.key(base: #require(URL(string: "http://b:7448")), session: "s")
    #expect(a != b)
}

@Test func forgettingAServerDeletesItsLogsAndNoOthers() throws {
    let log = EventLog(directory: scratch())
    let (a, b) = try (#require(URL(string: "http://a:7448")), #require(URL(string: "http://b:7448")))
    let keys = [
        EventLog.key(base: a, session: "s"),
        EventLog.key(base: a, session: "t"),
        EventLog.key(base: b, session: "s"),
    ]
    for key in keys {
        _ = log.kept(key)
        log.keep(key, [line(1)])
    }
    log.forget(base: a)
    #expect(keys.map { log.kept($0).cursor } == [0, 0, 1])
}
