@testable import ev
@testable import EvKit
import Foundation
import Testing

private final class GoalStartStub: URLProtocol, @unchecked Sendable {
    private static let lock = NSLock()
    private nonisolated(unsafe) static var bodies: [String: [Data]] = [:]

    static func sent(_ client: EvClient) -> [Data] {
        lock.withLock { bodies[client.clientName, default: []] }
    }

    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        let name = request.value(forHTTPHeaderField: "X-Ev-Client") ?? ""
        let body = startRequestBody(request)
        Self.lock.withLock { Self.bodies[name, default: []].append(body) }
        let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(#"{"seq":1,"lineage":"named"}"#.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

@MainActor @Test func goalStartPinsItsCreatedLife() async throws {
    let config = URLSessionConfiguration.ephemeral
    config.protocolClasses = [GoalStartStub.self]
    let endpoint = try Endpoint(baseURL: #require(URL(string: "http://goal-start.test")), token: "old")
    let client = EvClient(endpoint: endpoint, clientName: UUID().uuidString, configuration: config)
    let server = try JSONDecoder().decode(
        ServerInfo.self,
        from: Data(#"{"api":13,"capabilities":["session-inputs-v3"]}"#.utf8)
    )
    let model = SessionsModel(clients: [client]) { _, _, _ in .init(sessions: [], info: server) }
    await model.refresh()
    var attempt = Attempt(
        machine: endpoint.baseURL,
        id: "s",
        place: .ownFolder,
        prompt: Draft(text: "check the fix", revision: 1, mode: .goal)
    )
    try attempt.prepare(on: client)
    #expect(attempt.requiresGuardedInput)
    #expect(!attempt.requiresFirstInput)
    let created = try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"s","incarnation":"created"}"#.utf8))
    let replacement = try JSONDecoder().decode(
        SessionInfo.self,
        from: Data(#"{"id":"s","incarnation":"replacement"}"#.utf8)
    )
    let missing = try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"s"}"#.utf8))

    var uncertain = attempt
    uncertain.uncertain = true
    #expect(throws: StartRefusal.self) { try uncertain.pinGoal(session: created) }
    uncertain.goalIncarnation = "created"
    await #expect(throws: StartRefusal.self) { try await uncertain.beginMode(on: client, in: model, session: created) }
    #expect(throws: StartRefusal.self) { try attempt.pinGoal(session: missing) }
    await #expect(throws: StartRefusal.self) { try await attempt.beginMode(on: client, in: model, session: created) }
    #expect(GoalStartStub.sent(client).isEmpty)

    try attempt.pinGoal(session: created)
    #expect(throws: StartRefusal.self) { try attempt.pinGoal(session: replacement) }
    await #expect(throws: StartRefusal.self) { try await attempt.beginMode(on: client, in: model, session: replacement)
    }
    let replaced = Endpoint(baseURL: endpoint.baseURL, token: "new")
    model.reconcile([EvClient(endpoint: replaced)])
    await #expect(throws: StartRefusal.self) { try await attempt.beginMode(on: client, in: model, session: created) }
    #expect(GoalStartStub.sent(client).isEmpty)

    model.reconcile([client])
    try await checkGoalCommand(attempt, client: client, model: model, session: created, server: server)
}

@MainActor
private func checkGoalCommand(
    _ attempt: Attempt, client: EvClient, model: SessionsModel, session: SessionInfo, server: ServerInfo
) async throws {
    let legacy = try JSONDecoder().decode(ServerInfo.self, from: Data(#"{"api":13,"capabilities":[]}"#.utf8))
    await #expect(throws: StartRefusal.self) {
        try await attempt.beginMode(on: client, in: model, session: session, server: legacy)
    }
    #expect(GoalStartStub.sent(client).isEmpty)
    try await attempt.beginMode(on: client, in: model, session: session, server: server)
    let sent = GoalStartStub.sent(client)
    #expect(sent.count == 1)
    let body = try #require(sent.first)
    let command = try #require(JSONSerialization.jsonObject(with: body) as? [String: Any])
    #expect(command["type"] as? String == "goal.set")
    #expect(command["id"] as? String == "s")
    #expect(command["objective"] as? String == "check the fix")
    #expect(command["expected_incarnation"] as? String == "created")
    #expect(command["expect"] as? [String: String] == ["kind": "absent"])

    try await attempt.beginMode(on: client, in: model, session: session, server: server)
    let repeated = try #require(GoalStartStub.sent(client).last)
    #expect(GoalStartStub.sent(client).count == 2)
    #expect(try JSONDecoder().decode(JSONValue.self, from: repeated) == JSONDecoder().decode(
        JSONValue.self,
        from: body
    ))
}
