@testable import ev
import EvKit
import Foundation
import Testing

/// A replacement has reached the list while the success for an archive of
/// the old session is still on its way. The success belongs to the old row.
@MainActor @Test(arguments: ["running", "approval"])
func aDelayedArchiveSuccessPreservesAnAlreadyVisibleReplacement(status: String) async throws {
    let server = try #require(URL(string: "http://archive.test:7448"))
    let client = EvClient(endpoint: Endpoint(baseURL: server, token: ""))
    let lists = Lists()
    let model = SessionsModel(clients: [client], fetch: lists.fetch)
    let ref = SessionRef(server: server, id: "42")

    for (n, life) in ["first", "replacement"].enumerated() {
        let poll = Task { await model.refresh() }
        await lists.settle(requests: n + 1)
        let body = #"{"id":"42","status":"\#(status)","project_id":"p","#
            + #""incarnation":"\#(life)","updated":"2026-11-21T20:00:00Z"}"#
        let session = try JSONDecoder().decode(SessionInfo.self, from: Data(body.utf8))
        lists.answer(n, with: SessionsModel.Fetched(sessions: [session], projects: ["p": "App"], tag: life))
        await poll.value
        try #require(model.session(ref)?.incarnation == life)
    }

    // The receipt is applied before its scheduled refresh can run.
    model.archived(ref, incarnation: "first")
    #expect(model.session(ref)?.incarnation == "replacement")
    #expect(model.projectCounts == ["App": 1])
    #expect(model.machines[0].running == (status == "running" ? 1 : 0))
    #expect(model.machines[0].waiting == (status == "approval" ? 1 : 0))
    await lists.settle(requests: 3)
    #expect(lists.tags[2] == "replacement", "the current snapshot still matches the server's tag")
    lists.answerUnchanged(2)

    // A matching receipt updates the counts even if no new poll succeeds.
    model.sessionOpened()
    model.archived(ref, incarnation: "replacement")
    #expect(model.session(ref) == nil)
    #expect(model.projectCounts.isEmpty)
    #expect(model.machines[0].running == 0 && model.machines[0].waiting == 0)
}
