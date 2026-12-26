@testable import ev
@testable import EvKit
import Foundation
import Testing

@MainActor @Test func retryKeepsIdentityKnownBeforeCapability() async throws {
    let receipts = Receipts()
    let model = session(receipts)
    model.supportsSessionInputs = nil
    let id = try #require(model.send("hello", mode: .queue))
    defer { receipts.deliver(id) }
    #expect(model.outgoing.first?.expectedIncarnation == "fixture")
    try await requireFailure(model, id)
    #expect(receipts.posted.isEmpty)
    model.supportsSessionInputs = true
    try model.retry(#require(model.outgoing.first))
    await receipts.settle(posts: 1)
    #expect(receipts.posted == [id])
    #expect(receipts.incarnations == ["fixture"])
    receipts.deliver(id)
}

@MainActor @Test func retryNeverMovesAnUnsentInputToAReplacement() async throws {
    let receipts = Receipts()
    let client = CapabilityAndPhotoStub.client()
    CapabilityAndPhotoStub.set(true, for: client)
    CapabilityAndPhotoStub.holdNextInfo(client)
    defer { CapabilityAndPhotoStub.release(client) }
    let model = SessionModel(client: client, id: "s", info: fixtureInfo(), submit: receipts.submit)
    fixtureLife(model)
    model.receive(.named("l"))
    model.receive(liveFrame())
    let verification = Task { await model.resolveSessionInputs(force: true) }
    defer { verification.cancel() }
    try #require(
        await waitForDelivery { CapabilityAndPhotoStub.isHeld(client) },
        "capability request did not start"
    )
    let id = try #require(model.send("hello", mode: .queue))
    defer { receipts.deliver(id) }
    try await requireFailure(model, id)
    model.receive(.reset)
    fixtureReady(model, incarnation: "replacement")
    CapabilityAndPhotoStub.release(client)
    await verification.value
    try model.retry(#require(model.outgoing.first))
    try await requireFailure(model, id)
    #expect(receipts.posted.isEmpty)
    #expect(model.outgoing.first?.expectedIncarnation == "fixture")
}

@MainActor @Test func anInputCreatedWithoutIdentityCannotBindOnRetry() async throws {
    let receipts = Receipts()
    let client = CapabilityAndPhotoStub.client()
    let model = SessionModel(client: client, id: "s", info: nil, submit: receipts.submit)
    model.receive(.named("l"))
    model.receive(liveFrame())
    let id = try #require(model.send("hello", mode: .queue))
    defer { receipts.deliver(id) }
    try await requireFailure(model, id)
    fixtureReady(model)
    try model.retry(#require(model.outgoing.first))
    try await requireFailure(model, id)
    #expect(receipts.posted.isEmpty)
    #expect(model.outgoing.first?.expectedIncarnation == nil)
    #expect(model.outgoing.first?.rejected == true)
}

@MainActor @Test func selectedMetadataMustMatchWhenTranscriptHasNoIdentity() {
    let model = SessionModel(
        client: CapabilityAndPhotoStub.client(),
        id: "s",
        info: fixtureInfo(),
        submit: Receipts().submit
    )
    model.supportsSessionInputs = true
    #expect(model.inputAvailable("fixture"))
    #expect(!model.inputAvailable("replacement"))
}

final class InputLookupStub: URLProtocol, @unchecked Sendable {
    private static let lock = NSLock()
    private nonisolated(unsafe) static var replies: [String: (Int, String)] = [:]
    private nonisolated(unsafe) static var counts: [String: Int] = [:]
    private nonisolated(unsafe) static var posts: [String: Int] = [:]

    static func client(status: Int, incarnation: String?, baseURL: URL = URL(string: "http://stub.test")!) -> EvClient {
        let name = UUID().uuidString
        lock.withLock { replies[name] = (status, incarnation ?? "") }
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [InputLookupStub.self]
        return EvClient(
            endpoint: Endpoint(baseURL: baseURL, token: ""),
            clientName: name,
            configuration: config
        )
    }

    static func count(_ client: EvClient) -> Int {
        lock.withLock { counts[client.clientName, default: 0] }
    }

    static func postCount(_ client: EvClient) -> Int {
        lock.withLock { posts[client.clientName, default: 0] }
    }

    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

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
            let body = malformed ? #"{"seq":2}"# :
                (status == 503 ? #"{"code":"unavailable"}"# : #"{"code":"not_controller"}"#)
            let response = HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil, headerFields: nil)!
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: Data(body.utf8))
            client?.urlProtocolDidFinishLoading(self)
            return
        }
        let (status, life) = Self.lock.withLock { () -> (Int, String) in
            if request.url?.path != "/v1/info" {
                Self.counts[name, default: 0] += 1
            }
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
func guardedModel(_ client: EvClient, _ receipts: Receipts) throws -> SessionModel {
    let id = String(repeating: "a", count: 32)
    let info = try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"\#(id)","incarnation":"metadata"}"#.utf8))
    let model = SessionModel(client: client, id: id, info: info, submit: receipts.submit)
    model.supportsSessionInputs = true
    let start = #"{"seq":1,"type":"session","session":{"id":"\#(id)","incarnation":"shown"}}"#
    try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(start.utf8))))
    model.receive(.named("l"))
    model.receive(liveFrame())
    return model
}

@MainActor @Test func guardedRetryKeepsTheDisplayedLife() async throws {
    let receipts = Receipts()
    let client = InputLookupStub.client(status: 404, incarnation: nil)
    let model = try guardedModel(client, receipts)
    let id = try #require(model.send("hello", mode: .queue))
    defer { receipts.deliver(id) }
    await receipts.settle(posts: 1)
    receipts.lose(id)
    try await requireFailure(model, id)
    #expect(receipts.incarnations == ["shown"])
    #expect(model.outgoing.first?.uncertain == true)
    model.supportsSessionInputs = false
    try model.retry(#require(model.outgoing.first))
    try await requireFailure(model, id)
    #expect(receipts.posted == [id])
    model.supportsSessionInputs = true
    try model.retry(#require(model.outgoing.first))
    await receipts.settle(posts: 2)
    #expect(receipts.incarnations == ["shown", "shown"])
    receipts.reject(id)
    try await requireFailure(model, id)
    #expect(model.outgoing.first?.rejected == false)
    #expect(InputLookupStub.count(client) == 2)
}

@MainActor @Test(arguments: ["shown", "other", ""])
func ambiguousSendRequiresMatchingLife(life: String) async throws {
    let receipts = Receipts()
    let client = InputLookupStub.client(status: 200, incarnation: life)
    let model = try guardedModel(client, receipts)
    let id = try #require(model.send("hello", mode: .queue))
    defer { receipts.deliver(id) }
    await receipts.settle(posts: 1)
    receipts.lose(id)
    try #require(await waitForDelivery {
        model.outgoing.first?.failure != nil || model.outgoing.first?.acknowledged == true
    }, "lookup did not settle")
    #expect(model.outgoing.first?.acknowledged == (life == "shown"))
    #expect(model.outgoing.first?.uncertain == (life != "shown"))
    #expect(InputLookupStub.count(client) == 1)
}

@MainActor @Test func uncertainRetryDoesNotClaimControl() async throws {
    let client = InputLookupStub.client(status: 404, incarnation: nil)
    let id = String(repeating: "a", count: 32)
    let info = try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"\#(id)","incarnation":"life"}"#.utf8))
    let model = SessionModel(client: client, id: id, info: info)
    fixtureLife(model, incarnation: "life")
    model.receive(.named("l"))
    model.receive(liveFrame())
    let input = try #require(model.send("hello", mode: .queue))
    try await requireFailure(model, input)
    try model.retry(#require(model.outgoing.first))
    try await requireFailure(model, input)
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
    let info = try JSONDecoder().decode(
        SessionInfo.self,
        from: Data(#"{"id":"\#(sessionID)","incarnation":"original"}"#.utf8)
    )
    let receipts = Receipts()
    defer { receipts.deliver(inputID) }
    let model = SessionModel(
        client: client,
        id: sessionID,
        info: info,
        first: "hello",
        firstID: inputID,
        firsts: firsts,
        submit: receipts.submit
    )
    model.supportsSessionInputs = true
    let follow = Task { await model.follow() }
    defer { follow.cancel() }
    await receipts.settle(posts: 1)
    follow.cancel()
    #expect(await FirstInputs(directory: directory).pending(ref)?.input.expectedIncarnation == "original")
    try await firsts.attach([], to: inputID, life: "original", at: ref, pairing: "")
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
    defer { receipts.deliver(inputID) }
    let model = SessionModel(
        client: client,
        id: sessionID,
        info: nil,
        recovers: true,
        firsts: firsts,
        submit: receipts.submit
    )
    model.supportsSessionInputs = true
    let event = #"{"seq":1,"type":"session","session":{"id":"\#(sessionID)","incarnation":"\#(life)"}}"#
    try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(event.utf8))))
    model.receive(liveFrame())
    try #require(await waitForDelivery { model.recovered != nil }, "input was not recovered")
    let recovered = try #require(model.recovered)
    #expect(recovered.expectedIncarnation == "original")
    #expect(model.needsNewDraft(recovered) == (life != "original"))
    model.sendRecovered()
    if life == "original" {
        await receipts.settle(posts: 1)
        #expect(InputLookupStub.count(client) == 1)
        #expect(receipts.incarnations == ["original"])
        receipts.reject(inputID)
    } else {
        #expect(model.outgoing.isEmpty)
        #expect(receipts.posted.isEmpty)
        #expect(InputLookupStub.count(client) == 0)
        #expect(model.recovered == recovered)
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
    defer { receipts.deliver(inputID) }
    let model = SessionModel(
        client: client,
        id: sessionID,
        info: nil,
        recovers: true,
        firsts: firsts,
        submit: receipts.submit
    )
    model.receive(liveFrame())
    try #require(await waitForDelivery { model.recovered != nil }, "input was not recovered")
    model.sendRecovered()
    try #require(await waitForDelivery { model.outgoing.first?.failure != nil }, "input did not fail")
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
    defer { receipts.deliver(inputID) }
    let model = SessionModel(
        client: client,
        id: sessionID,
        info: nil,
        recovers: true,
        firsts: firsts,
        submit: receipts.submit
    )
    model.supportsSessionInputs = true
    let event = #"{"seq":1,"type":"session","session":{"id":"\#(sessionID)","incarnation":"original"}}"#
    try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(event.utf8))))
    model.receive(liveFrame())
    try #require(await waitForDelivery { model.recovered != nil }, "input was not recovered")
    model.sendRecovered()
    try #require(await waitForDelivery { model.outgoing.first?.acknowledged == true }, "input was not acknowledged")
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
    let info = try JSONDecoder().decode(
        SessionInfo.self,
        from: Data(#"{"id":"\#(sessionID)","incarnation":"original"}"#.utf8)
    )
    let model = SessionModel(
        client: client,
        id: sessionID,
        info: info,
        first: "hello",
        firstID: inputID,
        firsts: firsts
    )
    model.supportsSessionInputs = true
    let follow = Task { await model.follow() }
    defer { follow.cancel() }
    try await requireFailure(model, inputID)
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
    model.receive(.named("l"))
    model.receive(liveFrame())
    let id = try #require(model.send("hello", mode: .queue))
    defer { receipts.deliver(id) }
    try await requireFailure(model, id)
    #expect(model.failed(id))
    #expect(receipts.posted.isEmpty)
    model.supportsSessionInputs = false
    try model.retry(#require(model.outgoing.first))
    try await requireFailure(model, id)
    #expect(model.failed(id))
    #expect(receipts.posted.isEmpty)
}

@MainActor @Test func lateReceiptCannotAcknowledgeAnotherIncarnation() async throws {
    let receipts = Receipts()
    let model = try guardedModel(InputLookupStub.client(status: 404, incarnation: nil), receipts)
    let id = try #require(model.send("hello", mode: .queue))
    defer { receipts.deliver(id) }
    await receipts.settle(posts: 1)
    model.receive(.reset)
    let event = #"{"seq":1,"type":"session","session":{"id":"s","incarnation":"replacement"}}"#
    try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(event.utf8))))
    model.receive(liveFrame())
    receipts.deliver(id)
    try await requireFailure(model, id)
    #expect(model.outgoing.first?.acknowledged == false)
    #expect(model.outgoing.first?.uncertain == true)
}

@MainActor @Test func guardedFirstRefusalDoesNotFallBackToBareClaim() async throws {
    let client = InputLookupStub.client(status: 404, incarnation: "not_controller")
    let id = String(repeating: "a", count: 32)
    let info = try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"\#(id)","incarnation":"life"}"#.utf8))
    let model = SessionModel(client: client, id: id, info: info)
    fixtureLife(model, incarnation: "life")
    model.receive(.named("l"))
    model.receive(liveFrame())
    let input = try #require(model.send("hello", mode: .queue))
    try await requireFailure(model, input)
    #expect(model.failed(input))
    #expect(InputLookupStub.postCount(client) == 2)
}

@MainActor @Test func unknownCapabilityFailsClosedForOrdinaryAndRestoredInputs() async throws {
    let client = InputLookupStub.client(status: 404, incarnation: nil)
    let sessionID = String(repeating: "a", count: 32)
    let ref = SessionRef(server: client.endpoint.baseURL, id: sessionID)
    let receipts = Receipts()
    let firsts = FirstInputs(
        directory: FileManager.default.temporaryDirectory
            .appending(path: "first-unknown-\(UUID())")
    )
    let model = SessionModel(client: client, id: sessionID, info: nil, firsts: firsts, submit: receipts.submit)
    model.supportsSessionInputs = nil
    model.receive(.named("l"))
    model.receive(liveFrame())
    let id = try #require(model.send("hello", mode: .queue))
    defer { receipts.deliver(id) }
    try await requireFailure(model, id)
    #expect(model.failed(id) && receipts.posted.isEmpty)
    let restoredID = String(repeating: "b", count: 32)
    try await firsts.keep(FirstInput(id: restoredID, text: "restore"), for: ref)
    let restored = SessionModel(
        client: client,
        id: sessionID,
        info: nil,
        recovers: true,
        firsts: firsts,
        submit: receipts.submit
    )
    restored.supportsSessionInputs = nil
    restored.receive(liveFrame())
    try #require(await waitForDelivery { restored.recovered != nil }, "input was not recovered")
    restored.sendRecovered()
    #expect(restored.recovered?.id == restoredID && receipts.posted.isEmpty)
}

@MainActor @Test func unknownCapabilityKeepsRecoveredPhotosWithoutUploading() async throws {
    let client = InputLookupStub.client(status: 404, incarnation: nil)
    let id = String(repeating: "a", count: 32)
    let input = String(repeating: "b", count: 32)
    let ref = SessionRef(server: client.endpoint.baseURL, id: id)
    let firsts = FirstInputs(
        directory: FileManager.default.temporaryDirectory
            .appending(path: "first-photos-\(UUID())")
    )
    let photo = StagedPhoto(bytes: Data([1, 2, 3]), mime: "image/png")
    try await firsts.keep(FirstInput(id: input, text: "", photos: [photo]), for: ref)
    let model = SessionModel(
        client: client,
        id: id,
        info: nil,
        recovers: true,
        firsts: firsts,
        submit: Receipts().submit
    )
    model.supportsSessionInputs = nil
    model.receive(liveFrame())
    try #require(await waitForDelivery { model.recovered != nil }, "input was not recovered")
    model.sendRecovered()
    #expect(model.recovered?.id == input)
    #expect(!model.uploadingRecovered)
    #expect(InputLookupStub.postCount(client) == 0)
    fixtureLife(model)
    if try await model.copyRecoveredToDraft(#require(model.recovered)) != nil {
        Issue.record("a failed upload produced a draft")
    }
    #expect(await firsts.pending(ref)?.input.photos == [photo])
    #expect(model.recovered?.id == input)
}

@MainActor @Test func planPromptLookupRequiresFrozenLineage() async throws {
    let receipts = Receipts()
    let model = try guardedModel(InputLookupStub.client(status: 200, incarnation: "shown"), receipts)
    model.receive(.named("original-lineage"))
    let frame = #"{"seq":2,"type":"planning","planning":{"enabled":true}}"#
    try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(frame.utf8))))
    model.receive(liveFrame())
    let proof = SessionModel.PlanningReceipt(lineage: "original-lineage", sequence: 2)
    let input = try #require(model.send("plan this", mode: .queue, planningReceipt: proof))
    defer { receipts.deliver(input) }
    await receipts.settle(posts: 1)
    receipts.lose(input)
    try await requireFailure(model, input)
    #expect(model.outgoing.first?.uncertain == true)
    #expect(model.outgoing.first?.acknowledged == false)
}

@MainActor @Test func oldServerStaysReadableButRejectsGuardedActions() async throws {
    let receipts = Receipts()
    let client = InputLookupStub.client(status: 404, incarnation: nil)
    let model = try guardedModel(client, receipts)
    model.supportsSessionInputs = false
    let id = try #require(model.send("hello", mode: .queue))
    defer { receipts.deliver(id) }
    try await requireFailure(model, id)
    #expect(model.failed(id))
    #expect(model.outgoing.first?.failure?.localizedCaseInsensitiveContains("upgrade") == true)
    #expect(receipts.posted.isEmpty)
    #expect(await model.takeControl() != nil)
    #expect(receipts.posted.isEmpty)
    await model.change(model: "new")
    #expect(receipts.posted.isEmpty)
}
