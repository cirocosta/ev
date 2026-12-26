@testable import ev
@testable import EvKit
import Foundation
import Testing

/// The server treats an absent expect as permission to stop any turn.
@Test func stopKeepsTheTurnOnItsButton() throws {
    var state = SessionModel.State()
    state.runningTurn = "first"
    #expect(state.stopCommand == nil)
    state.incarnation = "life-1"
    let command = try #require(state.stopCommand)
    state.runningTurn = nil
    #expect(state.stopCommand == nil)
    state.runningTurn = ""
    #expect(state.stopCommand == nil)
    state.runningTurn = "replacement"
    state.incarnation = "life-2"
    let body = try #require(JSONSerialization.jsonObject(with: JSONEncoder().encode(command)) as? [String: Any])
    #expect(body["expected_incarnation"] as? String == "life-1")
    #expect(body["expect"] as? [String: String] == ["turn": "first"])
}

@MainActor
@Test func staleListStopDoesNotUseAReplacementPairing() async throws {
    let old = CapabilityAndPhotoStub.client(pairing: "old")
    let replacement = CapabilityAndPhotoStub.client(pairing: "new")
    let info = try JSONDecoder().decode(
        ServerInfo.self, from: Data(#"{"api":11,"capabilities":["session-inputs-v3"]}"#.utf8)
    )
    let session = try JSONDecoder().decode(
        SessionInfo.self, from: Data(#"{"id":"s","status":"running","turn":"t1","incarnation":"life"}"#.utf8)
    )
    let model = SessionsModel(clients: [old]) { _, _, _ in .init(sessions: [session], info: info) }
    await model.refresh()
    let displayed = try #require(model.sessions.first)
    let displayedClient = model.client(for: displayed.server)
    model.reconcile([replacement])
    await model.refresh()
    #expect(model.sessions.first?.incarnation == displayed.incarnation)

    await model.interrupt(displayed, client: displayedClient)
    #expect(model.failure != nil)
    #expect(CapabilityAndPhotoStub.infoCount(old) == 0)
    #expect(CapabilityAndPhotoStub.infoCount(replacement) == 0)

    let current = try #require(model.sessions.first)
    await model.interrupt(current, client: replacement)
    #expect(CapabilityAndPhotoStub.infoCount(replacement) == 1)
}

private final class HeldStopStub: URLProtocol, @unchecked Sendable {
    private static let lock = NSLock()
    private nonisolated(unsafe) static var held: HeldStopStub?
    private nonisolated(unsafe) static var requests = 0

    static func makeClient(pairing: String) -> EvClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [Self.self]
        return EvClient(
            endpoint: Endpoint(baseURL: URL(string: "http://held-stop.test")!, token: "", pairing: pairing),
            clientName: UUID().uuidString, configuration: config
        )
    }

    static var count: Int {
        lock.withLock { requests }
    }

    static func reset() {
        lock.withLock { requests = 0; held = nil }
    }

    static func refuse() {
        let pending = lock.withLock { let value = held; held = nil; return value }
        guard let pending else { return }
        let response = HTTPURLResponse(url: pending.request.url!, statusCode: 409, httpVersion: nil, headerFields: nil)!
        pending.client?.urlProtocol(pending, didReceive: response, cacheStoragePolicy: .notAllowed)
        pending.client?.urlProtocol(pending, didLoad: Data(#"{"error":"controlled","code":"not_controller"}"#.utf8))
        pending.client?.urlProtocolDidFinishLoading(pending)
    }

    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        let first = Self.lock.withLock {
            Self.requests += 1
            if Self.requests == 1 {
                Self.held = self
            }
            return Self.requests == 1
        }
        guard !first else { return }
        let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(#"{"seq":0}"#.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

@Suite(.serialized)
@MainActor
struct HeldStopTests {
    private struct Fixture {
        let sessions: SessionsModel
        let old: EvClient
        let replacement: EvClient
        let displayed: SessionInfo
    }

    private func fixture() async throws -> Fixture {
        HeldStopStub.reset()
        let old = HeldStopStub.makeClient(pairing: "old")
        let replacement = HeldStopStub.makeClient(pairing: "new")
        let info = try JSONDecoder().decode(
            ServerInfo.self, from: Data(#"{"api":11,"capabilities":["session-inputs-v3"]}"#.utf8)
        )
        let row = try JSONDecoder().decode(
            SessionInfo.self, from: Data(#"{"id":"s","status":"running","turn":"t1","incarnation":"life"}"#.utf8)
        )
        let sessions = SessionsModel(clients: [old]) { _, _, _ in .init(sessions: [row], info: info) }
        await sessions.refresh()
        return try Fixture(
            sessions: sessions,
            old: old,
            replacement: replacement,
            displayed: #require(sessions.sessions.first)
        )
    }

    private func waitForStop() async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(2))
        while HeldStopStub.count < 1, clock.now < deadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        try #require(HeldStopStub.count == 1)
    }

    @Test func heldStopRefusalCannotTakeControlAfterRepairing() async throws {
        let f = try await fixture()
        let task = Task { await f.sessions.interrupt(f.displayed, client: f.old) }
        try await waitForStop()
        f.sessions.reconcile([f.replacement])
        await f.sessions.refresh()
        HeldStopStub.refuse()
        await task.value
        #expect(HeldStopStub.count == 1)
        #expect(f.sessions.failure != nil)
    }

    @Test func detailStopRefusalCannotTakeControlAfterRepairing() async throws {
        let f = try await fixture()
        let detail = SessionModel(client: f.old, id: "s", info: nil)
        detail.supportsSessionInputs = true
        let command = Command.interrupt(turn: "t1", expectedIncarnation: "life")
        let task = Task { await detail.stop(command, sessions: f.sessions) }
        try await waitForStop()
        f.sessions.reconcile([f.replacement])
        await f.sessions.refresh()
        HeldStopStub.refuse()
        await task.value
        #expect(HeldStopStub.count == 1)
        #expect(detail.error != nil)
    }

    @Test func unchangedPairingTakesControlWithTheStop() async throws {
        let f = try await fixture()
        let task = Task { await f.sessions.interrupt(f.displayed, client: f.old) }
        try await waitForStop()
        HeldStopStub.refuse()
        await task.value
        #expect(HeldStopStub.count == 2)
        #expect(f.sessions.failure == nil)
    }
}
