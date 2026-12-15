@testable import ev
@testable import EvKit
import Foundation
import Testing

final class CapabilityAndPhotoStub: URLProtocol, @unchecked Sendable {
    private static let lock = NSLock()
    private nonisolated(unsafe) static var capability: [String: Bool] = [:]
    private nonisolated(unsafe) static var counts: [String: Int] = [:]
    private nonisolated(unsafe) static var uploads: [String: [String]] = [:]
    static func client(pairing: String = "") -> EvClient {
        let name = UUID().uuidString
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [Self.self]
        return EvClient(endpoint: Endpoint(baseURL: URL(string: "http://fixture.test")!, token: "", pairing: pairing), clientName: name, configuration: config)
    }
    static func set(_ value: Bool, for client: EvClient) { lock.withLock { capability[client.clientName] = value } }
    static func infoCount(_ client: EvClient) -> Int { lock.withLock { counts[client.clientName, default: 0] } }
    static func uploadPaths(_ client: EvClient) -> [String] { lock.withLock { uploads[client.clientName] ?? [] } }
    override static func canInit(with _: URLRequest) -> Bool { true }
    override static func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        let name = request.value(forHTTPHeaderField: "X-Ev-Client") ?? ""
        let photo = request.url!.path.hasSuffix("/blobs")
        let (supported, number) = Self.lock.withLock { () -> (Bool, Int) in
            if photo { Self.uploads[name, default: []].append(request.url!.path) } else { Self.counts[name, default: 0] += 1 }
            return (Self.capability[name, default: false], Self.counts[name, default: 0])
        }
        let body = photo ? #"{"ref":"abc","mime":"image/png"}"#
            : (supported ? #"{"api":9,"capabilities":["session-inputs-v2"]}"# : #"{"api":9,"capabilities":["session-inputs-v1"]}"#)
        DispatchQueue.global().asyncAfter(deadline: .now() + (number == 1 && !photo ? 0.2 : 0.01)) { [self] in
            let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: Data(body.utf8))
            client?.urlProtocolDidFinishLoading(self)
        }
    }
    override func stopLoading() {}
}

@MainActor
struct GuardedPhotoTests {
    @Test func draftUploadUsesTheDisplayedSession() async throws {
        let client = CapabilityAndPhotoStub.client()
        let model = try guardedModel(client, Receipts())
        let bytes = Data([1, 2, 3])
        model.supportsSessionInputs = nil
        #expect(await model.upload(bytes, mime: "image/png", name: "photo", expectedIncarnation: "shown") == nil)
        #expect(CapabilityAndPhotoStub.uploadPaths(client).isEmpty)
        model.supportsSessionInputs = true
        #expect(await model.upload(bytes, mime: "image/png", name: "photo", expectedIncarnation: "metadata") == nil)
        let attachment = await model.upload(bytes, mime: "image/png", name: "photo", expectedIncarnation: "shown")
        #expect(attachment?.ref == "abc")
        #expect(CapabilityAndPhotoStub.uploadPaths(client) == ["/v1/sessions/\(model.id)/incarnations/shown/blobs"])
    }

    @Test(arguments: [true, false])
    func startPhotosUseTheCreatedSession(supported: Bool) async throws {
        let client = CapabilityAndPhotoStub.client()
        CapabilityAndPhotoStub.set(supported, for: client)
        let sessions = SessionsModel(clients: [client])
        let created = fixtureInfo()
        var attempt = Attempt(machine: client.endpoint.baseURL, id: created.id, place: .ownFolder)
        try attempt.prepare(on: client)
        let photo = StartPhoto(photo: .init(bytes: Data([1, 2]), mime: "image/png"))
        do {
            let uploaded = try await StartPhoto.upload([photo], to: created, after: attempt, in: sessions) { _ in }
            #expect(supported && uploaded.first?.ref == "abc")
        } catch {
            #expect(!supported && error is StartRefusal)
        }
        #expect(CapabilityAndPhotoStub.uploadPaths(client) == (supported ? ["/v1/sessions/s/incarnations/fixture/blobs"] : []))
    }

    @Test func aLateUploadCannotAttachToAReplacement() async throws {
        let client = HeldPhotoStub.makeClient()
        let model = try guardedModel(client, Receipts())
        let photo = Task {
            await model.upload(Data([1]), mime: "image/png", name: "photo", expectedIncarnation: "shown")
        }
        for _ in 0 ..< 1000 where !HeldPhotoStub.started(client) { try await Task.sleep(for: .milliseconds(1)) }
        try #require(HeldPhotoStub.started(client))
        model.receive(.reset)
        fixtureLife(model, incarnation: "replacement")
        model.receive(liveFrame())
        HeldPhotoStub.release(client)
        #expect(await photo.value == nil)
    }
}

private final class HeldPhotoStub: URLProtocol, @unchecked Sendable {
    private static let lock = NSLock()
    private nonisolated(unsafe) static var held: [String: HeldPhotoStub] = [:]
    static func makeClient() -> EvClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [Self.self]
        return EvClient(endpoint: Endpoint(baseURL: URL(string: "http://held.test")!, token: ""),
                        clientName: UUID().uuidString, configuration: config)
    }
    static func started(_ client: EvClient) -> Bool { lock.withLock { held[client.clientName] != nil } }
    static func release(_ client: EvClient) {
        let pending = lock.withLock { held.removeValue(forKey: client.clientName) }
        guard let pending else { return }
        let response = HTTPURLResponse(url: pending.request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!
        pending.client?.urlProtocol(pending, didReceive: response, cacheStoragePolicy: .notAllowed)
        pending.client?.urlProtocol(pending, didLoad: Data(#"{"ref":"abc","mime":"image/png"}"#.utf8))
        pending.client?.urlProtocolDidFinishLoading(pending)
    }
    override static func canInit(with _: URLRequest) -> Bool { true }
    override static func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        let name = request.value(forHTTPHeaderField: "X-Ev-Client") ?? ""
        Self.lock.withLock { Self.held[name] = self }
    }
    override func stopLoading() {}
}

@MainActor @Test func recoveredUploadDoesNotLosePhotosWhenLifeChanges() async throws {
    let client = HeldPhotoStub.makeClient()
    let ref = SessionRef(server: client.endpoint.baseURL, id: "s")
    let firsts = FirstInputs(directory: FileManager.default.temporaryDirectory.appending(path: "held-photo-\(UUID())"))
    let photo = StagedPhoto(bytes: Data([1, 2, 3]), mime: "image/png")
    try await firsts.keep(FirstInput(id: "old", text: "", photos: [photo], expectedIncarnation: "fixture"), for: ref)
    let receipts = Receipts()
    let model = SessionModel(client: client, id: "s", info: fixtureInfo(), recovers: true, firsts: firsts, submit: receipts.submit)
    fixtureLife(model)
    model.receive(liveFrame())
    for _ in 0 ..< 1000 where model.recovered == nil { try await Task.sleep(for: .milliseconds(1)) }
    model.sendRecovered()
    for _ in 0 ..< 1000 where !HeldPhotoStub.started(client) { try await Task.sleep(for: .milliseconds(1)) }
    try #require(HeldPhotoStub.started(client))
    model.receive(.reset)
    fixtureLife(model, incarnation: "replacement")
    model.receive(liveFrame())
    HeldPhotoStub.release(client)
    for _ in 0 ..< 1000 where model.uploadingRecovered { try await Task.sleep(for: .milliseconds(1)) }
    #expect(await firsts.pending(ref)?.input.photos == [photo])
    #expect(model.recovered?.id == "old")
    #expect(receipts.posted.isEmpty)
    let reopened = SessionModel(client: client, id: "s", info: fixtureInfo(), recovers: true, firsts: firsts, submit: receipts.submit)
    fixtureLife(reopened, incarnation: "replacement")
    reopened.receive(liveFrame())
    for _ in 0 ..< 1000 where reopened.recovered == nil { try await Task.sleep(for: .milliseconds(1)) }
    #expect(reopened.recovered?.photos == [photo])
}

@MainActor @Test func recoveredPinnedPhotosReuseStoredRefsAndKeepBytesUntilReceipt() async throws {
    let client = InputLookupStub.client(status: 404, incarnation: nil)
    let ref = SessionRef(server: client.endpoint.baseURL, id: "s")
    let firsts = FirstInputs(directory: FileManager.default.temporaryDirectory.appending(path: "stored-photo-\(UUID())"))
    let photo = StagedPhoto(bytes: Data([1, 2, 3]), mime: "image/png")
    let attachment = Attachment(ref: "abc", name: "photo-1", mime: "image/png")
    try await firsts.keep(FirstInput(id: "old", text: "", attachments: [attachment], photos: [photo], expectedIncarnation: "fixture"), for: ref)
    let receipts = Receipts()
    let model = SessionModel(client: client, id: "s", info: fixtureInfo(), recovers: true, firsts: firsts, submit: receipts.submit)
    fixtureLife(model)
    model.receive(liveFrame())
    for _ in 0 ..< 1000 where model.recovered == nil { try await Task.sleep(for: .milliseconds(1)) }
    model.sendRecovered()
    for _ in 0 ..< 1000 where receipts.posted.isEmpty { try await Task.sleep(for: .milliseconds(1)) }
    #expect(receipts.posted == ["old"])
    #expect(receipts.images == [[attachment]])
    #expect(InputLookupStub.postCount(client) == 0)
    #expect(await firsts.pending(ref)?.input.photos == [photo])
    receipts.deliver("old")
    for _ in 0 ..< 1000 where await firsts.pending(ref) != nil { try await Task.sleep(for: .milliseconds(1)) }
    #expect(await firsts.pending(ref) == nil)
}

@MainActor @Test func lostRecoveredPhotoReceiptReusesExactSavedRefsAfterRelaunch() async throws {
    let client = CapabilityAndPhotoStub.client()
    let ref = SessionRef(server: client.endpoint.baseURL, id: "s")
    let firsts = FirstInputs(directory: FileManager.default.temporaryDirectory.appending(path: "lost-photo-\(UUID())"))
    let photo = StagedPhoto(bytes: Data([1, 2, 3]), mime: "image/png")
    let input = FirstInput(id: "old", text: "recover this", photos: [photo], expectedIncarnation: "fixture")
    try await firsts.keep(input, for: ref)
    let firstReceipt = Receipts()
    let first = SessionModel(client: client, id: "s", info: fixtureInfo(), recovers: true, firsts: firsts, submit: firstReceipt.submit)
    fixtureLife(first)
    first.receive(liveFrame())
    for _ in 0 ..< 1000 where first.recovered == nil { try await Task.sleep(for: .milliseconds(1)) }
    first.sendRecovered()
    for _ in 0 ..< 1000 where firstReceipt.posted.isEmpty { try await Task.sleep(for: .milliseconds(1)) }
    #expect(firstReceipt.posted == [input.id])
    let sent = try #require(firstReceipt.images.first)
    #expect(sent.count == 1 && CapabilityAndPhotoStub.uploadPaths(client) == ["/v1/sessions/s/incarnations/fixture/blobs"])
    #expect(await firsts.pending(ref)?.input.attachments == sent)
    #expect(await firsts.pending(ref)?.input.photos == [photo])
    firstReceipt.lose(input.id)
    for _ in 0 ..< 1000 where !first.failed(input.id) { try await Task.sleep(for: .milliseconds(1)) }

    let secondReceipt = Receipts()
    let reopened = SessionModel(client: client, id: "s", info: fixtureInfo(), recovers: true, firsts: firsts, submit: secondReceipt.submit)
    fixtureLife(reopened)
    reopened.receive(liveFrame())
    for _ in 0 ..< 1000 where reopened.recovered == nil { try await Task.sleep(for: .milliseconds(1)) }
    reopened.sendRecovered()
    for _ in 0 ..< 1000 where secondReceipt.posted.isEmpty { try await Task.sleep(for: .milliseconds(1)) }
    #expect(secondReceipt.posted == [input.id])
    #expect(secondReceipt.images == [sent])
    #expect(secondReceipt.texts == [input.text] && secondReceipt.incarnations == ["fixture"])
    #expect(CapabilityAndPhotoStub.uploadPaths(client).count == 1)
    secondReceipt.deliver(input.id)
}

@MainActor @Test func reconnectRechecksCapabilityAndIgnoresOldResponse() async throws {
    let client = CapabilityAndPhotoStub.client()
    let model = SessionModel(client: client, id: "s", info: fixtureInfo(), submit: Receipts().submit)
    CapabilityAndPhotoStub.set(false, for: client)
    let stale = Task { await model.resolveSessionInputs(force: true) }
    while CapabilityAndPhotoStub.infoCount(client) == 0 { await Task.yield() }
    model.receive(.disconnected)
    CapabilityAndPhotoStub.set(true, for: client)
    model.receive(.connected)
    for _ in 0 ..< 1000 where model.supportsSessionInputs != true { try await Task.sleep(for: .milliseconds(1)) }
    await stale.value
    #expect(model.supportsSessionInputs == true)
    CapabilityAndPhotoStub.set(false, for: client)
    model.receive(.disconnected)
    model.receive(.connected)
    for _ in 0 ..< 1000 where model.supportsSessionInputs != false { try await Task.sleep(for: .milliseconds(1)) }
    #expect(model.supportsSessionInputs == false)
}

@MainActor @Test func recoveredPhotoCopySurvivesRestartAndReusesUpload() async throws {
    let client = CapabilityAndPhotoStub.client()
    let ref = SessionRef(server: client.endpoint.baseURL, id: "s")
    let firsts = FirstInputs(directory: FileManager.default.temporaryDirectory.appending(path: "photo-copy-\(UUID())"))
    let photo = StagedPhoto(bytes: Data([1, 2, 3]), mime: "image/png")
    try await firsts.keep(FirstInput(id: "old", text: "", photos: [photo]), for: ref)
    let model = SessionModel(client: client, id: "s", info: fixtureInfo(), recovers: true, firsts: firsts, submit: Receipts().submit)
    fixtureLife(model)
    model.receive(liveFrame())
    for _ in 0 ..< 1000 where model.recovered == nil { try await Task.sleep(for: .milliseconds(1)) }
    let original = try #require(model.recovered)
    model.supportsSessionInputs = nil
    if await model.copyRecoveredToDraft(original) != nil { Issue.record("copied without a verified capability") }
    #expect(await firsts.pending(ref)?.input.photos == [photo])
    model.supportsSessionInputs = true
    let copy = try #require(await model.copyRecoveredToDraft(original))
    #expect(copy.0.isEmpty && copy.1.count == 1)
    #expect(CapabilityAndPhotoStub.uploadPaths(client) == ["/v1/sessions/s/incarnations/fixture/blobs"])
    let reopened = SessionModel(client: client, id: "s", info: fixtureInfo(), recovers: true, firsts: firsts, submit: Receipts().submit)
    fixtureLife(reopened)
    reopened.receive(liveFrame())
    for _ in 0 ..< 1000 where reopened.recovered == nil { try await Task.sleep(for: .milliseconds(1)) }
    let saved = try #require(reopened.recovered)
    #expect(saved.photos == [photo] && saved.id == "old")
    #expect(await reopened.copyRecoveredToDraft(saved)?.1 == copy.1)
    #expect(CapabilityAndPhotoStub.uploadPaths(client).count == 1)
}

@MainActor @Test func replacedFirstPhotoCanBeCopiedForANewOwner() async throws {
    let client = CapabilityAndPhotoStub.client()
    let ref = SessionRef(server: client.endpoint.baseURL, id: "s")
    let firsts = FirstInputs(directory: FileManager.default.temporaryDirectory.appending(path: "replaced-photo-\(UUID())"))
    let photo = StagedPhoto(bytes: Data([1, 2, 3]), mime: "image/png")
    let input = FirstInput(id: "old", text: "keep this", photos: [photo], expectedIncarnation: "old-life")
    try await firsts.keep(input, for: ref)
    let receipts = Receipts()
    let model = SessionModel(client: client, id: "s", info: fixtureInfo(), recovers: true, firsts: firsts, submit: receipts.submit)
    fixtureLife(model, incarnation: "replacement")
    model.receive(.named("l"))
    model.receive(liveFrame())
    for _ in 0 ..< 1000 where model.recovered == nil { try await Task.sleep(for: .milliseconds(1)) }
    let recovered = try #require(model.recovered)
    #expect(model.needsNewDraft(recovered))
    let copy = try #require(await model.copyRecoveredToDraft(recovered))
    #expect(copy.0 == input.text && copy.1.count == 1)
    #expect(CapabilityAndPhotoStub.uploadPaths(client) == ["/v1/sessions/s/incarnations/replacement/blobs"])
    #expect(await firsts.pending(ref)?.input.photos == [photo])
    #expect(await firsts.pending(ref)?.input.attachments == input.attachments)
    #expect(await firsts.pending(ref)?.input.expectedIncarnation == input.expectedIncarnation)
    let newID = try #require(model.send(copy.0, mode: .queue, attachments: copy.1))
    await receipts.settle(posts: 1)
    #expect(newID != input.id && receipts.incarnations == ["replacement"])
    #expect(await firsts.pending(ref)?.input.id == input.id)
    receipts.deliver(newID)
}

@MainActor @Test func retryKeepsIdentityKnownBeforeCapability() async throws {
    let receipts = Receipts()
    let model = session(receipts)
    model.supportsSessionInputs = nil
    let id = try #require(model.send("hello", mode: .queue))
    #expect(model.outgoing.first?.expectedIncarnation == "fixture")
    for _ in 0 ..< 1000 where !model.failed(id) { await Task.yield() }
    #expect(receipts.posted.isEmpty)
    model.supportsSessionInputs = true
    model.retry(try #require(model.outgoing.first))
    for _ in 0 ..< 1000 where receipts.posted.isEmpty { await Task.yield() }
    #expect(receipts.posted == [id])
    #expect(receipts.incarnations == ["fixture"])
    receipts.deliver(id)
}

@MainActor @Test func retryNeverMovesAnUnsentInputToAReplacement() async throws {
    let receipts = Receipts()
    let client = CapabilityAndPhotoStub.client()
    CapabilityAndPhotoStub.set(true, for: client)
    let model = SessionModel(client: client, id: "s", info: fixtureInfo(), submit: receipts.submit)
    fixtureLife(model)
    model.receive(.named("l"))
    model.receive(liveFrame())
    let verification = Task { await model.resolveSessionInputs(force: true) }
    while CapabilityAndPhotoStub.infoCount(client) == 0 { await Task.yield() }
    let id = try #require(model.send("hello", mode: .queue))
    for _ in 0 ..< 1000 where !model.failed(id) { await Task.yield() }
    model.receive(.reset)
    fixtureLife(model, incarnation: "replacement")
    model.receive(liveFrame())
    await verification.value
    model.retry(try #require(model.outgoing.first))
    for _ in 0 ..< 1000 where !model.failed(id) { await Task.yield() }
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
    for _ in 0 ..< 1000 where !model.failed(id) { await Task.yield() }
    fixtureLife(model)
    model.receive(liveFrame())
    model.retry(try #require(model.outgoing.first))
    for _ in 0 ..< 1000 where !model.failed(id) { await Task.yield() }
    #expect(receipts.posted.isEmpty)
    #expect(model.outgoing.first?.expectedIncarnation == nil)
    #expect(model.outgoing.first?.rejected == true)
}

@MainActor @Test func selectedMetadataMustMatchWhenTranscriptHasNoIdentity() {
    let model = SessionModel(client: CapabilityAndPhotoStub.client(), id: "s", info: fixtureInfo(), submit: Receipts().submit)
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
        return EvClient(endpoint: Endpoint(baseURL: baseURL, token: ""),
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
            if request.url?.path != "/v1/info" { Self.counts[name, default: 0] += 1 }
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
    model.receive(.named("l"))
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
    fixtureLife(model, incarnation: "life")
    model.receive(.named("l"))
    model.receive(liveFrame())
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
        #expect(model.recovered?.id == inputID)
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
    model.receive(.named("l"))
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
    fixtureLife(model, incarnation: "life")
    model.receive(.named("l"))
    model.receive(liveFrame())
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
    model.receive(.named("l"))
    model.receive(liveFrame())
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
    #expect(restored.recovered?.id == restoredID && receipts.posted.isEmpty)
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
    fixtureLife(model)
    if await model.copyRecoveredToDraft(try #require(model.recovered)) != nil {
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

@MainActor @Test func oldServerStaysReadableButRejectsGuardedActions() async throws {
    let receipts = Receipts()
    let client = InputLookupStub.client(status: 404, incarnation: nil)
    let model = try guardedModel(client, receipts)
    model.supportsSessionInputs = false
    let id = try #require(model.send("hello", mode: .queue))
    for _ in 0 ..< 1000 where !model.failed(id) { try await Task.sleep(for: .milliseconds(1)) }
    #expect(model.failed(id))
    #expect(model.outgoing.first?.failure?.localizedCaseInsensitiveContains("upgrade") == true)
    #expect(receipts.posted.isEmpty)
    #expect(await model.takeControl() != nil)
    #expect(receipts.posted.isEmpty)
    await model.change(model: "new")
    #expect(receipts.posted.isEmpty)
}
