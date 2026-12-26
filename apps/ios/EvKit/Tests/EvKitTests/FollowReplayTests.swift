@testable import EvKit
import Foundation
import os
import Testing

private let live = #"{"type":"live","live":{}}"#

private func record(_ seq: UInt64) -> String {
    #"{"seq":\#(seq),"type":"turn.start","turn_start":{"id":"t\#(seq)"}}"#
}

private func stale(_ seq: UInt64) -> String {
    #"{"seq":\#(seq),"type":"turn.start","turn_start":{"id":"old\#(seq)"}}"#
}

// MARK: lineage (#1562)

/// An answer of journal life `lineage`, named before its replay as a
/// server with the `X-Ev-Lineage` header does; nil, as an older one.
private func answer(_ lineage: String?, _ lines: [String]) -> ServerStub.Answer {
    var answer = ServerStub.Answer.lines(lines + [live])
    answer.headers = lineage.map { ["X-Ev-Lineage": $0] } ?? [:]
    answer.namesSessionEvents = false
    return answer
}

/// A record of another life of the journal, numbered as this one's.
private func other(_ seq: UInt64) -> String {
    #"{"seq":\#(seq),"type":"turn.start","turn_start":{"id":"new\#(seq)"}}"#
}

/// Follows `s` with a fresh client over the log in `dir`, the server
/// answering the n-th connection with `answers[n]`, until a `live` came
/// after any start over. What arrived, in order: "kept:<turns>",
/// "<turn>", "live", "reset"; and the cursors asked from.
private func follow(
    in dir: URL, after: UInt64 = 0, lineage: String? = nil, _ answers: [ServerStub.Answer]
) async -> (seen: [String], asked: [String]) {
    let client = ServerStub.client(log: EventLog(directory: dir)) { n, _ in
        n < answers.count ? answers[n] : ServerStub.Answer()
    }
    func turn(_ e: Event) -> String {
        if case let .turnStart(start) = e.payload {
            return start.id
        }
        return "?"
    }
    var seen: [String] = []
    following: for await element in client.follow("s", after: after, lineage: lineage) {
        switch element {
        case let .events(kept): seen.append("kept:" + kept.map(turn).joined(separator: ","))
        case .reset: seen.append("reset")
        case let .failed(error): seen.append("failed:" + error.code)
        case let .event(e):
            if case .live = e.payload {
                seen.append("live")
                break following
            }
            seen.append(turn(e))
        default: break
        }
    }
    let asked = ServerStub.requests(of: client).compactMap { request in
        request.url.flatMap { URLComponents(url: $0, resolvingAgainstBaseURL: false) }?
            .queryItems?.first { $0.name == "after" }?.value
    }
    return (seen, asked)
}

/// The control: the journal's same life grew by a record while the app
/// was away. The kept log is read, the server asked after it, and its
/// record taken, with no start over.
@Test func aResumeOfTheSameLifeGoesOnFromTheKeptLog() async {
    let dir = FileManager.default.temporaryDirectory.appending(path: "follow-\(UUID().uuidString)")
    _ = await follow(in: dir, [answer("A", [record(1), record(2)])])
    let again = await follow(in: dir, [answer("A", [record(3)])])
    #expect(again.seen == ["kept:t1,t2", "t3", "live"])
    #expect(again.asked == ["2"])
}

/// The journal was replaced by another life of the same length while the
/// app was away, and has grown since. The answer names the other life
/// before its replay: none of its records is read after the old 1 and 2,
/// and the view and the kept log start over from the new journal.
@Test func aReplacedJournalIsNeverMixedWithTheOldOne() async {
    let dir = FileManager.default.temporaryDirectory.appending(path: "follow-\(UUID().uuidString)")
    _ = await follow(in: dir, [answer("A", [record(1), record(2)])])
    let again = await follow(in: dir, [
        answer("B", [other(3)]),
        answer("B", [other(1), other(2), other(3)]),
    ])
    #expect(again.seen == ["kept:t1,t2", "reset", "new1", "new2", "new3", "live"])
    #expect(again.asked == ["2", "0"])
    // the kept log is the new life's now, and resumes as such.
    let third = await follow(in: dir, [answer("B", [other(4)])])
    #expect(third.seen == ["kept:new1,new2,new3", "new4", "live"])
}

/// A log kept before the server named lives is of none: on a server that
/// names them it is read again from the start, once; after that it goes
/// on from where it ends.
@Test func aLogOfNoNamedLifeIsReadAgainOnce() async throws {
    let dir = FileManager.default.temporaryDirectory.appending(path: "follow-\(UUID().uuidString)")
    try keptLog(in: dir, nil, [record(1), record(2)])
    let again = await follow(in: dir, [
        answer("A", [record(3)]),
        answer("A", [record(1), record(2), record(3)]),
    ])
    #expect(again.seen == ["kept:t1,t2", "reset", "t1", "t2", "t3", "live"])
    #expect(again.asked == ["2", "0"])
    let third = await follow(in: dir, [answer("A", [])])
    #expect(third.seen == ["kept:t1,t2,t3", "live"] && third.asked == ["3"])
}

/// A successful answer without a valid identity is a protocol refusal,
/// not an invitation to discard the trusted cache or accept new records.
@Test func anAnswerOfNoNamedLifeDoesNotContinueANamedOne() async {
    let dir = FileManager.default.temporaryDirectory.appending(path: "follow-\(UUID().uuidString)")
    _ = await follow(in: dir, [answer("A", [record(1), record(2)])])
    for malformed in [nil, "", "a,b", "a b"] as [String?] {
        let again = await follow(in: dir, [answer(malformed, [other(3)])])
        #expect(again.seen == ["kept:t1,t2", "failed:lineage"])
        #expect(again.asked == ["2"])
    }
    let third = await follow(in: dir, [answer("A", [record(3)])])
    #expect(third.seen == ["kept:t1,t2", "t3", "live"] && third.asked == ["2"])
}

/// Two followers of one empty log: A keeps life A's records 1 and 2, then
/// B, which replayed life B from the start, would add its 1 to 3. The log
/// holds one life: B adds nothing, not even its 3, and a reopen reads A's.
@Test func aSharedLogHoldsOneLife() throws {
    let dir = FileManager.default.temporaryDirectory.appending(path: "follow-\(UUID().uuidString)")
    let log = EventLog(directory: dir)
    let key = try EventLog.key(base: #require(URL(string: "http://stub.test")), session: "s")
    let (a, b) = (log.kept(key).generation, log.kept(key).generation)
    #expect(a == b, "both read the same empty log")
    log.keep(key, [1, 2].map { ($0, Data(record($0).utf8)) }, in: a, lineage: "A")
    log.keep(key, [1, 2, 3].map { ($0, Data(other($0).utf8)) }, in: b, lineage: "B")
    let reopened = EventLog(directory: dir).kept(key)
    #expect(reopened.cursor == 2 && reopened.lineage == "A")
    #expect(reopened.events.map(\.seq) == [1, 2])
}

/// Writes life `lineage`'s records `seqs` to the kept log in `dir`, as
/// another follower of the session would have.
private func keptLog(in dir: URL, _ lineage: String?, _ lines: [String]) throws {
    let log = EventLog(directory: dir)
    let key = try EventLog.key(base: #require(URL(string: "http://stub.test")), session: "s")
    let records = lines.enumerated().map { (UInt64($0.offset + 1), Data($0.element.utf8)) }
    log.keep(key, records, in: log.kept(key).generation, lineage: lineage)
}

/// A view that comes back holds life A's 1 and 2, while another follower
/// rebuilt the kept log as life B's 1 to 3. None of B's records is handed
/// over after A's: the view starts over from the kept log, which is kept,
/// and the server is asked after it.
@Test func aViewThatComesBackOverAnotherLifesLogStartsOver() async throws {
    let dir = FileManager.default.temporaryDirectory.appending(path: "follow-\(UUID().uuidString)")
    try keptLog(in: dir, "B", [other(1), other(2), other(3)])
    let back = await follow(in: dir, after: 2, lineage: "A", [answer("B", [other(4)])])
    #expect(back.seen == ["reset", "kept:new1,new2,new3", "new4", "live"])
    #expect(back.asked == ["3"])
}

/// The same with nothing kept, as after the log was pruned: the answer
/// names life B before its replay, which does not continue the view's A,
/// and the view starts over from the server's whole journal.
@Test func aViewThatComesBackOverNoLogStartsOverOnAnotherLife() async {
    let dir = FileManager.default.temporaryDirectory.appending(path: "follow-\(UUID().uuidString)")
    let back = await follow(in: dir, after: 2, lineage: "A", [
        answer("B", [other(1), other(2), other(3)]),
        answer("B", [other(1), other(2), other(3)]),
    ])
    #expect(back.seen == ["reset", "new1", "new2", "new3", "live"])
    #expect(back.asked == ["0", "0"])
}

/// A view that comes back holding records of no named life is not known
/// to be the kept log's life: it starts over from the kept log.
@Test func aViewOfNoNamedLifeStartsOverFromANamedLog() async throws {
    let dir = FileManager.default.temporaryDirectory.appending(path: "follow-\(UUID().uuidString)")
    try keptLog(in: dir, "B", [other(1), other(2)])
    let back = await follow(in: dir, after: 2, [answer("B", [])])
    #expect(back.seen == ["reset", "kept:new1,new2", "live"])
}

/// The control: the view holds life A's 1 and 2 and the kept log is A's
/// 1 to 3. The view takes 3 from the log and goes on, with no start over.
@Test func aViewThatComesBackOverItsOwnLifesLogGoesOn() async throws {
    let dir = FileManager.default.temporaryDirectory.appending(path: "follow-\(UUID().uuidString)")
    try keptLog(in: dir, "A", [record(1), record(2), record(3)])
    let back = await follow(in: dir, after: 2, lineage: "A", [answer("A", [record(4)])])
    #expect(back.seen == ["kept:t3", "t4", "live"])
    #expect(back.asked == ["3"])
}

/// A view folds the kept rows of life A while the server does not answer,
/// and goes away. The kept log's life is named before its rows, so the
/// view comes back as of A: over the same log it goes on with no start
/// over, and with the log pruned, an answer that names no life is not
/// taken over A's rows.
@Test func keptRowsAreNamedBeforeTheServerAnswers() async throws {
    let dir = FileManager.default.temporaryDirectory.appending(path: "follow-\(UUID().uuidString)")
    try keptLog(in: dir, "A", [record(1), record(2)])
    let silent = ServerStub.client(log: EventLog(directory: dir)) { _, _ in ServerStub.Answer(status: 503) }
    var (seen, named): ([String], String?) = ([], nil)
    for await element in silent.follow("s") {
        if case let .named(lineage) = element {
            (seen, named) = (seen + ["named"], lineage)
        }
        if case .events = element {
            seen.append("kept")
            break
        }
    }
    #expect(seen == ["named", "kept"] && named == "A")
    let back = await follow(in: dir, after: 2, lineage: named, [answer("A", [record(3)])])
    #expect(back.seen == ["t3", "live"])
    try FileManager.default.removeItem(at: dir)
    let pruned = await follow(in: dir, after: 3, lineage: named, [
        answer("B", [other(1), other(2)]),
        answer("B", [other(1), other(2)]),
    ])
    #expect(pruned.seen == ["reset", "new1", "new2", "live"])
}

/// A machine paired again at the same address, with the same token: what
/// the earlier pairing kept of a session is not handed over to the new
/// one before its server answers, and the new one asks for the whole
/// journal. The earlier pairing's own fast path is untouched (#1904).
@Test func aNewPairingAtTheSameAddressDoesNotReadTheOldOnesLog() async {
    let dir = FileManager.default.temporaryDirectory.appending(path: "follow-\(UUID().uuidString)")
    defer { try? FileManager.default.removeItem(at: dir) }
    func open(_ pairing: String, _ answer: ServerStub.Answer) async -> (seen: [String], asked: [String]) {
        let client = ServerStub.client(log: EventLog(directory: dir), pairing: pairing) { n, _ in
            n == 0 ? answer : ServerStub.Answer()
        }
        var seen: [String] = []
        following: for await element in client.follow("s") {
            switch element {
            case let .events(kept): seen.append("kept:\(kept.map(\.seq))")
            case let .event(e):
                if case .live = e.payload {
                    break following
                }
                seen.append("\(e.seq)")
            default: break
            }
        }
        let asked = ServerStub.requests(of: client).compactMap { request in
            request.url.flatMap { URLComponents(url: $0, resolvingAgainstBaseURL: false) }?
                .queryItems?.first { $0.name == "after" }?.value
        }
        return (seen, asked)
    }

    _ = await open("pairing-a", answer("A", [record(1), record(2)]))
    let replaced = await open("pairing-b", answer("A", [record(1)]))
    #expect(replaced.seen == ["1"])
    #expect(replaced.asked == ["0"])
    let again = await open("pairing-a", answer("A", [record(3)]))
    #expect(again.seen == ["kept:[1, 2]", "3"])
    #expect(again.asked == ["2"])
}

@Test func sequenceGapReconnectsFromLastGoodRecord() async {
    let dir = FileManager.default.temporaryDirectory.appending(path: "follow-\(UUID().uuidString)")
    defer { try? FileManager.default.removeItem(at: dir) }
    let replay = await follow(in: dir, [
        answer("A", [record(1), stale(3)]),
        answer("A", [record(1), record(2), record(3)]),
    ])
    #expect(replay.seen == ["t1", "t2", "t3", "live"])
    #expect(replay.asked == ["0", "1"])
    let reopened = await follow(in: dir, [answer("A", [])])
    #expect(reopened.seen == ["kept:t1,t2,t3", "live"])
}

@Test func persistentSequenceGapFailsWithoutSkipping() async {
    let client = ServerStub.client { n, _ in
        guard n < 4 else { return ServerStub.Answer(status: 404) }
        return .lines([record(1), #"{"type":"ping"}"#, record(3), live])
    }
    var seen: [UInt64] = []
    var failure: EvError?
    for await element in client.follow("s") {
        if case let .event(event) = element, event.seq > 0 {
            seen.append(event.seq)
        }
        if case let .failed(error) = element {
            failure = error
        }
    }
    #expect(seen == [1])
    #expect(failure?.code == "sequence")
    #expect(ServerStub.requests(of: client).count == 3)
}

/// A replay may echo the retained prefix before live. A later gap must
/// still reconnect from the last record rather than accept the suffix.
@Test func gapAfterPrefixEchoAndLiveReconnectsWithoutCachingSuffix() async throws {
    let dir = FileManager.default.temporaryDirectory.appending(path: "follow-\(UUID().uuidString)")
    defer { try? FileManager.default.removeItem(at: dir) }
    let log = EventLog(directory: dir)
    let key = try EventLog.key(base: #require(URL(string: "http://stub.test")), session: "s")
    let beforeRetry = OSAllocatedUnfairLock(initialState: [UInt64]())
    let client = ServerStub.client(log: log) { n, _ in
        switch n {
        case 0: return .lines([record(1)])
        case 1: return .lines([record(1), live, stale(3)])
        case 2:
            beforeRetry.withLock { $0 = log.kept(key).events.map(\.seq) }
            return .lines([record(2), record(3), live])
        default: return ServerStub.Answer(status: 404)
        }
    }
    var seen: [UInt64] = []
    var lives = 0
    following: for await element in client.follow("s") {
        guard case let .event(event) = element else { continue }
        if case .live = event.payload {
            lives += 1
            if lives == 2 {
                break following
            }
        } else if event.seq > 0 {
            seen.append(event.seq)
        }
    }
    let asked = ServerStub.requests(of: client).compactMap { request in
        request.url.flatMap { URLComponents(url: $0, resolvingAgainstBaseURL: false) }?
            .queryItems?.first { $0.name == "after" }?.value
    }
    #expect(lives == 2)
    #expect(seen == [1, 2, 3])
    #expect(Array(asked.prefix(3)) == ["0", "1", "1"])
    #expect(asked.dropFirst(3).allSatisfy { $0 == "3" })
    #expect(beforeRetry.withLock { $0 } == [1])
    #expect(log.kept(key).events.map(\.seq) == [1, 2, 3])
}

@Test func anUnnamedSuccessCannotPinANewNetworkCursor() {
    var position = EvClient.Position(cursor: 0)
    #expect(throws: EvError.self) { try position.admit(nil) }
    #expect(position.lineage == nil)
}
