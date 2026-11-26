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
    let sessions = try ["running", "provisioning", "idle", "approval"].enumerated().map { n, status in
        let project = n < 2 ? "app" : "other"
        let line = #"{"id":"\#(n)","status":"\#(status)","updated":"2026-11-21T20:00:00Z","project_id":"\#(project)"}"#
        return try JSONDecoder().decode(SessionInfo.self, from: Data(line.utf8))
    }
    let task = Task { await model.refresh() }
    await lists.settle(requests: 1)
    lists.answer(0, with: SessionsModel.Fetched(sessions: sessions, projects: ["app": "App", "other": "Other"]))
    await task.value

    #expect(model.running.count == 2)
    #expect(model.machines[0].running == model.running.count)
    #expect(model.machines[0].waiting == 1)
    #expect(model.subtitle(for: .machine(url)) == "1 needs you · 2 running")
    #expect(model.subtitle(for: .project("App")) == "2 running")
}
