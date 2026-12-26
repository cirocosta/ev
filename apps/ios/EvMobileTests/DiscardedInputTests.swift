@testable import ev
@testable import EvKit
import Foundation
import Testing

private final class DiscardedInputStub: URLProtocol, @unchecked Sendable {
    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        let id = request.url!.lastPathComponent
        let body = #"{"id":"\#(id)","seq":2,"lineage":"l","incarnation":"shown","status":"discarded","resolved_seq":3}"#
        let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(body.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

private func discardedInputClient() -> EvClient {
    let config = URLSessionConfiguration.ephemeral
    config.protocolClasses = [DiscardedInputStub.self]
    return EvClient(
        endpoint: Endpoint(baseURL: URL(string: "http://stub.test")!, token: ""),
        clientName: UUID().uuidString,
        configuration: config
    )
}

@MainActor @Test(arguments: [false, true])
func discardedLookupOffersEditNeverSameIDRetry(planPrompt: Bool) async throws {
    let receipts = Receipts()
    let model = try guardedModel(discardedInputClient(), receipts)
    var proof: SessionModel.PlanningReceipt?
    if planPrompt {
        model.receive(.named("l"))
        let frame = #"{"seq":2,"type":"planning","planning":{"enabled":true}}"#
        try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(frame.utf8))))
        model.receive(liveFrame())
        proof = .init(lineage: "l", sequence: 2)
    }
    let id = try #require(model.send("do this", mode: .queue, planningReceipt: proof))
    await receipts.settle(posts: 1)
    receipts.lose(id)
    for _ in 0 ..< 1000 where !model.failed(id) {
        try await Task.sleep(for: .milliseconds(1))
    }
    let discarded = try #require(model.outgoing.first)
    #expect(discarded.discarded && discarded.rejected && !discarded.acknowledged)
    model.retry(discarded)
    await Task.yield()
    #expect(receipts.posted == [id])
    let edit = try #require(model.takeBack(discarded))
    #expect(edit.text == "do this" && (planPrompt ? edit.planningReceipt == proof : edit.expectedPlanning == false))
    let next = try #require(model.send(edit.text, mode: .queue, planningReceipt: proof))
    #expect(next != id)
    await receipts.settle(posts: 2)
    receipts.deliver(next)
}

@MainActor @Test func discardedPlanLookupDoesNotStartImplementation() async throws {
    let client = discardedInputClient()
    let id = String(repeating: "a", count: 32)
    let info = try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"\#(id)","incarnation":"shown"}"#.utf8))
    var sent: [Data] = []
    let model = SessionModel(client: client, id: id, info: info, submit: { command in
        try sent.append(JSONEncoder().encode(command))
        if sent.count == 1 {
            throw URLError(.timedOut)
        }
    })
    model.supportsSessionInputs = true
    let file = try JSONDecoder().decode(
        FileContent.self,
        from: Data(#"{"path":"p","content":"plan","version":"v1"}"#.utf8)
    )
    await model.accept(plan: file)
    let original = try #require(model.handoff?.id)
    #expect(model.handoff?.phase == .discarded)
    #expect(sent.count == 1)
    await model.accept(plan: file)
    #expect(sent.count == 2)
    #expect(model.handoff?.id != original)
}

@MainActor @Test func discardedJournalEventEndsAcceptedPlanHandoff() async throws {
    let client = discardedInputClient()
    let id = String(repeating: "a", count: 32)
    let info = try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"\#(id)","incarnation":"shown"}"#.utf8))
    let model = SessionModel(client: client, id: id, info: info, submit: { _ in })
    model.supportsSessionInputs = true
    let start = #"{"seq":1,"type":"session","session":{"id":"\#(id)","incarnation":"shown"}}"#
    try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(start.utf8))))
    let file = try JSONDecoder().decode(
        FileContent.self,
        from: Data(#"{"path":"p","content":"plan","version":"v1"}"#.utf8)
    )
    await model.accept(plan: file)
    let input = try #require(model.handoff?.id)
    #expect(model.handoff?.phase == .settled, "acceptance does not assert that work started")
    let discard = #"{"seq":3,"type":"discard","discard":{"input":"\#(input)","reason":"withdrawn"}}"#
    try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(discard.utf8))))
    #expect(model.handoff?.phase == .discarded)
    await model.accept(plan: file)
    #expect(model.handoff?.id != input)
}

private final class HeldDiscardLookup: URLProtocol, @unchecked Sendable {
    private static let lock = NSLock()
    private static let gate = DispatchSemaphore(value: 0)
    private nonisolated(unsafe) static var waiting = false
    static var isWaiting: Bool {
        lock.withLock { waiting }
    }

    static func release() {
        gate.signal()
    }

    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        guard request.url!.path.contains("/inputs/") else {
            let response = HTTPURLResponse(url: request.url!, statusCode: 404, httpVersion: nil, headerFields: nil)!
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocolDidFinishLoading(self)
            return
        }
        Self.lock.withLock { Self.waiting = true }
        DispatchQueue.global().async { [self] in
            Self.gate.wait()
            let id = request.url!.lastPathComponent
            let body = #"{"id":"\#(id)","seq":2,"lineage":"l","incarnation":"shown","#
                + #""status":"discarded","resolved_seq":3}"#
            let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: Data(body.utf8))
            client?.urlProtocolDidFinishLoading(self)
        }
    }

    override func stopLoading() {}
}

@MainActor @Test func discardLookupRestoresItemPublishedDuringLookup() async throws {
    let config = URLSessionConfiguration.ephemeral
    config.protocolClasses = [HeldDiscardLookup.self]
    let client = try EvClient(
        endpoint: Endpoint(baseURL: #require(URL(string: "http://stub.test")), token: ""),
        clientName: UUID().uuidString,
        configuration: config
    )
    let receipts = Receipts()
    let sessionID = String(repeating: "a", count: 32)
    let id = String(repeating: "b", count: 32)
    let ref = SessionRef(server: client.endpoint.baseURL, id: sessionID)
    let firsts = FirstInputs(directory: FileManager.default.temporaryDirectory.appending(path: "held-first-\(UUID())"))
    try await firsts.keep(FirstInput(id: id, text: "recover this"), for: ref)
    let info = try JSONDecoder().decode(
        SessionInfo.self,
        from: Data(#"{"id":"\#(sessionID)","incarnation":"shown"}"#.utf8)
    )
    let model = SessionModel(
        client: client,
        id: sessionID,
        info: info,
        first: "recover this",
        firstID: id,
        firsts: firsts,
        submit: receipts.submit
    )
    model.supportsSessionInputs = true
    let follow = Task { await model.follow() }
    await receipts.settle(posts: 1)
    follow.cancel()
    await follow.value
    let session = #"{"seq":1,"type":"session","session":{"id":"\#(sessionID)","incarnation":"shown"}}"#
    try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(session.utf8))))
    model.receive(liveFrame())
    receipts.lose(id)
    for _ in 0 ..< 1000 where !HeldDiscardLookup.isWaiting {
        try await Task.sleep(for: .milliseconds(1))
    }
    #expect(HeldDiscardLookup.isWaiting)
    try model.receive(recordedInput(id, seq: 2))
    #expect(model.outgoing.isEmpty)
    #expect(await firsts.pending(ref)?.input.id == id)
    HeldDiscardLookup.release()
    for _ in 0 ..< 1000 where model.outgoing.first?.discarded != true {
        try await Task.sleep(for: .milliseconds(1))
    }
    let item = try #require(model.outgoing.first)
    #expect(item.discarded && item.id == id && item.text == "recover this")
    #expect(await firsts.pending(ref)?.input.id == id)
    #expect(model.takeBack(item)?.text == "recover this")
}
