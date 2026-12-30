@testable import ev
import EvKit
import Foundation
import Testing

/// A machine's "N running", which also picks the least busy machine for
/// a new session, counts the sessions the summary tiles and the Running
/// section count: a provisioning session is busy too.
@MainActor
@Test
func aMachineCountsItsProvisioningSessionsAsRunning() async throws {
    let url = try #require(URL(string: "http://a.test:7448"))
    let lists = Lists()
    let model = SessionsModel(clients: [EvClient(endpoint: Endpoint(baseURL: url, token: ""))], fetch: lists.fetch)
    let sessions = try ["running", "provisioning", "idle", "question"].enumerated().map { n, status in
        let label = SessionLabel(key: "project", value: n < 2 ? "app" : "other")
        let line = #"{"id":"\#(n)","status":"\#(status)","updated":"2026-11-21T20:00:00Z","#
            + #""labels":[{"key":"\#(label.key)","value":"\#(label.value)"}]}"#
        return try JSONDecoder().decode(SessionInfo.self, from: Data(line.utf8))
    }
    let task = Task { await model.refresh() }
    await lists.settle(requests: 1)
    try lists.answer(0, with: SessionsModel.Fetched(sessions: sessions, info: labelsInfo()))
    await task.value

    #expect(model.running.count == 2)
    #expect(model.machines[0].running == model.running.count)
    #expect(model.machines[0].waiting == 1)
    #expect(model.subtitle(for: .machine(url)) == "1 needs you · 2 running")
    #expect(model.subtitle(for: .label(SessionLabel(key: "project", value: "app"))) == "2 running")
}

/// Two machines (#1444). A's session waits for its setup, B's last
/// setup attempt was refused for capacity: B's is not counted running,
/// so B is the less busy machine a new session goes to by itself, and
/// its row's mark and label say the setup failed, not that it runs or
/// that a turn failed. Once B's session is ready, it counts as any.
@MainActor
@Test
func aRefusedSetupIsNotCountedRunning() async throws {
    let (a, b) = try (#require(URL(string: "http://a.test:7448")), #require(URL(string: "http://b.test:7448")))
    let lists = Lists()
    let clients = [a, b].map { EvClient(endpoint: Endpoint(baseURL: $0, token: "")) }
    let model = SessionsModel(clients: clients, fetch: lists.fetch)
    func session(_ id: String, _ status: String, _ provisioning: String) throws -> SessionInfo {
        let line = #"{"id":"\#(id)","status":"\#(status)","updated":"2026-11-21T20:00:00Z","#
            + #""provisioning":\#(provisioning)}"#
        return try JSONDecoder().decode(SessionInfo.self, from: Data(line.utf8))
    }
    let pending = try session("p", "provisioning", #"{"ready":false}"#)
    let refused = try session(
        "r",
        "provisioning",
        #"{"ready":false,"error":{"message":"source unavailable"}}"#
    )
    let task = Task { await model.refresh() }
    await lists.settle(requests: 2)
    for n in 0 ..< 2 {
        let rows = lists.requests[n] == a ? [pending] : [refused]
        lists.answer(n, with: SessionsModel.Fetched(sessions: rows))
    }
    await task.value

    #expect(model.machines.map(\.running) == [1, 0])
    #expect(model.running.map(\.id) == ["p"])
    #expect(pending.glyph == "provisioning" && StatusGlyph.label(pending.glyph) == "Running")
    #expect(refused.glyph == "setup-failed")
    #expect(StatusGlyph.label(refused.glyph) == "Last setup attempt failed")
    let least = model.machines.min { ($0.running + $0.waiting) < ($1.running + $1.waiting) }
    #expect(least?.id == b)

    let ready = try session("r", "running", #"{"ready":true}"#)
    #expect(ready.isAtWork && ready.setback == nil && ready.glyph == "running")
}
