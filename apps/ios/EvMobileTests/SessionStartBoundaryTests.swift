@testable import ev
@testable import EvKit
import Foundation
import Testing

/// The first typed-issue create commits on the server, but its terminal
/// frame is lost. The resume sends the same id and the same issue inputs,
/// gets back the one provisioned session, and sends its opening command
/// once.
@MainActor @Test func aLostTerminalFrameResumesTheSameTypedStart() async throws {
    let client = LostFrameStub.makeClient()
    let info = try JSONDecoder().decode(
        ServerInfo.self,
        from: Data(#"{"api":12,"name":"Owner","capabilities":["session-inputs-v3"]}"#.utf8)
    )
    let model = SessionsModel(clients: [client]) { _, _, _ in .init(sessions: [], info: info) }
    await model.refresh()
    let issues = try [#require(EvClient.GitHubIssueInput(
        number: 7, address: "https://github.com/fixture/app/issues/7",
        repository: GitHub.Repository(owner: "fixture", name: "app")
    ))]
    var attempt = Attempt(
        machine: client.endpoint.baseURL, id: "s1", place: .ownFolder,
        settings: StartSettings(provider: "", model: "fixture", effort: "low"),
        prompt: Draft(text: "Plan this issue", revision: 0, mode: .plan)
    )
    attempt.labels = [SessionLabel(named: "release")]
    try attempt.prepare(on: client)
    do {
        _ = try await attempt.send(on: client, issues: issues) { _ in }
        Issue.record("the terminal frame should be lost")
    } catch {
        let finished = await attempt.settle(after: error, usesIssueInputs: true) { _ in
            Issue.record("the lost terminal frame is ambiguous")
        }
        #expect(!finished && attempt.uncertain)
    }

    let owner = try #require(attempt.client(in: model))
    try attempt.prepare(on: owner)
    let session = try await attempt.send(on: owner, issues: issues) { _ in }
    #expect(session.id == attempt.id)
    try await attempt.beginMode(on: owner, in: model, session: session)
    #expect(LostFrameStub.requests(for: client) == [
        "POST /v1/volume-sessions", "POST /v1/volume-sessions", "POST /v1/sessions/s1/commands",
    ])
    let creates = LostFrameStub.creates(for: client)
    #expect(creates.count == 2 && creates[0] == creates[1], "the resume repeats the same id and inputs")
    #expect((creates[0]["labels"] as? [[String: String]])?.map { $0["name"] } == ["release"])
}

@MainActor @Test func anUncertainVoiceStartVerifiesItsOriginalMachine() async throws {
    let first = LostFrameStub.makeClient()
    let second = LostFrameStub.makeClient(host: "compatible.test")
    let original = first.endpoint.baseURL
    let model = SessionsModel(clients: [first, second]) { client, _, _ in
        if client.endpoint.baseURL == original {
            throw EvError.incompatible(evAPIVersion - 1)
        }
        return try .init(sessions: [], info: labelsInfo())
    }
    var lost = Attempt.next(after: nil, place: .ownFolder, project: nil, live: true, chosen: nil, target: original)
    lost.settings = StartSettings(provider: "", model: "fixture", effort: "low")
    try lost.prepare(on: first)
    lost.uncertain = true
    let start = SessionStart()
    start.attempt = lost
    await model.refresh()
    let target = try #require(model.startTarget(nil))
    #expect(target.client === second)
    let retry = Attempt.next(
        after: start.attempt, place: .ownFolder, project: nil, live: true, chosen: nil, target: target.id
    )
    #expect(retry == lost)
    do {
        _ = try await start.create(retry, live: true, model: model) { _ in }
        Issue.record("resumed on an incompatible server")
    } catch {
        #expect(error.localizedDescription.contains("API \(evAPIVersion - 1)"))
    }
    #expect(start.attempt == lost)
    #expect(LostFrameStub.requests(for: first).isEmpty)
    #expect(LostFrameStub.requests(for: second).isEmpty)
}

/// A server whose first volume create commits without its terminal frame.
private final class LostFrameStub: URLProtocol, @unchecked Sendable {
    private static let lock = NSLock()
    private nonisolated(unsafe) static var seen: [String: [String]] = [:]
    private nonisolated(unsafe) static var bodies: [String: [NSDictionary]] = [:]

    static func makeClient(host: String = "lost-frame.test") -> EvClient {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [LostFrameStub.self]
        return EvClient(
            endpoint: Endpoint(baseURL: URL(string: "http://\(host)")!, token: ""),
            clientName: UUID().uuidString,
            configuration: configuration
        )
    }

    static func requests(for client: EvClient) -> [String] {
        lock.withLock { seen[client.clientName, default: []] }
    }

    static func creates(for client: EvClient) -> [NSDictionary] {
        lock.withLock { bodies[client.clientName, default: []] }
    }

    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        guard let url = request.url, let method = request.httpMethod,
              let name = request.value(forHTTPHeaderField: "X-Ev-Client") else { return }
        let body = startRequestBody(request)
        let (status, reply) = Self.lock.withLock { () -> (Int, String) in
            Self.seen[name, default: []].append("\(method) \(url.path)")
            switch (method, url.path) {
            case ("POST", "/v1/volume-sessions"):
                if let object = try? JSONSerialization.jsonObject(with: body) as? NSDictionary {
                    Self.bodies[name, default: []].append(object)
                }
                // the first create commits, and its terminal frame is lost.
                guard Self.bodies[name, default: []].count > 1 else { return (200, "") }
                return (
                    200,
                    #"{"type":"result","result":{"id":"s1","incarnation":"fixture","#
                        + #""volume":{"inputs":[{"name":"issue-7"}]},"#
                        + #""provisioning":{"ready":true}}}"# + "\n"
                )
            case ("POST", "/v1/sessions/s1/commands"): return (200, #"{"seq":7,"lineage":"named"}"#)
            default: return (404, #"{"code":"not_found","message":"missing"}"#)
            }
        }
        let response = HTTPURLResponse(url: url, statusCode: status, httpVersion: nil, headerFields: nil)!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(reply.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

func startRequestBody(_ request: URLRequest) -> Data {
    if let data = request.httpBody {
        return data
    }
    guard let stream = request.httpBodyStream else { return Data() }
    stream.open()
    defer { stream.close() }
    var data = Data()
    var buffer = [UInt8](repeating: 0, count: 1024)
    while stream.hasBytesAvailable {
        let count = stream.read(&buffer, maxLength: buffer.count)
        guard count > 0 else { break }
        data.append(buffer, count: count)
    }
    return data
}

/// The first create was admitted but its HTTP reply was replaced by a
/// gateway error. Automatic routing would send the retry elsewhere.
@MainActor @Test(arguments: ["", "upstream_timeout"])
func aGatewayErrorKeepsTheAdmittedStart(code: String) async throws {
    let a = try #require(URL(string: "http://a.test"))
    let b = try #require(URL(string: "http://b.test"))
    var first = Attempt.next(after: nil, place: .ownFolder, project: nil, chosen: nil, target: a)
    let error = EvError(status: 408, code: code, message: "gateway timeout")
    let finished = await first.settle(after: error) { _ in Issue.record("a gateway error is ambiguous") }
    let retry = Attempt.next(after: finished ? nil : first, place: .ownFolder, project: nil, chosen: nil, target: b)
    #expect(retry.id == first.id)
    #expect(retry.machine == first.machine)
}

/// A preparation error frame can describe failure on either side of the
/// durable session header. Only an authoritative absence allows a new key.
@MainActor @Test(arguments: ["exists", "absent", "gateway404", "offline"])
func aRepositoryRefusalChecksTheOriginalSession(lookup: String) async throws {
    let target = try #require(URL(string: "http://a.test"))
    let place = Workplace.repositories([EvClient.Repository(url: "https://example.test/ev", branch: "main")])
    var first = Attempt.next(after: nil, place: place, project: nil, chosen: nil, target: target)
    let admittedID = first.id
    let refusal = EvError(status: 409, code: "conflict", message: "preparation failed")
    var reads: [String] = []
    let finished = await first.settle(after: refusal) { id in
        reads.append(id)
        if lookup == "absent" {
            throw EvError(status: 404, code: "not_found", message: "no such session")
        }
        if lookup == "gateway404" {
            throw EvError(status: 404, code: "", message: "gateway")
        }
        if lookup == "offline" {
            throw URLError(.networkConnectionLost)
        }
    }
    let retry = Attempt.next(after: finished ? nil : first, place: place, project: nil, chosen: nil, target: target)
    #expect(reads == [admittedID])
    #expect((retry.id == admittedID) == (lookup != "absent"))
}

/// Both instances are built from one Started destination, which carries
/// the id the start kept its message under. A follow of either submits
/// the staged Outgoing with exactly that ID and text.
@MainActor @Test func rebuildingAStartedDestinationKeepsItsFirstInput() throws {
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://a.test")), token: ""))
    let ref = SessionRef(server: client.endpoint.baseURL, id: EvID.make())
    let route = Started(ref: ref, message: "one prompt", input: EvID.make())
    let first = SessionModel(client: client, id: ref.id, info: nil, first: route.message, firstID: route.input)
    let rebuilt = SessionModel(client: client, id: ref.id, info: nil, first: route.message, firstID: route.input)
    let old = try #require(first.outgoing.first)
    let next = try #require(rebuilt.outgoing.first)
    #expect(next.id == old.id && old.id == route.input)
    #expect(next.text == old.text)
}

private final class PlanSetupStub: URLProtocol, @unchecked Sendable {
    private static let lock = NSLock()
    private nonisolated(unsafe) static var bodies: [Data] = []
    static func reset() {
        lock.withLock { bodies = [] }
    }

    static func sent() -> [Data] {
        lock.withLock { bodies }
    }

    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        let data = startRequestBody(request)
        Self.lock.withLock { Self.bodies.append(data) }
        let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(#"{"seq":1,"lineage":"named"}"#.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

@MainActor @Test func planStartupUsesCreatedIncarnation() async throws {
    PlanSetupStub.reset()
    let config = URLSessionConfiguration.ephemeral
    config.protocolClasses = [PlanSetupStub.self]
    let client = try EvClient(
        endpoint: Endpoint(baseURL: #require(URL(string: "http://plan.test")), token: ""),
        clientName: "plan-test",
        configuration: config
    )
    let server = try JSONDecoder().decode(
        ServerInfo.self,
        from: Data(#"{"api":12,"capabilities":["session-inputs-v3"]}"#.utf8)
    )
    let model = SessionsModel(clients: [client]) { _, _, _ in .init(sessions: [], info: server) }
    await model.refresh()
    var attempt = Attempt(
        machine: client.endpoint.baseURL,
        id: "s",
        place: .ownFolder,
        prompt: Draft(text: "work", revision: 1, mode: .plan)
    )
    try attempt.prepare(on: client)
    let session = try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"s","incarnation":"created"}"#.utf8))
    let receipt = try await attempt.beginMode(on: client, in: model, session: session)
    #expect(receipt == SessionModel.PlanningReceipt(lineage: "named", sequence: 1))
    let body = try #require(PlanSetupStub.sent().first)
    let object = try #require(JSONSerialization.jsonObject(with: body) as? [String: Any])
    #expect(object["expected_incarnation"] as? String == "created")
    let unknown = try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"s"}"#.utf8))
    await #expect(throws: StartRefusal.self) { try await attempt.beginMode(on: client, in: model, session: unknown) }
    #expect(PlanSetupStub.sent().count == 1)

    let detail = SessionModel(client: client, id: session.id, info: session)
    detail.supportsSessionInputs = true
    detail.receive(.named("named"))
    let start = #"{"seq":1,"type":"session","session":{"id":"s","incarnation":"created"}}"#
    try detail.receive(.event(JSONDecoder().decode(Event.self, from: Data(start.utf8))))
    detail.receive(liveFrame())
    guard case .accepted = await detail.confirmPlan() else { Issue.record("plan was not confirmed"); return }
    let confirmed = try #require(PlanSetupStub.sent().last)
    let confirmation = try #require(JSONSerialization.jsonObject(with: confirmed) as? [String: Any])
    #expect(confirmation["expected_incarnation"] as? String == "created")
}

@MainActor @Test func oldServerCannotStartAGuardedInput() async throws {
    PlanSetupStub.reset()
    let config = URLSessionConfiguration.ephemeral
    config.protocolClasses = [PlanSetupStub.self]
    let client = try EvClient(
        endpoint: Endpoint(baseURL: #require(URL(string: "http://plan.test")), token: ""),
        clientName: "legacy-start",
        configuration: config
    )
    let old = try JSONDecoder().decode(ServerInfo.self, from: Data(#"{"api":12,"capabilities":[]}"#.utf8))
    let model = SessionsModel(clients: [client]) { _, _, _ in .init(sessions: [], info: old) }
    await model.refresh()
    let attempt = Attempt(
        machine: client.endpoint.baseURL,
        id: "s",
        place: .ownFolder,
        prompt: Draft(text: "hello", revision: 1, mode: nil)
    )
    #expect(attempt.requiresGuardedInput)
    do {
        _ = try await attempt.requireGuardedServer(on: client, in: model)
        Issue.record("legacy server was accepted for input")
    } catch {
        #expect(error.localizedDescription.localizedCaseInsensitiveContains("upgrade"))
    }
    #expect(PlanSetupStub.sent().isEmpty)
}

@MainActor @Test func forwardChecksCurrentServerCapabilitiesBeforePosting() async throws {
    PlanSetupStub.reset()
    let config = URLSessionConfiguration.ephemeral
    config.protocolClasses = [PlanSetupStub.self]
    let client = try EvClient(
        endpoint: Endpoint(baseURL: #require(URL(string: "http://plan.test")), token: ""),
        clientName: "legacy-forward",
        configuration: config
    )
    let old = try JSONDecoder().decode(ServerInfo.self, from: Data(#"{"api":12,"capabilities":[]}"#.utf8))
    let model = SessionsModel(clients: [client]) { _, _, _ in .init(sessions: [], info: old) }
    await model.refresh()
    let destination = SessionRef(server: client.endpoint.baseURL, id: "destination")
    let source = AnswerRef(session: SessionRef(server: client.endpoint.baseURL, id: "source"), turn: "t")
    await model.forwards.send(
        "answer",
        answer: source,
        to: destination,
        place: "destination",
        supportsSessionInputs: true,
        incarnation: "fixture",
        pairing: client.endpoint
    )?.value
    guard case let .refused(error) = model.forwards.outcomes[source] else {
        Issue.record("forward was not refused")
        return
    }
    #expect(error.summary.localizedCaseInsensitiveContains("upgrade"))
    #expect(PlanSetupStub.sent().isEmpty)
}
