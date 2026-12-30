@testable import ev
@testable import EvKit
import Foundation
import Synchronization
import Testing

/// One paired machine on which the server changes between refreshes.
private final class PairedServer: URLProtocol, @unchecked Sendable {
    struct State {
        var api = evAPIVersion - 1
        var paths: [String] = []
        var tags: [String?] = []
    }

    static let state = Mutex(State())

    override static func canInit(with _: URLRequest) -> Bool {
        true
    }

    override static func canonicalRequest(for request: URLRequest) -> URLRequest {
        request
    }

    override func startLoading() {
        let url = request.url!
        let body = Self.state.withLock { state in
            state.paths.append(url.path)
            if url.path == "/v1/info" {
                return #"{"api":\#(state.api),"name":"private-name","capabilities":["session-labels-v2"]}"#
            }
            state.tags.append(request.value(forHTTPHeaderField: "If-None-Match"))
            return #"[{"id":"42","title":"one","status":"idle","updated":"2026-11-21T20:00:00Z"}]"#
        }
        let reply = HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: ["ETag": "v1"])!
        client?.urlProtocol(self, didReceive: reply, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(body.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

@MainActor
@Test
func pairedMachineChecksVersionBeforeListingAndRecovers() async throws {
    let server = try #require(URL(string: "http://paired.test"))
    let config = URLSessionConfiguration.ephemeral
    config.protocolClasses = [PairedServer.self]
    let client = EvClient(
        endpoint: Endpoint(baseURL: server, token: "private-token"),
        clientName: "version-test",
        configuration: config
    )
    let model = SessionsModel(clients: [client])
    let initialCatalog: StartCatalogKey? = StartCatalogKey(model.machines[0], retry: 0)
    #expect(initialCatalog == nil)
    PairedServer.state.withLock { $0 = .init() }
    await model.refresh(only: server)
    #expect(model.error?.summary.contains("API \(evAPIVersion - 1)") == true)
    #expect(PairedServer.state.withLock { $0.paths } == ["/v1/info"])
    #expect(model.sessions.isEmpty)

    PairedServer.state.withLock { $0.api = evAPIVersion }
    await model.refresh(only: server)
    #expect(model.error == nil && model.sessions.count == 1)
    #expect(model.keepsLabels(server))
    let verifiedCatalog: StartCatalogKey? = StartCatalogKey(model.machines[0], retry: 0)
    #expect(verifiedCatalog != nil)

    PairedServer.state.withLock { $0.api = evAPIVersion + 1 }
    await model.refresh()
    #expect(model.error?.summary.contains("API \(evAPIVersion + 1)") == true)
    #expect(model.error?.whole.contains("private-") == false)
    #expect(model.machines.first?.info == nil)
    let staleCatalog: StartCatalogKey? = StartCatalogKey(model.machines[0], retry: 0)
    #expect(staleCatalog == nil)
    #expect(model.sessions.isEmpty)
    #expect(PairedServer.state.withLock { $0.tags.count } == 1)

    PairedServer.state.withLock { $0.api = evAPIVersion }
    await model.refresh(only: server)
    await model.refresh()
    #expect(model.error == nil && model.sessions.count == 1)
    #expect(PairedServer.state.withLock { $0.tags } == [nil, nil, "v1"])
    #expect(PairedServer.state.withLock { $0.paths.suffix(3) } == ["/v1/info", "/v1/sessions", "/v1/sessions"])
}

@MainActor
@Test
func targetedRefreshCannotBypassAnOutstandingVersionCheck() async throws {
    let url = try #require(URL(string: "http://refresh.test"))
    let client = EvClient(endpoint: Endpoint(baseURL: url, token: ""))
    let lists = Lists()
    let model = SessionsModel(clients: [client]) { client, check, tag in
        let index = lists.requests.count
        let response = try await lists.fetch(client, info: check, tag: tag)
        if index == 2, check {
            throw EvError.incompatible(evAPIVersion + 1)
        }
        return response
    }
    let initial = Task { await model.refresh(only: url) }
    await lists.settle(requests: 1)
    try lists.answer(0, title: "old", info: labelsInfo())
    await initial.value
    #expect(model.keepsLabels(url))

    let full = Task { await model.refresh() }
    await lists.settle(requests: 2)
    let targeted = Task { await model.refresh(only: url) }
    await lists.settle(requests: 3)
    lists.answerEmpty(2)
    await targeted.value
    try lists.answer(1, title: "stale", info: labelsInfo())
    await full.value
    #expect(model.reach == .none && model.sessions.isEmpty)
    #expect(!model.keepsLabels(url))
}

@MainActor
@Test
func anArchiveCannotCountAsAVersionCheck() async throws {
    let url = try #require(URL(string: "http://archive.test"))
    let client = EvClient(endpoint: Endpoint(baseURL: url, token: ""))
    let lists = Lists()
    var checks: [Bool] = []
    let model = SessionsModel(clients: [client]) { client, check, tag in
        checks.append(check)
        return try await lists.fetch(client, info: check, tag: tag)
    }
    let initial = Task { await model.refresh(only: url) }
    await lists.settle(requests: 1)
    try lists.answer(0, title: "one", info: labelsInfo())
    await initial.value
    let full = Task { await model.refresh() }
    await lists.settle(requests: 2)
    model.archivedOnServer(SessionRef(server: url, id: "42"))
    await lists.settle(requests: 3)
    #expect(checks == [true, true, true])
    lists.answerEmpty(2)
    lists.answerEmpty(1)
    await full.value
}

@MainActor
@Test
func aSecondMachineCanFollowAlertsWhileTheFirstSessionIsOpen() async throws {
    let first = try #require(URL(string: "http://fast.test"))
    let second = try #require(URL(string: "http://slow.test"))
    let clients = [first, second].map { EvClient(endpoint: Endpoint(baseURL: $0, token: "")) }
    let lists = Lists()
    let model = SessionsModel(clients: clients, fetch: lists.fetch)
    let refresh = Task { await model.refresh() }
    await lists.settle(requests: 2)
    let a = try #require(lists.requests.firstIndex(of: first))
    let b = try #require(lists.requests.firstIndex(of: second))
    let data = Data(#"{"id":"1","status":"running","updated":"2026-11-21T20:00:00Z"}"#.utf8)
    let active = try JSONDecoder().decode(SessionInfo.self, from: data)
    try lists.answer(a, with: SessionsModel.Fetched(sessions: [active], info: labelsInfo()))
    for _ in 0 ..< 1000 where model.sessions.isEmpty {
        await Task.yield()
    }
    #expect(model.machines.first?.running == 1)
    #expect(model.verifiedMachines.map(\.id) == [first])
    #expect(model.startTarget(nil)?.id == first)
    #expect(model.startTarget(second)?.id == second)
    model.sessionOpened()
    try lists.answer(b, title: "behind the session", info: labelsInfo())
    await refresh.value
    #expect(model.machines.map(\.isCompatible) == [true, true])
    #expect(model.startTarget(nil)?.id == second)
    #expect(model.sessions.map(\.id) == ["1"])
}

@MainActor
@Test
func questionLinksStayWithThePairingWhileItsVersionIsPending() throws {
    let url = try #require(URL(string: "http://question.test"))
    let old = Endpoint(baseURL: url, token: "first")
    let new = Endpoint(baseURL: url, token: "second")
    let link = SessionLink(server: url, id: "s", ask: .question("q"))
    let alerts = Alerts()
    alerts.retain([old])
    alerts.ask(link)
    alerts.retain([new])
    #expect(alerts.asked == nil)
    alerts.ask(link)
    alerts.stopFollowing(old)
    #expect(alerts.asked != nil)
    alerts.stopFollowing(new)
    #expect(alerts.asked == nil)
}
