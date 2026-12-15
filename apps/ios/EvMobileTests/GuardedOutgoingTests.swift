@testable import ev
@testable import EvKit
import Foundation
import Testing

private final class InputLookupStub: URLProtocol, @unchecked Sendable {
    private static let lock = NSLock()
    private nonisolated(unsafe) static var replies: [String: (Int, String)] = [:]
    private nonisolated(unsafe) static var counts: [String: Int] = [:]
    private nonisolated(unsafe) static var posts: [String: Int] = [:]

    static func client(status: Int, incarnation: String?) -> EvClient {
        let name = UUID().uuidString
        lock.withLock { replies[name] = (status, incarnation ?? "") }
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [InputLookupStub.self]
        return EvClient(endpoint: Endpoint(baseURL: URL(string: "http://stub.test")!, token: ""),
                        clientName: name, configuration: config)
    }
    static func count(_ client: EvClient) -> Int { lock.withLock { counts[client.clientName, default: 0] } }
    static func postCount(_ client: EvClient) -> Int { lock.withLock { posts[client.clientName, default: 0] } }
    override static func canInit(with _: URLRequest) -> Bool { true }
    override static func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        let name = request.value(forHTTPHeaderField: "X-Ev-Client") ?? ""
        if request.httpMethod == "POST" {
            let number = Self.lock.withLock { () -> Int in
                Self.posts[name, default: 0] += 1
                return Self.posts[name, default: 0]
            }
            let kind = Self.lock.withLock { Self.replies[name]?.1 }
            let malformed = kind == "malformed"
            let status = malformed ? 200 : (kind == "not_controller" ? 409 : (number == 1 ? 503 : 409))
            let body = malformed ? #"{"seq":2}"# : (status == 503 ? #"{"code":"unavailable"}"# : #"{"code":"not_controller"}"#)
            let response = HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil, headerFields: nil)!
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: Data(body.utf8))
            client?.urlProtocolDidFinishLoading(self)
            return
        }
        let (status, life) = Self.lock.withLock { () -> (Int, String) in
            Self.counts[name, default: 0] += 1
            return Self.replies[name] ?? (500, "")
        }
        let id = request.url!.lastPathComponent
        let body = #"{"id":"\#(id)","seq":2,"lineage":"l","incarnation":"\#(life)","status":"queued"}"#
        let response = HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil, headerFields: nil)!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(body.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }
    override func stopLoading() {}
}

@MainActor
private func guardedModel(_ client: EvClient, _ receipts: Receipts) throws -> SessionModel {
    let id = String(repeating: "a", count: 32)
    let info = try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"\#(id)","incarnation":"metadata"}"#.utf8))
    let model = SessionModel(client: client, id: id, info: info, submit: receipts.submit)
    model.supportsSessionInputs = true
    let start = #"{"seq":1,"type":"session","session":{"id":"\#(id)","incarnation":"shown"}}"#
    model.receive(.event(try JSONDecoder().decode(Event.self, from: Data(start.utf8))))
    model.receive(liveFrame())
    return model
}

@MainActor @Test func guardedRetryKeepsTheDisplayedLife() async throws {
    let receipts = Receipts()
    let client = InputLookupStub.client(status: 404, incarnation: nil)
    let model = try guardedModel(client, receipts)
    let id = try #require(model.send("hello", mode: .queue))
    await receipts.settle(posts: 1)
    receipts.lose(id)
    while !model.failed(id) { await Task.yield() }
    #expect(receipts.incarnations == ["shown"])
    #expect(model.outgoing.first?.uncertain == true)
    model.supportsSessionInputs = false
    model.retry(try #require(model.outgoing.first))
    while !model.failed(id) { await Task.yield() }
    #expect(receipts.posted == [id])
    model.supportsSessionInputs = true
    model.retry(try #require(model.outgoing.first))
    await receipts.settle(posts: 2)
    #expect(receipts.incarnations == ["shown", "shown"])
    receipts.reject(id)
    while !model.failed(id) { await Task.yield() }
    #expect(model.outgoing.first?.rejected == false)
    #expect(InputLookupStub.count(client) == 2)
}

@MainActor @Test(arguments: ["shown", "other", ""])
func ambiguousSendRequiresMatchingLife(life: String) async throws {
    let receipts = Receipts()
    let client = InputLookupStub.client(status: 200, incarnation: life)
    let model = try guardedModel(client, receipts)
    let id = try #require(model.send("hello", mode: .queue))
    await receipts.settle(posts: 1)
    receipts.lose(id)
    while model.outgoing.first?.failure == nil && model.outgoing.first?.acknowledged != true { await Task.yield() }
    #expect(model.outgoing.first?.acknowledged == (life == "shown"))
    #expect(model.outgoing.first?.uncertain == (life != "shown"))
    #expect(InputLookupStub.count(client) == 1)
}

@MainActor @Test func uncertainRetryDoesNotClaimControl() async throws {
    let client = InputLookupStub.client(status: 404, incarnation: nil)
    let id = String(repeating: "a", count: 32)
    let info = try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"\#(id)","incarnation":"life"}"#.utf8))
    let model = SessionModel(client: client, id: id, info: info)
    model.supportsSessionInputs = true
    let input = try #require(model.send("hello", mode: .queue))
    while !model.failed(input) { await Task.yield() }
    model.retry(try #require(model.outgoing.first))
    while !model.failed(input) { await Task.yield() }
    #expect(InputLookupStub.postCount(client) == 2)
    #expect(model.outgoing.first?.uncertain == true)
}

@MainActor @Test func firstGuardSurvivesStorageAndPhotoAttachment() async throws {
    let client = InputLookupStub.client(status: 404, incarnation: nil)
    let sessionID = String(repeating: "a", count: 32)
    let inputID = String(repeating: "b", count: 32)
    let ref = SessionRef(server: client.endpoint.baseURL, id: sessionID)
    let directory = FileManager.default.temporaryDirectory.appending(path: "first-guard-\(UUID())")
    let firsts = FirstInputs(directory: directory)
    try await firsts.keep(FirstInput(id: inputID, text: "hello"), for: ref)
    let info = try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"\#(sessionID)","incarnation":"original"}"#.utf8))
    let receipts = Receipts()
    let model = SessionModel(client: client, id: sessionID, info: info, first: "hello", firstID: inputID,
                             firsts: firsts, submit: receipts.submit)
    model.supportsSessionInputs = true
    let follow = Task { await model.follow() }
    await receipts.settle(posts: 1)
    follow.cancel()
    #expect(await FirstInputs(directory: directory).pending(ref)?.input.expectedIncarnation == "original")
    try await firsts.attach([], to: inputID, at: ref)
    #expect(await FirstInputs(directory: directory).pending(ref)?.input.expectedIncarnation == "original")
    receipts.lose(inputID)
}

@MainActor @Test(arguments: ["original", "replacement"])
func recoveredGuardNeverTargetsReplacement(life: String) async throws {
    let client = InputLookupStub.client(status: 404, incarnation: nil)
    let sessionID = String(repeating: "a", count: 32)
    let inputID = String(repeating: "b", count: 32)
    let ref = SessionRef(server: client.endpoint.baseURL, id: sessionID)
    let firsts = FirstInputs(directory: FileManager.default.temporaryDirectory.appending(path: "first-guard-\(UUID())"))
    try await firsts.keep(FirstInput(id: inputID, text: "hello", expectedIncarnation: "original"), for: ref)
    let receipts = Receipts()
    let model = SessionModel(client: client, id: sessionID, info: nil, recovers: true, firsts: firsts, submit: receipts.submit)
    model.supportsSessionInputs = true
    let event = #"{"seq":1,"type":"session","session":{"id":"\#(sessionID)","incarnation":"\#(life)"}}"#
    model.receive(.event(try JSONDecoder().decode(Event.self, from: Data(event.utf8))))
    model.receive(liveFrame())
    for _ in 0 ..< 1000 where model.recovered == nil { try await Task.sleep(for: .milliseconds(1)) }
    #expect(model.recovered?.expectedIncarnation == "original")
    model.sendRecovered()
    for _ in 0 ..< 1000 where receipts.posted.isEmpty && model.outgoing.first?.failure == nil {
        try await Task.sleep(for: .milliseconds(1))
    }
    if life == "original" {
        #expect(InputLookupStub.count(client) == 1)
        #expect(receipts.incarnations == ["original"])
        receipts.reject(inputID)
    } else {
        #expect(receipts.posted.isEmpty)
        #expect(InputLookupStub.count(client) == 0)
        #expect(model.outgoing.first?.uncertain == true)
    }
}

@MainActor @Test func recoveredGuardRequiresCapability() async throws {
    let client = InputLookupStub.client(status: 404, incarnation: nil)
    let sessionID = String(repeating: "a", count: 32)
    let inputID = String(repeating: "b", count: 32)
    let ref = SessionRef(server: client.endpoint.baseURL, id: sessionID)
    let firsts = FirstInputs(directory: FileManager.default.temporaryDirectory.appending(path: "first-guard-\(UUID())"))
    try await firsts.keep(FirstInput(id: inputID, text: "hello", expectedIncarnation: "original"), for: ref)
    let receipts = Receipts()
    let model = SessionModel(client: client, id: sessionID, info: nil, recovers: true, firsts: firsts, submit: receipts.submit)
    model.receive(liveFrame())
    for _ in 0 ..< 1000 where model.recovered == nil { try await Task.sleep(for: .milliseconds(1)) }
    model.sendRecovered()
    for _ in 0 ..< 1000 where model.outgoing.first?.failure == nil { try await Task.sleep(for: .milliseconds(1)) }
    #expect(receipts.posted.isEmpty)
    #expect(model.outgoing.first?.expectedIncarnation == "original")
    #expect(model.outgoing.first?.uncertain == true)
}

@MainActor @Test func recoveredGuardLookupSettlesWithoutPosting() async throws {
    let client = InputLookupStub.client(status: 200, incarnation: "original")
    let sessionID = String(repeating: "a", count: 32)
    let inputID = String(repeating: "b", count: 32)
    let ref = SessionRef(server: client.endpoint.baseURL, id: sessionID)
    let firsts = FirstInputs(directory: FileManager.default.temporaryDirectory.appending(path: "first-guard-\(UUID())"))
    try await firsts.keep(FirstInput(id: inputID, text: "hello", expectedIncarnation: "original"), for: ref)
    let receipts = Receipts()
    let model = SessionModel(client: client, id: sessionID, info: nil, recovers: true, firsts: firsts, submit: receipts.submit)
    model.supportsSessionInputs = true
    let event = #"{"seq":1,"type":"session","session":{"id":"\#(sessionID)","incarnation":"original"}}"#
    model.receive(.event(try JSONDecoder().decode(Event.self, from: Data(event.utf8))))
    model.receive(liveFrame())
    for _ in 0 ..< 1000 where model.recovered == nil { try await Task.sleep(for: .milliseconds(1)) }
    model.sendRecovered()
    for _ in 0 ..< 1000 where model.outgoing.first?.acknowledged != true { try await Task.sleep(for: .milliseconds(1)) }
    #expect(model.outgoing.first?.acknowledged == true)
    #expect(receipts.posted.isEmpty)
    #expect(await firsts.pending(ref) == nil)
}

@MainActor @Test func malformedGuardedReceiptKeepsFirstInput() async throws {
    let client = InputLookupStub.client(status: 404, incarnation: "malformed")
    let sessionID = String(repeating: "a", count: 32)
    let inputID = String(repeating: "b", count: 32)
    let ref = SessionRef(server: client.endpoint.baseURL, id: sessionID)
    let firsts = FirstInputs(directory: FileManager.default.temporaryDirectory.appending(path: "first-guard-\(UUID())"))
    try await firsts.keep(FirstInput(id: inputID, text: "hello"), for: ref)
    let info = try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"\#(sessionID)","incarnation":"original"}"#.utf8))
    let model = SessionModel(client: client, id: sessionID, info: info, first: "hello", firstID: inputID, firsts: firsts)
    model.supportsSessionInputs = true
    let follow = Task { await model.follow() }
    for _ in 0 ..< 1000 where !model.failed(inputID) { try await Task.sleep(for: .milliseconds(1)) }
    follow.cancel()
    #expect(model.outgoing.first?.uncertain == true)
    #expect(model.outgoing.first?.acknowledged == false)
    #expect(await firsts.pending(ref)?.input.expectedIncarnation == "original")
}

@MainActor @Test func modernInputWithoutIncarnationCannotBeDowngraded() async throws {
    let client = InputLookupStub.client(status: 404, incarnation: nil)
    let receipts = Receipts()
    let model = SessionModel(client: client, id: String(repeating: "a", count: 32), info: nil, submit: receipts.submit)
    model.supportsSessionInputs = true
    model.receive(liveFrame())
    let id = try #require(model.send("hello", mode: .queue))
    for _ in 0 ..< 1000 where !model.failed(id) { try await Task.sleep(for: .milliseconds(1)) }
    #expect(model.failed(id))
    #expect(receipts.posted.isEmpty)
    model.supportsSessionInputs = false
    model.retry(try #require(model.outgoing.first))
    for _ in 0 ..< 1000 where !model.failed(id) { try await Task.sleep(for: .milliseconds(1)) }
    #expect(model.failed(id))
    #expect(receipts.posted.isEmpty)
}

@MainActor @Test func lateReceiptCannotAcknowledgeAnotherIncarnation() async throws {
    let receipts = Receipts()
    let model = try guardedModel(InputLookupStub.client(status: 404, incarnation: nil), receipts)
    let id = try #require(model.send("hello", mode: .queue))
    await receipts.settle(posts: 1)
    model.receive(.reset)
    let event = #"{"seq":1,"type":"session","session":{"id":"s","incarnation":"replacement"}}"#
    model.receive(.event(try JSONDecoder().decode(Event.self, from: Data(event.utf8))))
    model.receive(liveFrame())
    receipts.deliver(id)
    for _ in 0 ..< 1000 where !model.failed(id) { try await Task.sleep(for: .milliseconds(1)) }
    #expect(model.outgoing.first?.acknowledged == false)
    #expect(model.outgoing.first?.uncertain == true)
}

@MainActor @Test func guardedFirstRefusalDoesNotFallBackToBareClaim() async throws {
    let client = InputLookupStub.client(status: 404, incarnation: "not_controller")
    let id = String(repeating: "a", count: 32)
    let info = try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"\#(id)","incarnation":"life"}"#.utf8))
    let model = SessionModel(client: client, id: id, info: info)
    model.supportsSessionInputs = true
    let input = try #require(model.send("hello", mode: .queue))
    for _ in 0 ..< 1000 where !model.failed(input) { try await Task.sleep(for: .milliseconds(1)) }
    #expect(model.failed(input))
    #expect(InputLookupStub.postCount(client) == 2)
}

@MainActor @Test func unknownCapabilityFailsClosedForOrdinaryAndRestoredInputs() async throws {
    let client = InputLookupStub.client(status: 404, incarnation: nil)
    let sessionID = String(repeating: "a", count: 32)
    let ref = SessionRef(server: client.endpoint.baseURL, id: sessionID)
    let receipts = Receipts()
    let firsts = FirstInputs(directory: FileManager.default.temporaryDirectory.appending(path: "first-unknown-\(UUID())"))
    let model = SessionModel(client: client, id: sessionID, info: nil, firsts: firsts, submit: receipts.submit)
    model.supportsSessionInputs = nil
    let id = try #require(model.send("hello", mode: .queue))
    for _ in 0 ..< 1000 where !model.failed(id) { try await Task.sleep(for: .milliseconds(1)) }
    #expect(model.failed(id) && receipts.posted.isEmpty)
    let restoredID = String(repeating: "b", count: 32)
    try await firsts.keep(FirstInput(id: restoredID, text: "restore"), for: ref)
    let restored = SessionModel(client: client, id: sessionID, info: nil, recovers: true, firsts: firsts, submit: receipts.submit)
    restored.supportsSessionInputs = nil
    restored.receive(liveFrame())
    for _ in 0 ..< 1000 where restored.recovered == nil { try await Task.sleep(for: .milliseconds(1)) }
    restored.sendRecovered()
    for _ in 0 ..< 1000 where !restored.failed(restoredID) { try await Task.sleep(for: .milliseconds(1)) }
    #expect(restored.failed(restoredID) && receipts.posted.isEmpty)
}

@MainActor @Test func unknownCapabilityKeepsRecoveredPhotosWithoutUploading() async throws {
    let client = InputLookupStub.client(status: 404, incarnation: nil)
    let id = String(repeating: "a", count: 32)
    let input = String(repeating: "b", count: 32)
    let ref = SessionRef(server: client.endpoint.baseURL, id: id)
    let firsts = FirstInputs(directory: FileManager.default.temporaryDirectory.appending(path: "first-photos-\(UUID())"))
    let photo = StagedPhoto(bytes: Data([1, 2, 3]), mime: "image/png")
    try await firsts.keep(FirstInput(id: input, text: "", photos: [photo]), for: ref)
    let model = SessionModel(client: client, id: id, info: nil, recovers: true, firsts: firsts, submit: Receipts().submit)
    model.supportsSessionInputs = nil
    model.receive(liveFrame())
    for _ in 0 ..< 1000 where model.recovered == nil { try await Task.sleep(for: .milliseconds(1)) }
    model.sendRecovered()
    #expect(model.recovered?.id == input)
    #expect(!model.uploadingRecovered)
    #expect(InputLookupStub.postCount(client) == 0)
}

@MainActor @Test func planPromptLookupRequiresFrozenLineage() async throws {
    let receipts = Receipts()
    let model = try guardedModel(InputLookupStub.client(status: 200, incarnation: "shown"), receipts)
    model.receive(.named("original-lineage"))
    let frame = #"{"seq":2,"type":"planning","planning":{"enabled":true}}"#
    model.receive(.event(try JSONDecoder().decode(Event.self, from: Data(frame.utf8))))
    model.receive(liveFrame())
    let proof = SessionModel.PlanningReceipt(lineage: "original-lineage", sequence: 2)
    let input = try #require(model.send("plan this", mode: .queue, planningReceipt: proof))
    await receipts.settle(posts: 1)
    receipts.lose(input)
    for _ in 0 ..< 1000 where !model.failed(input) { try await Task.sleep(for: .milliseconds(1)) }
    #expect(model.outgoing.first?.uncertain == true)
    #expect(model.outgoing.first?.acknowledged == false)
}

private final class DiscardedInputStub: URLProtocol, @unchecked Sendable {
    override static func canInit(with _: URLRequest) -> Bool { true }
    override static func canonicalRequest(for request: URLRequest) -> URLRequest { request }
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
    return EvClient(endpoint: Endpoint(baseURL: URL(string: "http://stub.test")!, token: ""),
                    clientName: UUID().uuidString, configuration: config)
}

@MainActor @Test(arguments: [false, true])
func discardedLookupOffersEditNeverSameIDRetry(planPrompt: Bool) async throws {
    let receipts = Receipts()
    let model = try guardedModel(discardedInputClient(), receipts)
    var proof: SessionModel.PlanningReceipt?
    if planPrompt {
        model.receive(.named("l"))
        let frame = #"{"seq":2,"type":"planning","planning":{"enabled":true}}"#
        model.receive(.event(try JSONDecoder().decode(Event.self, from: Data(frame.utf8))))
        model.receive(liveFrame())
        proof = .init(lineage: "l", sequence: 2)
    }
    let id = try #require(model.send("do this", mode: .queue, planningReceipt: proof))
    await receipts.settle(posts: 1)
    receipts.lose(id)
    for _ in 0 ..< 1000 where !model.failed(id) { try await Task.sleep(for: .milliseconds(1)) }
    let discarded = try #require(model.outgoing.first)
    #expect(discarded.discarded && discarded.rejected && !discarded.acknowledged)
    model.retry(discarded)
    await Task.yield()
    #expect(receipts.posted == [id])
    let edit = try #require(model.takeBack(discarded))
    #expect(edit.text == "do this" && edit.planningReceipt == proof)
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
        sent.append(try JSONEncoder().encode(command))
        if sent.count == 1 { throw URLError(.timedOut) }
    })
    model.supportsSessionInputs = true
    let file = try JSONDecoder().decode(FileContent.self, from: Data(#"{"path":"p","content":"plan","version":"v1"}"#.utf8))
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
    model.receive(.event(try JSONDecoder().decode(Event.self, from: Data(start.utf8))))
    let file = try JSONDecoder().decode(FileContent.self, from: Data(#"{"path":"p","content":"plan","version":"v1"}"#.utf8))
    await model.accept(plan: file)
    let input = try #require(model.handoff?.id)
    #expect(model.handoff?.phase == .settled, "acceptance does not assert that work started")
    let discard = #"{"seq":3,"type":"discard","discard":{"input":"\#(input)","reason":"withdrawn"}}"#
    model.receive(.event(try JSONDecoder().decode(Event.self, from: Data(discard.utf8))))
    #expect(model.handoff?.phase == .discarded)
    await model.accept(plan: file)
    #expect(model.handoff?.id != input)
}

private final class HeldDiscardLookup: URLProtocol, @unchecked Sendable {
    private static let lock = NSLock()
    private static let gate = DispatchSemaphore(value: 0)
    private nonisolated(unsafe) static var waiting = false
    static var isWaiting: Bool { lock.withLock { waiting } }
    static func release() { gate.signal() }
    override static func canInit(with _: URLRequest) -> Bool { true }
    override static func canonicalRequest(for request: URLRequest) -> URLRequest { request }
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
            let body = #"{"id":"\#(id)","seq":2,"lineage":"l","incarnation":"shown","status":"discarded","resolved_seq":3}"#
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
    let client = EvClient(endpoint: Endpoint(baseURL: URL(string: "http://stub.test")!, token: ""),
                          clientName: UUID().uuidString, configuration: config)
    let receipts = Receipts()
    let sessionID = String(repeating: "a", count: 32)
    let id = String(repeating: "b", count: 32)
    let ref = SessionRef(server: client.endpoint.baseURL, id: sessionID)
    let firsts = FirstInputs(directory: FileManager.default.temporaryDirectory.appending(path: "held-first-\(UUID())"))
    try await firsts.keep(FirstInput(id: id, text: "recover this"), for: ref)
    let info = try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"\#(sessionID)","incarnation":"shown"}"#.utf8))
    let model = SessionModel(client: client, id: sessionID, info: info, first: "recover this", firstID: id, firsts: firsts, submit: receipts.submit)
    model.supportsSessionInputs = true
    let follow = Task { await model.follow() }
    await receipts.settle(posts: 1)
    follow.cancel()
    await follow.value
    let session = #"{"seq":1,"type":"session","session":{"id":"\#(sessionID)","incarnation":"shown"}}"#
    model.receive(.event(try JSONDecoder().decode(Event.self, from: Data(session.utf8))))
    model.receive(liveFrame())
    receipts.lose(id)
    for _ in 0 ..< 1000 where !HeldDiscardLookup.isWaiting { try await Task.sleep(for: .milliseconds(1)) }
    #expect(HeldDiscardLookup.isWaiting)
    try model.receive(recordedInput(id, seq: 2))
    #expect(model.outgoing.isEmpty)
    #expect(await firsts.pending(ref)?.input.id == id)
    HeldDiscardLookup.release()
    for _ in 0 ..< 1000 where model.outgoing.first?.discarded != true { try await Task.sleep(for: .milliseconds(1)) }
    let item = try #require(model.outgoing.first)
    #expect(item.discarded && item.id == id && item.text == "recover this")
    #expect(await firsts.pending(ref)?.input.id == id)
    #expect(model.takeBack(item)?.text == "recover this")
}
