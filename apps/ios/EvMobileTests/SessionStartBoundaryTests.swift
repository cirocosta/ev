@testable import ev
@testable import EvKit
import Foundation
import Testing

@MainActor @Test func typedIssueStartsUseTheirOwnCachedCapabilities() async throws {
    let old = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://legacy.test")), token: ""))
    let new = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://current.test")), token: ""))
    let decoder = JSONDecoder()
    let legacy = try decoder.decode(ServerInfo.self, from: Data(#"{"api":9,"name":"Legacy"}"#.utf8))
    let current = try decoder.decode(ServerInfo.self, from: Data(
        #"{"api":9,"name":"Current","capabilities":["github-issue-input-v1"]}"#.utf8
    ))
    let model = SessionsModel(clients: [old, new]) { owner, _, _, _ in
        .init(sessions: [], info: owner.cacheScope == old.cacheScope ? legacy : current)
    }
    var older = Attempt.next(after: nil, place: .ownFolder, project: nil, chosen: nil, target: old.endpoint.baseURL)
    await #expect(throws: StartRefusal.self) {
        _ = try await older.prepare(on: old, in: model, requiresIssueSupport: true)
    }

    await model.refresh()
    do {
        _ = try await older.prepare(on: old, in: model, requiresIssueSupport: true)
        Issue.record("the older pairing admitted a typed issue")
    } catch let refusal as StartRefusal {
        #expect(refusal.errorDescription == "Update ev on Legacy to start with GitHub issue inputs.")
    }
    #expect(try await older.prepare(on: old, in: model, requiresIssueSupport: false) == nil)

    var newer = Attempt.next(after: nil, place: .ownFolder, project: nil, chosen: nil, target: new.endpoint.baseURL)
    #expect(try await newer.prepare(on: new, in: model, requiresIssueSupport: true) == nil)
}

@MainActor @Test(arguments: ["ready", "preparing", "missing", "no-volume"])
func anUncertainTypedStartReadsItsOriginalSessionAfterRollback(state: String) async throws {
    let client = try StartReplyStub.makeClient(state: state)
    let model = try await StartReplyStub.ownerModel(client, issueSupport: true)
    let issues = try [#require(EvClient.GitHubIssueInput(
        number: 7, address: "https://github.com/fixture/app/issues/7",
        repository: GitHub.Repository(owner: "fixture", name: "app")
    ))]
    var attempt = Attempt(
        machine: client.endpoint.baseURL, id: "s1", place: .ownFolder,
        settings: StartSettings(provider: "", model: "fixture", effort: "low"),
        prompt: Draft(text: "Plan this issue", revision: 0, mode: .plan)
    )
    #expect(try await attempt.prepare(on: client, in: model, requiresIssueSupport: true) == nil)
    do {
        _ = try await attempt.send(on: client, issues: issues) { _ in }
        Issue.record("the terminal frame should be lost")
    } catch {
        let finished = await attempt.settle(after: error, usesIssueInputs: true) { _ in
            Issue.record("the lost terminal frame is ambiguous")
        }
        #expect(!finished && attempt.uncertain)
    }

    let rolledBack = try await StartReplyStub.ownerModel(client, issueSupport: false)
    let owner = try #require(attempt.client(in: rolledBack))
    do {
        let session: SessionInfo = if let recovered = try await attempt.prepare(
            on: owner,
            in: rolledBack,
            requiresIssueSupport: true
        ) {
            recovered
        } else {
            try await attempt.send(on: owner, issues: issues) { _ in }
        }
        #expect(state == "ready")
        #expect(session.id == attempt.id)
        try await attempt.beginMode(on: owner, in: rolledBack, session: session.id)
    } catch let refusal as StartRefusal {
        #expect(state != "ready")
        #expect(refusal.errorDescription?.contains("outcome is unknown") == true)
        #expect(attempt.uncertain && attempt.pairing == client.endpoint)
    }
    var expected = ["POST /v1/volume-sessions", "GET /v1/sessions/s1"]
    if state == "ready" {
        expected.append("POST /v1/sessions/s1/commands")
    }
    #expect(StartReplyStub.requests(for: client) == expected)
}

private final class StartReplyStub: URLProtocol, @unchecked Sendable {
    private static let lock = NSLock()
    private nonisolated(unsafe) static var seen: [String: [String]] = [:]

    static func makeClient(state: String) throws -> EvClient {
        let url = try #require(URL(string: "http://\(state).test"))
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [StartReplyStub.self]
        return EvClient(
            endpoint: Endpoint(baseURL: url, token: ""),
            clientName: UUID().uuidString,
            configuration: configuration
        )
    }

    static func requests(for client: EvClient) -> [String] {
        lock.withLock { seen[client.clientName, default: []] }
    }

    @MainActor
    static func ownerModel(_ client: EvClient, issueSupport: Bool) async throws -> SessionsModel {
        let capabilities = issueSupport ? ["github-issue-input-v1"] : []
        let data = try JSONSerialization.data(withJSONObject: ["api": 9, "name": "Owner", "capabilities": capabilities])
        let info = try JSONDecoder().decode(ServerInfo.self, from: data)
        let model = SessionsModel(clients: [client]) { _, _, _, _ in .init(sessions: [], info: info) }
        await model.refresh()
        return model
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
        Self.lock.withLock { Self.seen[name, default: []].append("\(method) \(url.path)") }
        let (status, body) = switch (method, url.path, url.host) {
        case ("POST", "/v1/volume-sessions", _): (200, "")
        case ("GET", "/v1/sessions/s1", "ready.test"):
            (200, #"{"id":"s1","volume":{"inputs":[{"name":"issue-7"}]},"provisioning":{"ready":true}}"#)
        case ("GET", "/v1/sessions/s1", "preparing.test"):
            (200, #"{"id":"s1","volume":{"inputs":[{"name":"issue-7"}]},"provisioning":{"ready":false}}"#)
        case ("GET", "/v1/sessions/s1", "no-volume.test"): (200, #"{"id":"s1","provisioning":{"ready":true}}"#)
        case ("POST", "/v1/sessions/s1/commands", "ready.test"): (200, #"{"seq":7}"#)
        default: (404, #"{"code":"not_found","message":"missing"}"#)
        }
        let response = HTTPURLResponse(url: url, statusCode: status, httpVersion: nil, headerFields: nil)!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(body.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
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
