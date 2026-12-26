@testable import ev
@testable import EvKit
import Foundation
import Synchronization
import Testing

final class CapabilityAndPhotoStub: URLProtocol, @unchecked Sendable {
    private struct State {
        var supported = false
        var infoCount = 0
        var uploads: [String] = []
        var posts = 0
        var holdNext = false
        var held: (CapabilityAndPhotoStub, String)?
    }

    private static let states = Mutex([String: State]())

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

    private static func state(_ client: EvClient) -> State {
        states.withLock { $0[client.clientName, default: State()] }
    }

    static func set(_ value: Bool, for client: EvClient) {
        states.withLock { $0[client.clientName, default: State()].supported = value }
    }

    static func infoCount(_ client: EvClient) -> Int {
        state(client).infoCount
    }

    static func uploadPaths(_ client: EvClient) -> [String] {
        state(client).uploads
    }

    static func postCount(_ client: EvClient) -> Int {
        state(client).posts
    }

    static func holdNextInfo(_ client: EvClient) {
        states.withLock { $0[client.clientName, default: State()].holdNext = true }
    }

    static func isHeld(_ client: EvClient) -> Bool {
        state(client).held != nil
    }

    static func release(_ client: EvClient) {
        let answer = states.withLock { states in
            let held = states[client.clientName]?.held
            states[client.clientName]?.held = nil
            states[client.clientName]?.holdNext = false
            return held
        }
        if let (pending, body) = answer {
            pending.respond(body)
        }
    }

    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        let name = request.value(forHTTPHeaderField: "X-Ev-Client") ?? ""
        let answer = Self.states.withLock { states -> String? in
            var state = states[name, default: State()]
            defer { states[name] = state }
            if request.url!.path.hasSuffix("/blobs") {
                state.uploads.append(request.url!.path)
                return #"{"ref":"abc","mime":"image/png"}"#
            }
            if request.httpMethod == "POST" {
                state.posts += 1
            }
            state.infoCount += 1
            let body = state.supported ? #"{"api":10,"capabilities":["session-inputs-v3"]}"#
                : #"{"api":10,"capabilities":["session-inputs-v2"]}"#
            guard state.holdNext else { return body }
            state.holdNext = false
            state.held = (self, body)
            return nil
        }
        if let answer {
            respond(answer)
        }
    }

    private func respond(_ body: String) {
        let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(body.utf8))
        client?.urlProtocolDidFinishLoading(self)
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
        for _ in 0 ..< 1000 where !HeldPhotoStub.started(client) {
            try await Task.sleep(for: .milliseconds(1))
        }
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

    static func started(_ client: EvClient) -> Bool {
        lock.withLock { held[client.clientName] != nil }
    }

    static func release(_ client: EvClient) {
        let pending = lock.withLock { held.removeValue(forKey: client.clientName) }
        guard let pending else { return }
        let response = HTTPURLResponse(url: pending.request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!
        pending.client?.urlProtocol(pending, didReceive: response, cacheStoragePolicy: .notAllowed)
        pending.client?.urlProtocol(pending, didLoad: Data(#"{"ref":"abc","mime":"image/png"}"#.utf8))
        pending.client?.urlProtocolDidFinishLoading(pending)
    }

    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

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
    for _ in 0 ..< 1000 where model.recovered == nil {
        try await Task.sleep(for: .milliseconds(1))
    }
    model.sendRecovered()
    for _ in 0 ..< 1000 where !HeldPhotoStub.started(client) {
        try await Task.sleep(for: .milliseconds(1))
    }
    try #require(HeldPhotoStub.started(client))
    model.receive(.reset)
    fixtureReady(model, incarnation: "replacement")
    HeldPhotoStub.release(client)
    for _ in 0 ..< 1000 where model.uploadingRecovered {
        try await Task.sleep(for: .milliseconds(1))
    }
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
    for _ in 0 ..< 1000 where reopened.recovered == nil {
        try await Task.sleep(for: .milliseconds(1))
    }
    #expect(reopened.recovered?.photos == [photo])
}

@MainActor private func recoveredPhotoModel(_ client: EvClient, _ firsts: FirstInputs, _ receipts: Receipts)
    -> SessionModel
{
    let model = SessionModel(
        client: client, id: "s", info: fixtureInfo(), recovers: true, firsts: firsts, submit: receipts.submit
    )
    fixtureReady(model)
    return model
}

@MainActor @Test(arguments: [false, true])
func lostRecoveredPhotoReceiptReusesExactSavedRefsAfterRelaunch(pinned: Bool) async throws {
    let client = CapabilityAndPhotoStub.client()
    let ref = SessionRef(server: client.endpoint.baseURL, id: "s")
    let firsts = FirstInputs(directory: FileManager.default.temporaryDirectory.appending(path: "lost-photo-\(UUID())"))
    let photo = StagedPhoto(bytes: Data([1, 2, 3]), mime: "image/png")
    let stored = Attachment(ref: "saved", name: "photo-1", mime: "image/png")
    let input = FirstInput(
        id: "old", text: pinned ? "" : "recover this",
        attachments: pinned ? [stored] : [], photos: [photo], expectedIncarnation: "fixture"
    )
    try await firsts.keep(input, for: ref)
    let firstReceipt = Receipts()
    let first = recoveredPhotoModel(client, firsts, firstReceipt)
    for _ in 0 ..< 1000 where first.recovered == nil {
        try await Task.sleep(for: .milliseconds(1))
    }
    first.sendRecovered()
    for _ in 0 ..< 1000 where firstReceipt.posted.isEmpty {
        try await Task.sleep(for: .milliseconds(1))
    }
    #expect(firstReceipt.posted == [input.id])
    let sent = try #require(firstReceipt.images.first)
    #expect(sent.count == 1)
    if pinned {
        #expect(sent == [stored])
    }
    let uploads = pinned ? [] : ["/v1/sessions/s/incarnations/fixture/blobs"]
    #expect(CapabilityAndPhotoStub.uploadPaths(client) == uploads)
    #expect(await firsts.pending(ref)?.input.attachments == sent)
    #expect(await firsts.pending(ref)?.input.photos == [photo])
    #expect(CapabilityAndPhotoStub.postCount(client) == 0)
    firstReceipt.lose(input.id)
    for _ in 0 ..< 1000 where !first.failed(input.id) {
        try await Task.sleep(for: .milliseconds(1))
    }
    try #require(first.failed(input.id))
    #expect(await firsts.pending(ref)?.input.photos == [photo])
    #expect(await firsts.pending(ref)?.input.attachments == sent)

    let secondReceipt = Receipts()
    let reopened = recoveredPhotoModel(client, firsts, secondReceipt)
    for _ in 0 ..< 1000 where reopened.recovered == nil {
        try await Task.sleep(for: .milliseconds(1))
    }
    reopened.sendRecovered()
    for _ in 0 ..< 1000 where secondReceipt.posted.isEmpty {
        try await Task.sleep(for: .milliseconds(1))
    }
    #expect(secondReceipt.posted == [input.id])
    #expect(secondReceipt.images == [sent])
    #expect(secondReceipt.texts == [input.text] && secondReceipt.incarnations == ["fixture"])
    #expect(CapabilityAndPhotoStub.uploadPaths(client) == uploads)
    #expect(await firsts.pending(ref)?.input.photos == [photo])
    #expect(CapabilityAndPhotoStub.postCount(client) == 0)
    secondReceipt.deliver(input.id)
    for _ in 0 ..< 1000 where await firsts.pending(ref) != nil {
        try await Task.sleep(for: .milliseconds(1))
    }
    #expect(await firsts.pending(ref) == nil)
}

@MainActor @Test func reconnectRechecksCapabilityAndIgnoresOldResponse() async throws {
    let client = CapabilityAndPhotoStub.client()
    let model = SessionModel(client: client, id: "s", info: fixtureInfo(), submit: Receipts().submit)
    CapabilityAndPhotoStub.set(false, for: client)
    CapabilityAndPhotoStub.holdNextInfo(client)
    defer { CapabilityAndPhotoStub.release(client) }
    let stale = Task { await model.resolveSessionInputs(force: true) }
    try #require(await waitForDelivery { CapabilityAndPhotoStub.isHeld(client) })
    model.receive(.disconnected)
    CapabilityAndPhotoStub.set(true, for: client)
    model.receive(.connected)
    try #require(await waitForDelivery { model.supportsSessionInputs == true })
    CapabilityAndPhotoStub.release(client)
    await stale.value
    #expect(model.supportsSessionInputs == true)
    CapabilityAndPhotoStub.set(false, for: client)
    model.receive(.disconnected)
    model.receive(.connected)
    try #require(await waitForDelivery { model.supportsSessionInputs == false })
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
    for _ in 0 ..< 1000 where model.recovered == nil {
        try await Task.sleep(for: .milliseconds(1))
    }
    let original = try #require(model.recovered)
    model.supportsSessionInputs = nil
    if await model.copyRecoveredToDraft(original) != nil {
        Issue.record("copied without a verified capability")
    }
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
    for _ in 0 ..< 1000 where reopened.recovered == nil {
        try await Task.sleep(for: .milliseconds(1))
    }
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
    for _ in 0 ..< 1000 where model.recovered == nil {
        try await Task.sleep(for: .milliseconds(1))
    }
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
