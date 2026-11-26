@testable import EvKit
import Foundation
import Testing

/// A server with one session: how it stands, what an archive answers,
/// and the requests it got.
private final class ArchiveStub: URLProtocol, @unchecked Sendable {
    struct Script {
        /// The session's status at each read, the last one repeating.
        var statuses: [String]
        /// The archive's answer: a status and a body.
        var archive: (Int, String) = (200, "{}")
        /// What `GET /v1/info` lists as the server's capabilities.
        var capabilities: [String] = []
        /// The session's life at each read, the last one repeating.
        var incarnations: [String] = ["inc1"]
        /// Reads of the session fail: the network is gone.
        var readsFail = false
        /// The turn an active status names. A parent holding a delegated
        /// approval reports `approval` with none of its own.
        var turn = "t7"
    }

    private static let lock = NSLock()
    private nonisolated(unsafe) static var scripts: [String: Script] = [:]
    private nonisolated(unsafe) static var seen: [String: [String]] = [:]
    private nonisolated(unsafe) static var bodies: [String: [String]] = [:]

    /// Scripts are kept by host, so tests that run at once do not share one.
    static func client(_ script: Script) -> EvClient {
        let host = "archive-\(UUID().uuidString.lowercased()).test"
        lock.withLock { scripts[host] = script }
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [ArchiveStub.self]
        return EvClient(
            endpoint: Endpoint(baseURL: URL(string: "http://\(host)")!, token: ""), clientName: "test",
            configuration: config
        )
    }

    static func requests(_ client: EvClient) -> [String] {
        lock.withLock { seen[client.endpoint.baseURL.host ?? ""] ?? [] }
    }

    /// The bodies of the archives sent, in order.
    static func archives(_ client: EvClient) -> [String] {
        lock.withLock { bodies[client.endpoint.baseURL.host ?? ""] ?? [] }
    }

    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        guard let url = request.url, let host = url.host, let method = request.httpMethod else { return }
        let (status, body) = Self.lock.withLock { () -> (Int, String) in
            Self.seen[host, default: []].append("\(method) \(url.path)")
            guard var script = Self.scripts[host] else { return (500, "{}") }
            if url.path == "/v1/info" {
                let listed = script.capabilities.map { "\"\($0)\"" }.joined(separator: ",")
                return (200, #"{"api":\#(evAPIVersion),"name":"m","capabilities":[\#(listed)]}"#)
            }
            if method == "PUT" {
                Self.bodies[host, default: []].append(Self.body(of: request))
                return script.archive
            }
            if script.readsFail {
                return (503, #"{"error":"unavailable"}"#)
            }
            let now = script.statuses.count > 1 ? script.statuses.removeFirst() : script.statuses[0]
            let life = script.incarnations.count > 1 ? script.incarnations.removeFirst() : script.incarnations[0]
            Self.scripts[host] = script
            let archive = now == "closed" ? #","archive":{}"# : ""
            let turn = ["running", "approval", "question"].contains(now) ? #","turn":"\#(script.turn)""# : ""
            let fields = #""id":"s1","cwd":"/tmp","title":"t","status":"\#(now)","updated":"2026-10-18T18:00:00Z""# +
                #","incarnation":"\#(life)""#
            return (200, "{\(fields)\(archive)\(turn)}")
        }
        let response = HTTPURLResponse(url: url, statusCode: status, httpVersion: nil, headerFields: nil)!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(body.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}

    /// A request's body, which reaches a protocol as a stream.
    private static func body(of request: URLRequest) -> String {
        if let data = request.httpBody {
            return String(bytes: data, encoding: .utf8) ?? ""
        }
        guard let stream = request.httpBodyStream else { return "" }
        stream.open()
        defer { stream.close() }
        var data = Data()
        var buffer = [UInt8](repeating: 0, count: 1024)
        while stream.hasBytesAvailable {
            let n = stream.read(&buffer, maxLength: buffer.count)
            guard n > 0 else { break }
            data.append(buffer, count: n)
        }
        return String(bytes: data, encoding: .utf8) ?? ""
    }
}

private let read = "GET /v1/sessions/s1"
private let archive = "PUT /v1/sessions/s1/archive"

/// An idle session is archived as asked; a running one is left alone
/// until the person agrees to stop its turn.
@Test func anArchiveDoesNotStopATurnUnasked() async throws {
    let idle = ArchiveStub.client(.init(statuses: ["idle"]))
    #expect(try await idle.archive("s1", stoppingTurn: false) == .done)
    #expect(ArchiveStub.requests(idle) == [read, archive])

    // the server is asked, not the page: nothing is sent to archive.
    let running = ArchiveStub.client(.init(statuses: ["running"]))
    #expect(try await running.archive("s1", stoppingTurn: false) == .wouldStopTurn(turn: "t7"))
    #expect(ArchiveStub.requests(running) == [read])

    // agreed: archived, with no second question; the session's life is
    // read first, to bind any subagents a refusal names.
    #expect(try await running.archive("s1", stoppingTurn: true) == .done)
    #expect(ArchiveStub.requests(running) == [read, read, archive])
}

/// A turn that waits on a person is a turn: the server reports `approval`
/// and `question` before `running`, and an archive stops that turn too.
/// For each, only the read is sent until the person agrees.
@Test(arguments: ["running", "approval", "question"])
func anArchiveDoesNotStopAnActiveTurnUnasked(status: String) async throws {
    let active = ArchiveStub.client(.init(statuses: [status]))
    #expect(try await active.archive("s1", stoppingTurn: false) == .wouldStopTurn(turn: "t7"))
    #expect(ArchiveStub.requests(active) == [read])
    #expect(try await active.archive("s1", stoppingTurn: true) == .done)
    #expect(ArchiveStub.requests(active) == [read, read, archive])
}

/// A refusal leaves the session open and is the error; a failure after
/// the session closed is an archive with a problem, not one to retry.
@Test func aFailedArchiveSaysWhetherTheSessionClosed() async throws {
    let refused = ArchiveStub.client(.init(
        statuses: ["idle"], archive: (409, #"{"error":"the workspace has changes","code":"conflict"}"#)
    ))
    let error = await #expect(throws: EvError.self) { try await refused.archive("s1", stoppingTurn: false) }
    #expect(error?.message == "the workspace has changes")
    #expect(ArchiveStub.requests(refused) == [read, archive, read])

    let closed = ArchiveStub.client(.init(
        statuses: ["idle", "closed"], archive: (500, #"{"error":"could not remove the workspace"}"#)
    ))
    #expect(try await closed.archive("s1", stoppingTurn: false)
        == .doneWith(problem: "Could not remove the workspace."))
}

/// On a server that checks the turn, the archive carries the turn the
/// person agreed to stop, or none for a session seen idle, and a turn
/// that moved meanwhile is a refusal that archives nothing.
@Test func aGuardedArchiveSendsTheTurnItMayStop() async throws {
    let idle = ArchiveStub.client(.init(statuses: ["idle"]))
    #expect(try await idle.archive("s1", stoppingTurn: false, guards: true) == .done)
    #expect(ArchiveStub.archives(idle) == [#"{"expected_turn":""}"#])

    let running = ArchiveStub.client(.init(statuses: ["running"]))
    guard case let .wouldStopTurn(turn) = try await running.archive("s1", stoppingTurn: false, guards: true) else {
        Issue.record("a running session asks first")
        return
    }
    #expect(try await running.archive("s1", stoppingTurn: true, turn: turn, guards: true) == .done)
    #expect(ArchiveStub.archives(running) == [#"{"expected_turn":"t7"}"#])

    let moved = ArchiveStub.client(.init(
        statuses: ["running"], archive: (409, #"{"error":"the turn changed","code":"archive_turn_mismatch"}"#)
    ))
    #expect(try await moved.archive("s1", stoppingTurn: true, turn: "t6", guards: true) == .turnMoved)
    #expect(ArchiveStub.requests(moved) == [read, archive], "a moved turn is not read back as a closed session")
}

/// A server without the check gets the archive as before: no turn in it.
@Test func anUnguardedArchiveSendsNoTurn() async throws {
    let idle = ArchiveStub.client(.init(statuses: ["idle"]))
    #expect(try await idle.archive("s1", stoppingTurn: false) == .done)
    #expect(ArchiveStub.archives(idle) == ["{}"])
}

/// A machine whose capabilities are not known yet is asked before the
/// archive, so the check is never dropped for want of an answer.
@Test func anUnknownServerIsAskedWhetherItGuards() async throws {
    let guarded = ArchiveStub.client(.init(statuses: ["idle"], capabilities: [EvClient.archiveTurnGuard]))
    #expect(try await guarded.archive("s1", stoppingTurn: false, guards: nil) == .done)
    #expect(ArchiveStub.requests(guarded) == ["GET /v1/info", read, archive])
    #expect(ArchiveStub.archives(guarded) == [#"{"expected_turn":""}"#])

    let legacy = ArchiveStub.client(.init(statuses: ["idle"]))
    #expect(try await legacy.archive("s1", stoppingTurn: false, guards: nil) == .done)
    #expect(ArchiveStub.archives(legacy) == ["{}"])
}

/// Asked about a running turn, a person who cancels sends nothing: the
/// question is the whole of the first call.
@Test func cancellingTheQuestionSendsNoArchive() async throws {
    let running = ArchiveStub.client(.init(statuses: ["running"], capabilities: [EvClient.archiveTurnGuard]))
    #expect(try await running.archive("s1", stoppingTurn: false, guards: true) == .wouldStopTurn(turn: "t7"))
    // the person cancels: no second call.
    #expect(ArchiveStub.archives(running).isEmpty)
    #expect(!ArchiveStub.requests(running).contains(archive))
}

/// Subagents that keep an archive from closing are named back, with the
/// session's life, so the person can agree to stop them; agreed, the
/// archive names them and the turn.
@Test func runningSubagentsAreAskedAboutThenStoppedWithTheArchive() async throws {
    let first = #"{"id":"c1","machine":"","status":"running","unverified":false}"#
    let second = #"{"id":"c2","machine":"vm2","status":"running","unverified":true}"#
    let children = "[\(first),\(second)]"
    let blocked = ArchiveStub.client(.init(
        statuses: ["idle"], archive: (
            409,
            #"{"error":"subagents run","code":"child_blockers","children":\#(children)}"#
        )
    ))
    let outcome = try await blocked.archive("s1", stoppingTurn: false, guards: true)
    guard case let .childrenRunning(found, incarnation, turn) = outcome else {
        Issue.record("expected the running children, got \(outcome)")
        return
    }
    #expect(found.map(\.id) == ["c1", "c2"] && found[1].machine == "vm2" && found[1].unverified)
    #expect(incarnation == "inc1" && turn == "")

    let stopping = ArchiveStub.client(.init(statuses: ["idle"]))
    let stop = StopChildren(incarnation: "inc1", children: ["c1", "c2"])
    #expect(try await stopping.archive("s1", stoppingTurn: false, guards: true, stopping: stop) == .done)
    let body = try #require(ArchiveStub.archives(stopping).first)
    let json = try #require(try JSONSerialization.jsonObject(with: Data(body.utf8)) as? [String: Any])
    #expect(json["expected_turn"] as? String == "")
    let sent = try #require(json["stop_children"] as? [String: Any])
    #expect(sent["incarnation"] as? String == "inc1" && sent["children"] as? [String] == ["c1", "c2"])
}

/// The session is replaced between the refusal and the read after it:
/// the refusal named the old life's children, so no confirmation is made
/// for the new one, and no second archive is sent.
@Test func aReplacedSessionGetsNoConfirmationFromTheOldRefusal() async throws {
    let children = #"[{"id":"c1","machine":"","status":"running","unverified":false}]"#
    let replaced = ArchiveStub.client(.init(
        statuses: ["idle"],
        archive: (409, #"{"error":"subagents run","code":"child_blockers","children":\#(children)}"#),
        incarnations: ["inc1", "inc2"]
    ))
    #expect(try await replaced.archive("s1", stoppingTurn: false, guards: true) == .replaced)
    #expect(ArchiveStub.archives(replaced).count == 1, "only the first archive, without stop_children")
}

/// The attempt's own turn comes back with the children: an idle session
/// found idle confirms with the idle precondition, whatever turn an
/// earlier, cancelled question named.
@Test func theChildrenComeBackWithTheAttemptsTurn() async throws {
    let children = #"[{"id":"c1","machine":"","status":"running","unverified":false}]"#
    let blocked = ArchiveStub.client(.init(
        statuses: ["idle"],
        archive: (409, #"{"error":"subagents run","code":"child_blockers","children":\#(children)}"#)
    ))
    // a stale turn from a question the person cancelled.
    let outcome = try await blocked.archive("s1", stoppingTurn: false, turn: "t6", guards: true)
    #expect(outcome == .childrenRunning(
        [ArchiveChild.list(in: Data(#"{"children":\#(children)}"#.utf8))].flatMap(\.self),
        incarnation: "inc1", turn: ""
    ))
    #expect(ArchiveStub.archives(blocked) == [#"{"expected_turn":""}"#])
}

/// On a server that checks it, an archive names the life of the session
/// the person selected, so a session made since under the same id is not
/// closed in its place (#1564); a mismatch archives nothing.
@Test func aGuardedArchiveNamesTheSelectedLife() async throws {
    let caps = [EvClient.archiveIncarnationGuard]
    let same = ArchiveStub.client(.init(statuses: ["idle"], capabilities: caps))
    #expect(try await same.archive("s1", stoppingTurn: false, incarnation: "inc1", guardsIncarnation: true) == .done)
    #expect(ArchiveStub.archives(same) == [#"{"expected_incarnation":"inc1"}"#])

    let replaced = ArchiveStub.client(.init(
        statuses: ["idle"],
        archive: (409, #"{"error":"another session","code":"archive_incarnation_mismatch"}"#),
        capabilities: caps
    ))
    #expect(try await replaced.archive("s1", stoppingTurn: false, incarnation: "inc1", guardsIncarnation: true)
        == .replaced)

    // not known: the server is asked; an older one gets no field.
    let asked = ArchiveStub.client(.init(statuses: ["idle"], capabilities: caps))
    #expect(try await asked.archive("s1", stoppingTurn: false, incarnation: "inc1", guardsIncarnation: nil) == .done)
    #expect(ArchiveStub.archives(asked) == [#"{"expected_incarnation":"inc1"}"#])
    let legacy = ArchiveStub.client(.init(statuses: ["idle"]))
    #expect(try await legacy.archive("s1", stoppingTurn: false, incarnation: "inc1", guardsIncarnation: nil) == .done)
    #expect(ArchiveStub.archives(legacy) == ["{}"])
}

/// A failed archive is read back to see whether it closed the session: a
/// closed session of another life is not that evidence (#1564).
@Test func aClosedReplacementIsNotThisArchive() async throws {
    let replaced = ArchiveStub.client(.init(
        statuses: ["idle", "closed"], archive: (500, #"{"error":"gateway"}"#), incarnations: ["inc1", "inc2"]
    ))
    await #expect(throws: EvError.self) { try await replaced.archive("s1", stoppingTurn: false) }
}

/// The person chose A; the read before the archive finds B under the same
/// id, with a turn under way. That is a replacement, not a question about
/// B's turn, and nothing is sent; a confirmation finds it the same way.
@Test func aReplacementIsNeverAskedAboutOrArchived() async throws {
    let unprompted = ArchiveStub.client(.init(statuses: ["running"], incarnations: ["inc2"]))
    #expect(try await unprompted.archive("s1", stoppingTurn: false, incarnation: "inc1") == .replaced)
    #expect(ArchiveStub.requests(unprompted) == [read], "no PUT")

    let confirmed = ArchiveStub.client(.init(statuses: ["running"], incarnations: ["inc2"]))
    #expect(try await confirmed.archive("s1", stoppingTurn: true, turn: "t7", incarnation: "inc1") == .replaced)
    #expect(ArchiveStub.requests(confirmed) == [read], "no PUT")
}

/// On a server that cannot check the life, the life chosen still decides
/// what a failed archive's read-back counts: its own closed session, not a
/// replacement's; a session with no life pinned counts as neither.
@Test func theChosenLifeJudgesTheReadBackOnAnyServer() async throws {
    let mine = ArchiveStub.client(.init(
        statuses: ["idle", "closed"], archive: (500, #"{"error":"cleanup failed"}"#), incarnations: ["inc1"]
    ))
    let outcome = try await mine.archive("s1", stoppingTurn: false, incarnation: "inc1")
    #expect(outcome == .doneWith(problem: "Cleanup failed."))
    #expect(ArchiveStub.archives(mine) == ["{}"], "nothing the server cannot check is sent")

    let other = ArchiveStub.client(.init(
        statuses: ["idle", "closed"], archive: (500, #"{"error":"gateway"}"#), incarnations: ["inc1", "inc2"]
    ))
    await #expect(throws: EvError.self) { try await other.archive("s1", stoppingTurn: false, incarnation: "inc1") }

    let unnamed = ArchiveStub.client(.init(
        statuses: ["idle", "closed"], archive: (500, #"{"error":"gateway"}"#), incarnations: [""]
    ))
    await #expect(throws: EvError.self) { try await unnamed.archive("s1", stoppingTurn: false) }
}

/// A confirmed archive on a server that checks the life sends the life
/// with the archive and reads nothing first: the server refuses a
/// replacement under its closing lock. Elsewhere the read decides, and a
/// read that fails sends no archive the server could not check.
@Test func aConfirmedArchiveReadsOnlyWhereTheServerCannotCheck() async throws {
    let caps = [EvClient.archiveIncarnationGuard]
    let guarded = ArchiveStub.client(.init(statuses: ["running"], capabilities: caps))
    #expect(try await guarded.archive(
        "s1", stoppingTurn: true, turn: "t7", incarnation: "inc1", guardsIncarnation: true
    ) == .done)
    #expect(ArchiveStub.requests(guarded) == [archive], "no read before a guarded confirmation")

    let offline = ArchiveStub.client(.init(statuses: ["running"], readsFail: true))
    await #expect(throws: EvError.self) {
        try await offline.archive("s1", stoppingTurn: true, turn: "t7", incarnation: "inc1", guardsIncarnation: false)
    }
    #expect(ArchiveStub.requests(offline) == [read], "no unguarded archive after a failed read")
}

/// A parent with no turn of its own can hold a subagent's approval: it
/// reports `approval` with an empty turn. The person is asked about that
/// empty turn, and confirming it sends the idle precondition, which
/// reaches the children's confirmation with the selected life.
@Test func anIdleParentWithADelegatedApprovalReachesItsChildren() async throws {
    let caps = [EvClient.archiveIncarnationGuard]
    let client = ArchiveStub.client(.init(
        statuses: ["approval"],
        archive: (409, #"{"code":"child_blockers","children":[{"id":"child","status":"approval"}]}"#),
        capabilities: caps, turn: ""
    ))
    let asked = try await client.archive("s1", stoppingTurn: false, incarnation: "inc1", guardsIncarnation: true)
    #expect(asked == .wouldStopTurn(turn: ""))
    let outcome = try await client.archive(
        "s1", stoppingTurn: true, turn: "", guards: true, incarnation: "inc1", guardsIncarnation: true
    )
    guard case let .childrenRunning(children, incarnation, turn) = outcome else {
        Issue.record("expected the child's confirmation, got \(outcome)")
        return
    }
    #expect(children.map(\.id) == ["child"])
    #expect(incarnation == "inc1" && turn.isEmpty)
    let body = try #require(ArchiveStub.archives(client).first)
    let sent = try JSONDecoder().decode([String: String].self, from: Data(body.utf8))
    #expect(sent == ["expected_turn": "", "expected_incarnation": "inc1"])
}

/// Workspace cleanup can fail after the close committed. The server keeps
/// the status and code and adds `reason: archive_closed`; only a read of
/// the selected life, closed, makes that an archive with a problem.
@Test(arguments: ["closed", "idle"], ["inc1", "inc2"])
func aCleanupErrorAfterCloseChecksTheSelectedLife(status: String, life: String) async throws {
    let client = ArchiveStub.client(.init(
        statuses: [status],
        archive: (400, #"{"error":"workspace cleanup blocked","code":"invalid","reason":"archive_closed"}"#),
        capabilities: [EvClient.archiveIncarnationGuard],
        incarnations: [life]
    ))
    let confirm = {
        try await client.archive(
            "s1", stoppingTurn: true, turn: "", guards: true, incarnation: "inc1", guardsIncarnation: true
        )
    }
    if status == "closed", life == "inc1" {
        #expect(try await confirm() == .doneWith(problem: "Workspace cleanup blocked."))
    } else {
        let error = await #expect(throws: EvError.self) { try await confirm() }
        #expect(error?.reason == "archive_closed")
    }
    #expect(ArchiveStub.requests(client) == [archive, read])
}

/// The server's own incarnation refusal is the answer: it is not read back
/// as a closed session, whatever the session under the id says now.
@Test func anIncarnationRefusalIsNotReadBack() async throws {
    let client = ArchiveStub.client(.init(
        statuses: ["closed"],
        archive: (409, #"{"error":"changed","code":"archive_incarnation_mismatch"}"#),
        capabilities: [EvClient.archiveIncarnationGuard]
    ))
    #expect(try await client.archive(
        "s1", stoppingTurn: true, turn: "t7", guards: true, incarnation: "inc1", guardsIncarnation: true
    ) == .replaced)
    #expect(ArchiveStub.requests(client) == [archive])
}
