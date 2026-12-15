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
        return EvClient(
            endpoint: Endpoint(baseURL: URL(string: "http://fixture.test")!, token: "", pairing: pairing),
            clientName: name,
            configuration: config
        )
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
            if photo {
                Self.uploads[name, default: []].append(request.url!.path)
            } else {
                Self.counts[name, default: 0] += 1
            }
            return (Self.capability[name, default: false], Self.counts[name, default: 0])
        }
        let body = photo ? #"{"ref":"abc","mime":"image/png"}"#
            :
            (supported ? #"{"api":9,"capabilities":["session-inputs-v3"]}"# :
                #"{"api":9,"capabilities":["session-inputs-v2"]}"#)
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
        #expect(CapabilityAndPhotoStub
            .uploadPaths(client) == (supported ? ["/v1/sessions/s/incarnations/fixture/blobs"] : []))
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
        fixtureReady(model, incarnation: "replacement")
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
        return EvClient(
            endpoint: Endpoint(baseURL: URL(string: "http://held.test")!, token: ""),
            clientName: UUID().uuidString,
            configuration: config
        )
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
    let model = SessionModel(
        client: client,
        id: "s",
        info: fixtureInfo(),
        recovers: true,
        firsts: firsts,
        submit: receipts.submit
    )
    fixtureReady(model)
    for _ in 0 ..< 1000 where model.recovered == nil { try await Task.sleep(for: .milliseconds(1)) }
    model.sendRecovered()
    for _ in 0 ..< 1000 where !HeldPhotoStub.started(client) { try await Task.sleep(for: .milliseconds(1)) }
    try #require(HeldPhotoStub.started(client))
    model.receive(.reset)
    fixtureReady(model, incarnation: "replacement")
    HeldPhotoStub.release(client)
    for _ in 0 ..< 1000 where model.uploadingRecovered { try await Task.sleep(for: .milliseconds(1)) }
    #expect(await firsts.pending(ref)?.input.photos == [photo])
    #expect(model.recovered?.id == "old")
    #expect(receipts.posted.isEmpty)
    let reopened = SessionModel(
        client: client,
        id: "s",
        info: fixtureInfo(),
        recovers: true,
        firsts: firsts,
        submit: receipts.submit
    )
    fixtureReady(reopened, incarnation: "replacement")
    for _ in 0 ..< 1000 where reopened.recovered == nil { try await Task.sleep(for: .milliseconds(1)) }
    #expect(reopened.recovered?.photos == [photo])
}

@MainActor @Test func recoveredPinnedPhotosReuseStoredRefsAndKeepBytesUntilReceipt() async throws {
    let client = InputLookupStub.client(status: 404, incarnation: nil)
    let ref = SessionRef(server: client.endpoint.baseURL, id: "s")
    let firsts = FirstInputs(
        directory: FileManager.default.temporaryDirectory
            .appending(path: "stored-photo-\(UUID())")
    )
    let photo = StagedPhoto(bytes: Data([1, 2, 3]), mime: "image/png")
    let attachment = Attachment(ref: "abc", name: "photo-1", mime: "image/png")
    try await firsts.keep(
        FirstInput(id: "old", text: "", attachments: [attachment], photos: [photo], expectedIncarnation: "fixture"),
        for: ref
    )
    let receipts = Receipts()
    let model = SessionModel(
        client: client,
        id: "s",
        info: fixtureInfo(),
        recovers: true,
        firsts: firsts,
        submit: receipts.submit
    )
    fixtureReady(model)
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
    let first = SessionModel(
        client: client,
        id: "s",
        info: fixtureInfo(),
        recovers: true,
        firsts: firsts,
        submit: firstReceipt.submit
    )
    fixtureReady(first)
    for _ in 0 ..< 1000 where first.recovered == nil { try await Task.sleep(for: .milliseconds(1)) }
    first.sendRecovered()
    for _ in 0 ..< 1000 where firstReceipt.posted.isEmpty { try await Task.sleep(for: .milliseconds(1)) }
    #expect(firstReceipt.posted == [input.id])
    let sent = try #require(firstReceipt.images.first)
    #expect(sent.count == 1 && CapabilityAndPhotoStub
        .uploadPaths(client) == ["/v1/sessions/s/incarnations/fixture/blobs"])
    #expect(await firsts.pending(ref)?.input.attachments == sent)
    #expect(await firsts.pending(ref)?.input.photos == [photo])
    firstReceipt.lose(input.id)
    for _ in 0 ..< 1000 where !first.failed(input.id) { try await Task.sleep(for: .milliseconds(1)) }

    let secondReceipt = Receipts()
    let reopened = SessionModel(
        client: client,
        id: "s",
        info: fixtureInfo(),
        recovers: true,
        firsts: firsts,
        submit: secondReceipt.submit
    )
    fixtureReady(reopened)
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
    let model = SessionModel(
        client: client,
        id: "s",
        info: fixtureInfo(),
        recovers: true,
        firsts: firsts,
        submit: Receipts().submit
    )
    fixtureReady(model)
    for _ in 0 ..< 1000 where model.recovered == nil { try await Task.sleep(for: .milliseconds(1)) }
    let original = try #require(model.recovered)
    model.supportsSessionInputs = nil
    if await model.copyRecoveredToDraft(original) != nil { Issue.record("copied without a verified capability") }
    #expect(await firsts.pending(ref)?.input.photos == [photo])
    model.supportsSessionInputs = true
    let copy = try #require(await model.copyRecoveredToDraft(original))
    #expect(copy.0.isEmpty && copy.1.count == 1)
    #expect(CapabilityAndPhotoStub.uploadPaths(client) == ["/v1/sessions/s/incarnations/fixture/blobs"])
    let reopened = SessionModel(
        client: client,
        id: "s",
        info: fixtureInfo(),
        recovers: true,
        firsts: firsts,
        submit: Receipts().submit
    )
    fixtureReady(reopened)
    for _ in 0 ..< 1000 where reopened.recovered == nil { try await Task.sleep(for: .milliseconds(1)) }
    let saved = try #require(reopened.recovered)
    #expect(saved.photos == [photo] && saved.id == "old")
    #expect(await reopened.copyRecoveredToDraft(saved)?.1 == copy.1)
    #expect(CapabilityAndPhotoStub.uploadPaths(client).count == 1)
}

@MainActor @Test func replacedFirstPhotoCanBeCopiedForANewOwner() async throws {
    let client = CapabilityAndPhotoStub.client()
    let ref = SessionRef(server: client.endpoint.baseURL, id: "s")
    let firsts = FirstInputs(
        directory: FileManager.default.temporaryDirectory
            .appending(path: "replaced-photo-\(UUID())")
    )
    let photo = StagedPhoto(bytes: Data([1, 2, 3]), mime: "image/png")
    let input = FirstInput(id: "old", text: "keep this", photos: [photo], expectedIncarnation: "old-life")
    try await firsts.keep(input, for: ref)
    let receipts = Receipts()
    let model = SessionModel(
        client: client,
        id: "s",
        info: fixtureInfo(),
        recovers: true,
        firsts: firsts,
        submit: receipts.submit
    )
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
