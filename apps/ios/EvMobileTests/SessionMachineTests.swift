@testable import ev
@_spi(Fixtures) import EvKit
import Foundation
import Testing

@MainActor private func machineFact(_ model: SessionModel, in fleet: SessionsModel?) -> String? {
    SessionSheet.facts(of: model, in: fleet).first { $0.name == "Machine" }?.value
}

/// Two machines in one combined list: each session's details name the
/// machine that runs it, also when the page has read the session again
/// from a server, whose own entry names no machine (#2137).
@MainActor @Test func detailsNameTheMachineThatRunsTheSession() async throws {
    let hosts = ["mini", "xps"].map { URL(string: "http://\($0).test:7448")! }
    let clients = hosts.map { EvClient(endpoint: Endpoint(baseURL: $0, token: "")) }
    let lists = Lists()
    let fleet = SessionsModel(clients: clients, fetch: lists.fetch)
    let refresh = Task { await fleet.refresh() }
    await lists.settle(requests: 2)
    for n in 0 ..< 2 {
        let host = try #require(lists.requests[n].host())
        var fetched = SessionsModel.Fetched(projects: [:])
        // both servers use one session id: only the server tells them apart.
        fetched.sessions = try JSONDecoder().decode(
            [SessionInfo].self, from: Data(#"[{"id":"s","status":"idle","provider":"codex"}]"#.utf8)
        )
        fetched.info = try JSONDecoder().decode(
            ServerInfo.self, from: Data(#"{"api":9,"name":"\#(host.prefix { $0 != "." })-tailnet"}"#.utf8)
        )
        lists.answer(n, with: fetched)
    }
    await refresh.value
    #expect(fleet.sessions.count == 2)

    for (client, name) in zip(clients, ["mini-tailnet", "xps-tailnet"]) {
        let row = try #require(fleet.session(SessionRef(server: client.endpoint.baseURL, id: "s")))
        #expect(machineFact(SessionModel(client: client, id: "s", info: row), in: fleet) == name)
        let bare = try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"s","status":"idle"}"#.utf8))
        #expect(machineFact(SessionModel(client: client, id: "s", info: bare), in: fleet) == name)
    }

    // a machine that is not paired, or no list to ask, is not guessed at.
    let stranger = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://other.test:7448")), token: ""))
    let row = try #require(fleet.sessions.first)
    #expect(machineFact(SessionModel(client: stranger, id: "s", info: row), in: fleet) == "Unknown")
    #expect(machineFact(SessionModel(client: clients[0], id: "s", info: row), in: nil) == "Unknown")
}
