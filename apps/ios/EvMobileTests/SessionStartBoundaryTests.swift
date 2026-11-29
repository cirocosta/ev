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
    let info = try JSONDecoder().decode(ServerInfo.self, from: Data(#"{"api":10,"name":"Owner"}"#.utf8))
    let model = SessionsModel(clients: [client]) { _, _, _, _ in .init(sessions: [], info: info) }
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
    try await attempt.beginMode(on: owner, in: model, session: session.id)
    #expect(LostFrameStub.requests(for: client) == [
        "POST /v1/volume-sessions", "POST /v1/volume-sessions", "POST /v1/sessions/s1/commands",
    ])
    let creates = LostFrameStub.creates(for: client)
    #expect(creates.count == 2 && creates[0] == creates[1], "the resume repeats the same id and inputs")
}

/// A server whose first volume create commits without its terminal frame.
private final class LostFrameStub: URLProtocol, @unchecked Sendable {
    private static let lock = NSLock()
    private nonisolated(unsafe) static var seen: [String: [String]] = [:]
    private nonisolated(unsafe) static var bodies: [String: [NSDictionary]] = [:]

    static func makeClient() -> EvClient {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [LostFrameStub.self]
        return EvClient(
            endpoint: Endpoint(baseURL: URL(string: "http://lost-frame.test")!, token: ""),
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
        let body = Self.body(of: request)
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
                    #"{"type":"result","result":{"id":"s1","volume":{"inputs":[{"name":"issue-7"}]},"#
                        + #""provisioning":{"ready":true}}}"# + "\n"
                )
            case ("POST", "/v1/sessions/s1/commands"): return (200, #"{"seq":7}"#)
            default: return (404, #"{"code":"not_found","message":"missing"}"#)
            }
        }
        let response = HTTPURLResponse(url: url, statusCode: status, httpVersion: nil, headerFields: nil)!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(reply.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}

    private static func body(of request: URLRequest) -> Data {
        if let data = request.httpBody {
            return data
        }
        guard let stream = request.httpBodyStream else { return Data() }
        stream.open()
        defer { stream.close() }
        var data = Data()
        var buffer = [UInt8](repeating: 0, count: 1024)
        while stream.hasBytesAvailable {
            let n = stream.read(&buffer, maxLength: buffer.count)
            guard n > 0 else { break }
            data.append(buffer, count: n)
        }
        return data
    }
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
