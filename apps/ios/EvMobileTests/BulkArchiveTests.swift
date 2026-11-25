@testable import ev
import EvKit
import Foundation
import Testing

/// Archiving several sessions at once (#1484): each as the life picked,
/// only while idle, through the single-row archive, said once for all.
@MainActor
private final class Sent {
    var ids: [String] = []
}

@MainActor
struct BulkArchiveTests {
    let server = URL(string: "http://bulk.test:7448")!

    func row(_ id: String, _ status: String, life: String = "A") throws -> SessionInfo {
        let json = #"{"id":"\#(id)","status":"\#(status)","project_id":"p","incarnation":"\#(life)","#
            + #""updated":"2026-11-21T20:00:00Z"}"#
        return try JSONDecoder().decode(SessionInfo.self, from: Data(json.utf8))
    }

    /// A list showing `rows` on one server.
    func model(_ rows: [SessionInfo]) async -> SessionsModel {
        let client = EvClient(endpoint: Endpoint(baseURL: server, token: ""))
        let lists = Lists()
        let model = SessionsModel(clients: [client], fetch: lists.fetch)
        let poll = Task { await model.refresh() }
        await lists.settle(requests: 1)
        lists.answer(0, with: SessionsModel.Fetched(sessions: rows, projects: ["p": "App"], tag: "t"))
        await poll.value
        return model
    }

    func pick(_ id: String, _ life: String = "A") -> Picked {
        Picked(ref: SessionRef(server: server, id: id), incarnation: life)
    }

    @Test func onlyIdleSessionsArePickable() throws {
        #expect(try row("1", "idle").pickable)
        #expect(try !row("2", "running").pickable)
        #expect(try !row("3", "approval").pickable)
        #expect(try !row("4", "question").pickable)
        #expect(try !row("5", "provisioning").pickable)
    }

    /// Picked idle rows go through the single-row archive; one picked as a
    /// life since replaced, and one that became active, are not sent.
    @Test func eachPickedLifeIsArchivedOnlyWhileIdle() async throws {
        let model = await model([
            try row("1", "idle"), try row("2", "idle"), try row("3", "running"), try row("4", "idle", life: "B"),
        ])
        let sent = Sent()
        let outcome = await model.archive(picked: [pick("1"), pick("2"), pick("3"), pick("4")]) { s in
            sent.ids.append(s.id)
            return .done
        }
        #expect(Set(sent.ids) == ["1", "2"], "only the idle rows of the lives picked")
        #expect(outcome == BulkOutcome(archived: 2, changed: 1, replaced: 1, failed: 0))
        #expect(model.failure == "2 archived · 1 became active · 1 replaced")
    }

    /// Every answer of the single-row archive is counted once.
    @Test func everyAnswerIsCounted() async throws {
        let model = try await model((1 ... 4).map { try row(String($0), "idle") })
        let answers: [String: Archived?] = [
            "1": .done, "2": .turnMoved, "3": .replaced, "4": nil,
        ]
        let outcome = await model.archive(picked: [pick("1"), pick("2"), pick("3"), pick("4")], together: 2) {
            answers[$0.id].flatMap(\.self)
        }
        #expect(outcome == BulkOutcome(archived: 1, changed: 1, replaced: 1, failed: 1))
        #expect(!outcome.settled)
    }

    @Test func aSettledBatchSaysNothing() async throws {
        let model = await model([try row("1", "idle")])
        let outcome = await model.archive(picked: [pick("1")]) { _ in .done }
        #expect(outcome.settled && model.failure == nil)
    }
}
