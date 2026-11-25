@testable import ev
import EvKit
import Foundation
import Testing

@MainActor
private final class Sent {
    var ids: [String] = []
}

/// Archiving several sessions at once (#1484): each as the life picked,
/// only while idle, only on machines that guard an archive by both its
/// turn and its life, said once for all.
@MainActor
struct BulkArchiveTests {
    let guarded = URL(string: "http://guarded.test:7448")!
    let legacy = URL(string: "http://legacy.test:7448")!
    static let both = [EvClient.archiveTurnGuard, EvClient.archiveIncarnationGuard]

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

    func info(_ capabilities: [String]) throws -> ServerInfo {
        let listed = capabilities.map { "\"\($0)\"" }.joined(separator: ",")
        let json = #"{"api":\#(evAPIVersion),"build":"b","name":"m","capabilities":[\#(listed)]}"#
        return try JSONDecoder().decode(ServerInfo.self, from: Data(json.utf8))
    }

    /// A server, its rows, and what its machine says it can do.
    struct Machine {
        let url: URL
        let rows: [SessionInfo]
        let capabilities: [String]

        init(_ url: URL, _ rows: [SessionInfo], _ capabilities: [String]) {
            (self.url, self.rows, self.capabilities) = (url, rows, capabilities)
        }
    }

    /// A list with the rows of each server, as that server's machine
    /// tells its capabilities.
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
                sessions: machine.rows, info: info(machine.capabilities), projects: ["p": "App"], tag: "t"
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
        let model = try await model([Machine(guarded, rows, Self.both)])
        let sent = Sent()
        let outcome = await model.archive(picked: [pick("1"), pick("2"), pick("3"), pick("4")]) { s in
            sent.ids.append(s.id)
            return .done
        }
        #expect(Set(sent.ids) == ["1", "2"], "only the idle rows of the lives picked")
        #expect(outcome == BulkOutcome(archived: 2, changed: 1, replaced: 1))
        #expect(model.failure == "2 archived · 1 became active · 1 replaced")
    }

    /// Only a machine that guards both the turn and the life gets writes:
    /// a legacy machine's picks are never sent, nor a pick with no life,
    /// in a selection that mixes them.
    @Test func onlyGuardedMachinesAreWrittenTo() async throws {
        let model = try await model([
            Machine(guarded, [row("1", "idle"), row("2", "idle", life: "")], Self.both),
            Machine(legacy, [row("3", "idle"), row("4", "idle")], [EvClient.archiveTurnGuard]),
        ])
        let sent = Sent()
        let outcome = await model.archive(
            picked: [pick("1"), pick("2", ""), pick("3", on: legacy), pick("4", on: legacy)]
        ) { s in
            sent.ids.append(s.id)
            return .done
        }
        #expect(sent.ids == ["1"], "no write for the legacy machine or a pick with no life")
        #expect(outcome == BulkOutcome(archived: 1, unsupported: 3))
    }

    /// A turn that started between the read and the archive is refused by
    /// the guarded server, under its lock: counted as changed, not closed.
    @Test func aTurnStartedAfterTheReadIsNotClosed() async throws {
        let model = try await model([Machine(guarded, [row("1", "idle"), row("2", "idle")], Self.both)])
        let outcome = await model.archive(picked: [pick("1"), pick("2")]) { s in
            s.id == "1" ? .turnMoved : .done
        }
        #expect(outcome == BulkOutcome(archived: 1, changed: 1))
    }

    /// A poll during the batch learns that a machine lost a guard: its
    /// rows not yet sent are not sent at all, rather than archived by the
    /// single-row fallback that leaves the missing guard out.
    @Test func aMachineThatLosesAGuardMidBatchGetsNoMoreWrites() async throws {
        let rows = try [row("1", "idle"), row("2", "idle")]
        let lists = Lists()
        let model = try await model([Machine(guarded, rows, Self.both)], lists: lists)
        let gate = AsyncStream<Void>.makeStream()
        let sent = Sent()
        let batch = Task {
            await model.archive(picked: [pick("1"), pick("2")], together: 1) { s in
                sent.ids.append(s.id)
                var it = gate.stream.makeAsyncIterator()
                _ = await it.next()
                return .done
            }
        }
        for _ in 0 ..< 1000 where sent.ids.isEmpty {
            await Task.yield()
        }
        try #require(sent.ids.count == 1, "the first chunk is out")
        try await poll(model, lists, [Machine(guarded, rows, [EvClient.archiveTurnGuard])])
        #expect(!model.guardsBoth(guarded), "the machine now lacks the life guard")
        // two, so a later row sent by mistake cannot hang the test.
        gate.continuation.yield()
        gate.continuation.yield()
        let outcome = await batch.value
        #expect(sent.ids.count == 1, "no write for the later row")
        #expect(outcome.archived == 1 && outcome.unsupported == 1)
    }

    /// A row closed with a cleanup problem counts as archived, is not to
    /// be archived again, and its warning is still said for the batch.
    @Test func aCleanupWarningIsSaidNotRetried() async throws {
        let model = try await model([Machine(guarded, (1 ... 4).map { try row(String($0), "idle") }, Self.both)])
        let outcome = await model.archive(picked: [pick("1"), pick("2"), pick("3"), pick("4")]) {
            $0.id == "4" ? .doneWith(problem: "worktree left behind") : .done
        }
        #expect(outcome == BulkOutcome(archived: 4, warned: 1))
        #expect(outcome.settled, "all closed: nothing to retry")
        #expect(model.failure == "4 archived · 1 cleanup warning")
    }

    /// Every answer of the single-row archive is counted once.
    @Test func everyAnswerIsCounted() async throws {
        let model = try await model([Machine(guarded, (1 ... 4).map { try row(String($0), "idle") }, Self.both)])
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
