@testable import ev
import EvKit
import Foundation
import Testing

@MainActor
private final class Sent {
    var ids: [String] = []
}

/// Archiving several sessions at once (#1484): each as the life picked,
/// only while idle, said once for all.
@MainActor
struct BulkArchiveTests {
    let guarded = URL(string: "http://guarded.test:7448")!

    func row(_ id: String, _ status: String, life: String = "A") throws -> SessionInfo {
        let json = #"{"id":"\#(id)","status":"\#(status)","project_id":"p","incarnation":"\#(life)","#
            + #""updated":"2026-11-21T20:00:00Z"}"#
        return try JSONDecoder().decode(SessionInfo.self, from: Data(json.utf8))
    }

    /// A row as the list shows it: labeled with its server.
    func listed(_ id: String) throws -> SessionInfo {
        var r = try row(id, "idle")
        r.server = guarded
        return r
    }

    func info() throws -> ServerInfo {
        let json = #"{"api":\#(evAPIVersion),"build":"b","name":"m","capabilities":[]}"#
        return try JSONDecoder().decode(ServerInfo.self, from: Data(json.utf8))
    }

    /// A server and its rows.
    struct Machine {
        let url: URL
        let rows: [SessionInfo]

        init(_ url: URL, _ rows: [SessionInfo]) {
            (self.url, self.rows) = (url, rows)
        }
    }

    /// A list with the rows of each server.
    func model(_ servers: [Machine], lists: Lists = Lists()) async throws -> SessionsModel {
        let clients = servers.map { EvClient(endpoint: Endpoint(baseURL: $0.url, token: "")) }
        let model = SessionsModel(clients: clients, fetch: lists.fetch)
        try await poll(model, lists, servers)
        return model
    }

    /// One poll of `model`, each server answering as `servers` say.
    func poll(_ model: SessionsModel, _ lists: Lists, _ servers: [Machine]) async throws {
        let before = lists.requests.count
        let poll = Task { await model.refresh() }
        await lists.settle(requests: before + servers.count)
        for machine in servers {
            let n = try #require(lists.requests.indices.last { lists.requests[$0] == machine.url })
            let fetched = try SessionsModel.Fetched(
                sessions: machine.rows, info: info(), projects: ["p": "App"], tag: "t"
            )
            lists.answer(n, with: fetched)
        }
        await poll.value
    }

    func pick(_ id: String, _ life: String = "A", on server: URL? = nil) -> Picked {
        Picked(ref: SessionRef(server: server ?? guarded, id: id), incarnation: life)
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
        let rows = try [row("1", "idle"), row("2", "idle"), row("3", "running"), row("4", "idle", life: "B")]
        let model = try await model([Machine(guarded, rows)])
        let sent = Sent()
        let outcome = await model.archive(picked: [pick("1"), pick("2"), pick("3"), pick("4")]) { s in
            sent.ids.append(s.id)
            return .done
        }
        #expect(Set(sent.ids) == ["1", "2"], "only the idle rows of the lives picked")
        #expect(outcome == BulkOutcome(archived: 2, changed: 1, replaced: 1))
        #expect(model.failure == "2 archived · 1 became active · 1 replaced")
    }

    /// A pick with no life to guard the archive by is never sent: a row
    /// that names none is malformed, and counts as failed.
    @Test func aPickWithNoLifeIsNotSent() async throws {
        let model = try await model([Machine(guarded, [row("1", "idle"), row("2", "idle", life: "")])])
        let sent = Sent()
        let outcome = await model.archive(picked: [pick("1"), pick("2", "")]) { s in
            sent.ids.append(s.id)
            return .done
        }
        #expect(sent.ids == ["1"], "no write for a pick with no life")
        #expect(outcome == BulkOutcome(archived: 1, failed: 1))
        #expect(model.failure == "1 archived · 1 could not be archived")
    }

    /// A turn that started between the read and the archive is refused by
    /// the guarded server, under its lock: counted as changed, not closed.
    @Test func aTurnStartedAfterTheReadIsNotClosed() async throws {
        let model = try await model([Machine(guarded, [row("1", "idle"), row("2", "idle")])])
        let outcome = await model.archive(picked: [pick("1"), pick("2")]) { s in
            s.id == "1" ? .turnMoved : .done
        }
        #expect(outcome == BulkOutcome(archived: 1, changed: 1))
    }

    /// A row closed with a cleanup problem counts as archived, is not to
    /// be archived again, and its warning is still said for the batch.
    @Test func aCleanupWarningIsSaidNotRetried() async throws {
        let model = try await model([Machine(guarded, (1 ... 4).map { try row(String($0), "idle") })])
        let outcome = await model.archive(picked: [pick("1"), pick("2"), pick("3"), pick("4")]) {
            $0.id == "4" ? .doneWith(problem: "worktree left behind") : .done
        }
        #expect(outcome == BulkOutcome(archived: 4, warned: 1))
        #expect(outcome.settled, "all closed: nothing to retry")
        #expect(model.failure == "4 archived · 1 cleanup warning")
    }

    /// Every answer of the single-row archive is counted once.
    @Test func everyAnswerIsCounted() async throws {
        let model = try await model([Machine(guarded, (1 ... 4).map { try row(String($0), "idle") })])
        let answers: [String: Archived?] = ["1": .done, "2": .turnMoved, "3": .replaced, "4": nil]
        let outcome = await model.archive(picked: [pick("1"), pick("2"), pick("3"), pick("4")], together: 2) {
            answers[$0.id].flatMap(\.self)
        }
        #expect(outcome == BulkOutcome(archived: 1, changed: 1, replaced: 1, failed: 1))
        #expect(!outcome.settled)
    }

    // MARK: the selection

    /// Picks hidden by search or scope are not archived: the confirmation
    /// fixes the picks shown, and the batch sends exactly those.
    @Test func onlyThePicksShownWhenConfirmedAreSent() async throws {
        let shown = try [listed("1")]
        let bulk = BulkSelection()
        bulk.begin()
        bulk.picked = [pick("1"), pick("2")]
        bulk.confirm(shown) // "2" is filtered out now.
        #expect(bulk.pending == [pick("1")])
        bulk.picked.insert(pick("3")) // changed after confirming: not sent.
        var sent: Set<Picked> = []
        await bulk.archive { batch in
            sent = batch
            return BulkOutcome(archived: batch.count)
        }
        #expect(sent == [pick("1")])
        #expect(!bulk.selecting, "a full success leaves selecting")
    }

    /// While a batch runs, Done and Select do nothing: its result lands on
    /// the selection it came from.
    @Test func aRunningBatchFreezesTheSelection() async throws {
        let bulk = BulkSelection()
        bulk.begin()
        bulk.picked = [pick("1")]
        try bulk.confirm([listed("1")])
        #expect(bulk.pending == [pick("1")])
        let gate = AsyncStream<Void>.makeStream()
        let running = Task {
            await bulk.archive { batch in
                var it = gate.stream.makeAsyncIterator()
                _ = await it.next()
                return BulkOutcome(archived: 0, failed: batch.count)
            }
        }
        for _ in 0 ..< 1000 where !bulk.working {
            await Task.yield()
        }
        try #require(bulk.working, "the batch is running")
        bulk.done()
        bulk.begin()
        #expect(bulk.selecting && bulk.picked == [pick("1")], "frozen while the batch runs")
        gate.continuation.yield()
        await running.value
        #expect(bulk.selecting && bulk.picked == [pick("1")], "a failed batch keeps its picks")
        bulk.done()
        #expect(!bulk.selecting)
    }
}
