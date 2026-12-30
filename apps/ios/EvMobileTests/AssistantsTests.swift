@testable import ev
@_spi(Fixtures) import EvKit
import Foundation
import SwiftUI
import Testing

private func rows(_ json: String) throws -> [SessionInfo] {
    try JSONDecoder().decode([SessionInfo].self, from: Data(json.utf8))
}

private func info(_ name: String, _ capabilities: [String]) throws -> ServerInfo {
    let list = capabilities.map { "\"\($0)\"" }.joined(separator: ",")
    return try JSONDecoder().decode(
        ServerInfo.self, from: Data(#"{"api":13,"name":"\#(name)","capabilities":[\#(list)]}"#.utf8)
    )
}

@Test func delegatedInputUsesTheAssistantLabelInsteadOfJournalIDs() {
    let session = String(repeating: "a", count: 32)
    let incarnation = String(repeating: "b", count: 32)
    #expect(UserBubble.fromLabel("delegated/\(session)/\(incarnation)") == "From the assistant")
    #expect(UserBubble.fromLabel("parent") == "From the parent session")
    #expect(UserBubble.fromLabel("delegated/unknown") == "Delegated/Unknown")
}

@MainActor @Test func assistantWelcomeRequiresAnEmptyFirstOpenChapter() throws {
    let client = ChapterStatusStub.makeClient()
    let chapters = try rows("""
    [{"id":"first","status":"idle","assistant":{}},
     {"id":"later","status":"idle","assistant":{"previous":"first"}},
     {"id":"closed","status":"closed","assistant":{}},
     {"id":"ordinary","status":"idle"}]
    """)
    for info in chapters {
        let model = SessionModel(client: client, id: info.id, info: info)
        #expect(!model.showsAssistantWelcome, "not before replay finishes")
        model.receive(liveFrame())
        #expect(model.showsAssistantWelcome == (info.id == "first"))
        if info.id == "first" {
            try model.receive(recordedInput("first-message", seq: 1))
            #expect(!model.showsAssistantWelcome, "not once the conversation has a message")
        }
    }
}

/// Each machine has its own, apart from the sessions, and an older server
/// has none.
@MainActor @Test func eachMachineHasItsOwnAssistant() async throws {
    let hosts = ["mini", "xps", "old"].map { URL(string: "http://\($0).test:7448")! }
    let lists = Lists()
    let model = SessionsModel(
        clients: hosts.map { EvClient(endpoint: Endpoint(baseURL: $0, token: "")) }, fetch: lists.fetch
    )
    let task = Task { await model.refresh() }
    await lists.settle(requests: 3)
    for n in 0 ..< 3 {
        var fetched = SessionsModel.Fetched()
        switch lists.requests[n] {
        case hosts[0]:
            fetched.info = try info("mini", ["assistant-v1"])
            fetched.sessions = try rows("""
            [{"id":"first","status":"closed","assistant":{"chapter":1}},
             {"id":"now","status":"question","assistant":{"chapter":2}},
             {"id":"work","status":"idle","title":"Work"}]
            """)
        case hosts[1]:
            fetched.info = try info("xps", ["assistant-v1"])
            fetched.sessions = []
        default:
            fetched.info = try info("old", [])
            fetched.sessions = []
        }
        lists.answer(n, with: fetched)
    }
    await task.value

    let all = model.assistants(in: .all)
    #expect(all.map(\.machine) == ["mini", "xps"])
    // the open chapter, or none before it is first used.
    #expect(all.map(\.session?.id) == ["now", nil])
    #expect(model.assistants(in: .machine(hosts[1])).map(\.machine) == ["xps"])
    #expect(model.assistants(in: .unlabeled).isEmpty)

    #expect(model.sessions.map(\.id) == ["work"])
    #expect(model.count(in: .machine(hosts[0])) == 1)
    // one that waits on the person is still said to.
    #expect(model.subtitle(for: .all) == "1 needs you")
    #expect(model.waiting == 1)
    #expect(model.name(of: hosts[1]) == "xps")
    // a link to it finds it.
    #expect(model.session(SessionRef(server: hosts[0], id: "now"))?.assistant != nil)

    model.reconcile([])
    #expect(model.assistantSessions.isEmpty)
}

@MainActor @Test func anOfflineAssistantHidesItsCachedPreviewUntilTheMachineAnswers() async throws {
    let host = try #require(URL(string: "http://mini.test:7448"))
    let lists = Lists()
    let model = SessionsModel(clients: [EvClient(endpoint: Endpoint(baseURL: host, token: ""))], fetch: lists.fetch)
    var fetched = SessionsModel.Fetched()
    fetched.info = try info("mini", ["assistant-v1"])
    fetched.sessions = try rows(#"[{"id":"now","status":"idle","assistant":{}}]"#)

    func refresh(_ n: Int, failing: Bool = false) async {
        let task = Task { await model.refresh() }
        await lists.settle(requests: n + 1)
        if failing {
            lists.fail(n)
        } else {
            lists.answer(n, with: fetched)
        }
        await task.value
    }

    await refresh(0)
    #expect(model.assistants(in: .all).first?.preview == "Ready")
    await refresh(1, failing: true)
    let offline = try #require(model.assistants(in: .machine(host)).first)
    #expect(offline.preview == "Unreachable")
    #expect(offline.session?.id == "now", "the cached chapter is still available to open")
    await refresh(2)
    #expect(model.assistants(in: .all).first?.preview == "Ready")
}

/// A machine that has only its assistant says how that stands.
@MainActor @Test func anAssistantAloneIsSpokenOf() async throws {
    let host = try #require(URL(string: "http://mini.test:7448"))
    let lists = Lists()
    let model = SessionsModel(
        clients: [EvClient(endpoint: Endpoint(baseURL: host, token: ""))], fetch: lists.fetch
    )
    let task = Task { await model.refresh() }
    await lists.settle(requests: 1)
    var fetched = SessionsModel.Fetched()
    fetched.info = try info("mini", ["assistant-v1"])
    fetched.sessions = try rows(#"[{"id":"now","status":"question","assistant":{"chapter":1}}]"#)
    lists.answer(0, with: fetched)
    await task.value
    #expect(model.count(in: .machine(host)) == 0)
    #expect(model.subtitle(for: .machine(host)) == "1 needs you")
}

/// An accepted local draft can still be waiting on its old chapter when the
/// server reports that chapter closed, including after an explicit refusal.
@MainActor @Test func aClosedChapterKeepsUnresolvedSendRecovery() async throws {
    let client = ChapterStatusStub.makeClient()
    let receipts = Receipts()
    let old = try #require(rows(#"[{"id":"s","incarnation":"fixture","status":"idle","assistant":{"chapter":1}}]"#)
        .first)
    let next = try #require(rows(#"[{"id":"next","status":"idle","assistant":{"chapter":2,"previous":"s"}}]"#).first)
    let model = SessionModel(client: client, id: "s", info: old, submit: receipts.submit)
    fixtureLife(model)
    model.receive(.named("l"))
    model.receive(liveFrame())
    let id = try #require(model.send("unsettled", mode: .queue))
    defer { receipts.deliver(id) }
    await receipts.settle(posts: 1)

    await model.refreshInfo()
    try #require(model.info?.status == "closed")
    func bar(_ next: SessionInfo?) -> ChapterBar<EmptyView> {
        ChapterBar(model: model, draft: .constant(""), free: true, next: next, keepsChapter: .constant(false)) { _ in
            EmptyView()
        }
    }
    func shows(_ next: SessionInfo?) -> Bool {
        bar(next).showsContinuation
    }
    #expect(!bar(next).showsComposer, "recover old work without re-enabling compose")
    #expect(!shows(nil), "waiting to learn the next chapter must keep recovery")
    #expect(!shows(next), "unresolved send must keep recovery")
    #expect(bar(next).showsVisit, "and can be left for the newer messages")
    receipts.reject(id)
    try #require(await waitForDelivery { model.failed(id) })
    #expect(!shows(next), "failed text must keep Retry and Edit")
    let item = try #require(model.outgoing.first)
    let taken = try #require(model.takeBack(item))
    #expect(taken.text == "unsettled")
    let editing = ChapterBar(
        model: model, draft: .constant(taken.text), free: true, next: next, keepsChapter: .constant(false)
    ) { _ in EmptyView() }
    #expect(editing.showsComposer, "an ordinary edit restores the draft")
    #expect(receipts.posted == [id], "only the original chapter's send was attempted")
}

/// Editing a failed send restores its text and its mode. A Plan holds the
/// text on its chapter until it is cleared; every ordinary message carries a
/// receipt too, with Plan off, and must not be held by it.
@MainActor @Test func recoveredModeStaysOnItsChapterUntilCleared() async throws {
    for planning in [true, false] {
        let client = ChapterStatusStub.makeClient()
        let receipts = Receipts()
        let old = try #require(rows(#"[{"id":"s","incarnation":"fixture","status":"idle","assistant":{"chapter":1}}]"#)
            .first)
        let next = try #require(rows(#"[{"id":"next","status":"idle","assistant":{"chapter":2,"previous":"s"}}]"#)
            .first)
        let model = SessionModel(client: client, id: "s", info: old, submit: receipts.submit)
        fixtureLife(model)
        model.receive(.named("l"))
        try model.receive(planningFrame(planning, seq: 1))
        model.receive(liveFrame())
        let proof = SessionModel.PlanningReceipt(lineage: "l", sequence: 1)
        try #require(model.confirmsPlanning(proof, enabled: planning))
        let id = try #require(model.send(
            "keep my words",
            mode: .queue,
            planningReceipt: proof,
            expectedPlanning: planning
        ))
        defer { receipts.deliver(id) }
        await receipts.settle(posts: 1)
        await model.refreshInfo()
        try #require(model.info?.status == "closed")
        receipts.reject(id)
        try #require(await waitForDelivery { model.failed(id) })
        let failed = try #require(model.outgoing.first)
        let taken = try #require(model.takeBack(failed))
        var intent = Composer.DraftIntent()
        intent.restore(taken)
        #expect(intent.planDraft == .receipt(proof, enabled: planning))
        func mayMove(_ intent: Composer.DraftIntent) -> Bool {
            FollowsChapters(
                model: model, draft: .constant(taken.text), free: true, next: .constant(next), intent: intent
            ).ready
        }
        #expect(mayMove(intent) == !planning, "only a Plan would be dropped")
        // what is held still has a way on, over this page.
        let bar = ChapterBar(
            model: model, draft: .constant(taken.text), free: intent.isPlainText, next: next,
            keepsChapter: .constant(false)
        ) { _ in EmptyView() }
        #expect(bar.showsVisit == planning)
        #expect(bar.showsComposer)
        intent.planDraft = nil
        #expect(mayMove(intent), "explicitly cleared intention leaves ordinary text")
        #expect(receipts.posted == [id])
    }
}

/// Once the newer chapter was opened over this one, a late recording
/// on the old feed must not make its page disappear under Back.
@MainActor @Test func viewingANewerChapterPreventsLateAutomaticAdvance() async throws {
    let client = ChapterStatusStub.makeClient()
    let receipts = Receipts()
    let old = try #require(rows(#"[{"id":"s","incarnation":"fixture","status":"idle","assistant":{"chapter":1}}]"#)
        .first)
    let next = try #require(rows(#"[{"id":"next","status":"idle","assistant":{"chapter":2,"previous":"s"}}]"#).first)
    let model = SessionModel(client: client, id: "s", info: old, submit: receipts.submit)
    fixtureLife(model)
    model.receive(.named("l"))
    model.receive(liveFrame())
    let id = try #require(model.send("first send", mode: .queue))
    defer { receipts.deliver(id) }
    await receipts.settle(posts: 1)
    receipts.lose(id)
    try #require(await waitForDelivery { model.failed(id) })
    await model.refreshInfo()
    func mayMove(keepsChapter: Bool) -> Bool {
        FollowsChapters(
            model: model, draft: .constant("independent draft"), free: true, next: .constant(next),
            intent: .init(), keepsChapter: keepsChapter
        ).ready
    }
    #expect(!mayMove(keepsChapter: false), "still uncertain")
    try model.receive(recordedInput(id, seq: 2))
    try #require(model.outgoing.isEmpty)
    #expect(mayMove(keepsChapter: false), "ordinary unpinned flow with a portable draft")
    #expect(!mayMove(keepsChapter: true), "the user must be able to go Back")
    #expect(receipts.posted == [id])
}

/// An empty in-memory feed is not evidence of an empty chapter before replay.
@MainActor @Test func aClosedChapterWaitsForItsJournalBeforeMoving() throws {
    let client = ChapterStatusStub.makeClient()
    let old = try #require(rows(#"[{"id":"s","incarnation":"fixture","status":"closed","assistant":{"chapter":1}}]"#)
        .first)
    let next = try #require(rows(#"[{"id":"next","status":"idle","assistant":{"chapter":2,"previous":"s"}}]"#).first)
    for withHistory in [false, true] {
        let model = SessionModel(client: client, id: "s", info: old)
        fixtureLife(model)
        model.receive(.named("l"))
        func mayMove() -> Bool {
            FollowsChapters(
                model: model, draft: .constant(""), free: true, next: .constant(next), intent: .init()
            ).ready
        }
        #expect(!mayMove(), "the journal has not arrived")
        if withHistory {
            let message = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"An answer to read"}}"#
            try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(message.utf8))))
            #expect(model.lines.isEmpty, "the rows are not published until the replay boundary")
            #expect(!mayMove(), "unpublished history is not an empty chapter")
        }
        model.receive(liveFrame())
        #expect(model.lines.isEmpty == !withHistory)
        #expect(mayMove() == !withHistory, "advance only if the completed journal is actually empty")
    }
}

/// The snapshot and covered-page shortcut belong to the pairing that got
/// the successor. Re-pairing fetches that exact chapter, not the current one.
@MainActor @Test func aChapterVisitResolvesItsExactTargetAfterRepairing() async throws {
    let previous = ChapterVisitStub.makeClient(pairing: "before")
    let repaired = ChapterVisitStub.makeClient(pairing: "after")
    let ref = SessionRef(server: previous.endpoint.baseURL, id: "a")
    let next = try #require(rows(#"[{"id":"b","status":"idle","assistant":{"title":"Before","previous":"a"}}]"#).first)
    let visit = ChapterVisit(from: ref, next: next, pairing: previous.endpoint.pairing)
    #expect(visit.covered(on: previous.endpoint) == ref)
    #expect(visit.initial(on: previous.endpoint) == next)
    #expect(try await visit.resolve(on: previous) == next)
    #expect(visit.covered(on: repaired.endpoint) == nil)
    #expect(visit.initial(on: repaired.endpoint) == nil)
    let fetched = try await visit.resolve(on: repaired)
    #expect(fetched.id == "b")
    #expect(fetched.assistant?.title == "After")
}

private final class ChapterVisitStub: URLProtocol, @unchecked Sendable {
    static func makeClient(pairing: String) -> EvClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [ChapterVisitStub.self]
        return EvClient(
            fixtureEndpoint: Endpoint(
                baseURL: URL(string: "http://chapter-visit.invalid:7448")!,
                token: "",
                pairing: pairing
            ),
            configuration: config
        )
    }

    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        guard let url = request.url else { return }
        let exact = request.httpMethod == "GET" && url.path == "/v1/sessions/b"
        let json = exact
            ? #"{"id":"b","status":"idle","assistant":{"title":"After","previous":"a"}}"#
            : #"{"id":"c","status":"idle","assistant":{"title":"Current","previous":"b"}}"#
        let reply = HTTPURLResponse(
            url: url,
            statusCode: 200,
            httpVersion: nil,
            headerFields: ["Content-Type": "application/json"]
        )!
        client?.urlProtocol(self, didReceive: reply, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(json.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

/// A question the turn did not stop for: the row asks it, at rest or at work.
@Test(arguments: ["idle", "running"])
@MainActor func aRowAsksTheQuestionThatWaits(status: String) throws {
    let row = { (count: Int) in
        try JSONDecoder().decode(SessionInfo.self, from: Data(#"""
        {"id":"s","status":"\#(status)","activity":"reading",
         "waiting_question":{"count":\#(count),"text":"Use the **iPhone 17**?"}}
        """#.utf8))
    }
    #expect(try row(1).detail == "Asks: Use the iPhone 17?")
    #expect(try row(3).detail == "Asks: Use the iPhone 17? (and 2 more)")
    #expect(try row(1).glyph == "question")
}

/// Unsupported schedules are hidden; a transient read failure must leave a retry entry.
@MainActor @Test(arguments: [200, 404, 503])
func scheduleMenuSeparatesUnsupportedFromRetryableDiscovery(status: Int) async {
    let model = SessionSchedules(client: ScheduleDiscoveryStub.makeClient(status: status), session: "s")
    #expect(!model.canOpen)
    await model.refresh()
    #expect(model.canOpen == (status != 404))
    #expect((model.rows != nil) == (status == 200))
    #expect((model.notice != nil) == (status == 503))
}

@MainActor @Test func scheduleRetryCancellationPreservesDiscoveryFailure() async {
    let (client, entered) = HeldScheduleDiscoveryStub.makeClient()
    let model = SessionSchedules(client: client, session: "s")
    await model.refresh()
    let notice = model.notice
    #expect(notice != nil)
    let retry = Task { await model.refresh() }
    var iterator = entered.makeAsyncIterator()
    await iterator.next()
    #expect(model.busy)
    retry.cancel()
    // Reopening while the canceled read still owns the refresh slot.
    await model.refresh()
    await retry.value
    #expect(!model.busy)
    #expect(model.canOpen)
    #expect(model.rows == nil)
    #expect(model.notice == notice)
}

private final class HeldScheduleDiscoveryStub: URLProtocol, @unchecked Sendable {
    private static let lock = NSLock()
    private nonisolated(unsafe) static var calls = 0
    private nonisolated(unsafe) static var signal: AsyncStream<Void>.Continuation?

    static func makeClient() -> (EvClient, AsyncStream<Void>) {
        let (entered, signal) = AsyncStream<Void>.makeStream()
        lock.withLock {
            calls = 0
            self.signal = signal
        }
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [Self.self]
        let client = EvClient(
            fixtureEndpoint: Endpoint(baseURL: URL(string: "http://held-schedule.invalid")!, token: ""),
            configuration: config
        )
        return (client, entered)
    }

    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        let call = Self.lock.withLock {
            Self.calls += 1
            return Self.calls
        }
        if call > 1 {
            let signal = Self.lock.withLock { Self.signal }
            signal?.yield()
            signal?.finish()
            return
        }
        let reply = HTTPURLResponse(url: request.url!, statusCode: 503, httpVersion: nil, headerFields: nil)!
        client?.urlProtocol(self, didReceive: reply, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(#"{"error":"fixture unavailable"}"#.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

private final class ScheduleDiscoveryStub: URLProtocol, @unchecked Sendable {
    static func makeClient(status: Int) -> EvClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [ScheduleDiscoveryStub.self]
        return EvClient(
            fixtureEndpoint: Endpoint(baseURL: URL(string: "http://status-\(status).invalid")!, token: ""),
            configuration: config
        )
    }

    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        guard let url = request.url,
              let host = url.host(),
              let status = Int(host.dropFirst("status-".count).dropLast(".invalid".count)),
              let reply = HTTPURLResponse(
                  url: url, statusCode: status, httpVersion: nil,
                  headerFields: ["Content-Type": "application/json"]
              )
        else {
            client?.urlProtocol(self, didFailWithError: URLError(.badURL))
            return
        }
        let body = status == 200 ? #"{"schedules":[],"next_after":null}"# : #"{"error":"fixture unavailable"}"#
        client?.urlProtocol(self, didReceive: reply, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(body.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

private final class ChapterStatusStub: URLProtocol, @unchecked Sendable {
    static func makeClient() -> EvClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [ChapterStatusStub.self]
        return EvClient(
            fixtureEndpoint: Endpoint(baseURL: URL(string: "http://chapter.invalid:7448")!, token: ""),
            configuration: config
        )
    }

    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        guard let url = request.url, let reply = HTTPURLResponse(
            url: url, statusCode: 200, httpVersion: nil, headerFields: ["Content-Type": "application/json"]
        ) else { return }
        client?.urlProtocol(self, didReceive: reply, cacheStoragePolicy: .notAllowed)
        let json = #"{"id":"s","incarnation":"fixture","status":"closed","assistant":{"chapter":1}}"#
        client?.urlProtocol(self, didLoad: Data(json.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}
