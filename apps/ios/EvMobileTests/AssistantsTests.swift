@testable import ev
import EvKit
import Foundation
import Testing

private func rows(_ json: String) throws -> [SessionInfo] {
    try JSONDecoder().decode([SessionInfo].self, from: Data(json.utf8))
}

private func info(_ name: String, _ capabilities: [String]) throws -> ServerInfo {
    let list = capabilities.map { "\"\($0)\"" }.joined(separator: ",")
    return try JSONDecoder().decode(
        ServerInfo.self, from: Data(#"{"api":9,"name":"\#(name)","capabilities":[\#(list)]}"#.utf8)
    )
}

/// Each machine has its own, apart from the sessions, and an older server
/// has none.
@MainActor @Test func eachMachineHasItsOwnAssistant() async throws {
    let hosts = ["mini", "xps", "old"].map { URL(string: "http://\($0).test:7448")! }
    let lists = Lists()
    let model = SessionsModel(
        clients: hosts.map { EvClient(endpoint: Endpoint(baseURL: $0, token: "")) }, fetch: lists.fetch
    )
    let task = Task { await model.refresh() }
    await lists.settle(requests: 3)
    for n in 0 ..< 3 {
        var fetched = SessionsModel.Fetched(projects: [:])
        switch lists.requests[n] {
        case hosts[0]:
            fetched.info = try info("mini", ["assistant-v1"])
            fetched.sessions = try rows("""
            [{"id":"first","status":"closed","assistant":{"chapter":1}},
             {"id":"now","status":"approval","assistant":{"chapter":2}},
             {"id":"work","status":"idle","title":"Work"}]
            """)
        case hosts[1]:
            fetched.info = try info("xps", ["assistant-v1"])
            fetched.sessions = []
        default:
            fetched.info = try info("old", [])
            fetched.sessions = []
        }
        lists.answer(n, with: fetched)
    }
    await task.value

    let all = model.assistants(in: .all)
    #expect(all.map(\.machine) == ["mini", "xps"])
    // the open chapter, or none before it is first used.
    #expect(all.map(\.session?.id) == ["now", nil])
    #expect(model.assistants(in: .machine(hosts[1])).map(\.machine) == ["xps"])
    #expect(model.assistants(in: .project("App")).isEmpty)

    #expect(model.sessions.map(\.id) == ["work"])
    #expect(model.count(in: .machine(hosts[0])) == 1)
    // one that waits on the person is still said to.
    #expect(model.subtitle(for: .all) == "1 needs you")
    #expect(model.waiting == 1)
    #expect(model.name(of: hosts[1]) == "xps")
    // a link to it finds it.
    #expect(model.session(SessionRef(server: hosts[0], id: "now"))?.assistant != nil)

    model.reconcile([])
    #expect(model.assistantSessions.isEmpty)
}

/// A machine that has only its assistant says how that stands.
@MainActor @Test func anAssistantAloneIsSpokenOf() async throws {
    let host = try #require(URL(string: "http://mini.test:7448"))
    let lists = Lists()
    let model = SessionsModel(
        clients: [EvClient(endpoint: Endpoint(baseURL: host, token: ""))], fetch: lists.fetch
    )
    let task = Task { await model.refresh() }
    await lists.settle(requests: 1)
    var fetched = SessionsModel.Fetched(projects: [:])
    fetched.info = try info("mini", ["assistant-v1"])
    fetched.sessions = try rows(#"[{"id":"now","status":"approval","assistant":{"chapter":1}}]"#)
    lists.answer(0, with: fetched)
    await task.value
    #expect(model.count(in: .machine(host)) == 0)
    #expect(model.subtitle(for: .machine(host)) == "1 needs you")
}
