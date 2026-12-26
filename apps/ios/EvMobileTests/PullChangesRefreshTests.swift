@testable import ev
import EvKit
import Foundation
import os
import Testing

/// Holds a parse of the named files until released.
private final class ParseGate: Sendable {
    private struct State {
        var held: Set<String> = []
        var waiting: [String: CheckedContinuation<Void, Never>] = [:]
    }

    private let state = OSAllocatedUnfairLock(initialState: State())

    func hold(_ path: String) {
        state.withLock { _ = $0.held.insert(path) }
    }

    func waiting(_ path: String) -> Bool {
        state.withLock { $0.waiting[path] != nil }
    }

    func release(_ path: String) {
        state.withLock { s -> CheckedContinuation<Void, Never>? in
            s.held.remove(path)
            return s.waiting.removeValue(forKey: path)
        }?.resume()
    }

    func pass(_ paths: [String]) async {
        guard let path = paths.first(where: { p in state.withLock { $0.held.contains(p) } }) else { return }
        await withCheckedContinuation { c in
            let now = state.withLock { s -> Bool in
                guard s.held.contains(path) else { return true }
                s.waiting[path] = c
                return false
            }
            if now {
                c.resume()
            }
        }
    }
}

/// True once `done` holds, false after five seconds.
/// Discussion reads by the order they are asked: each answer is fixed
/// when its read starts, then held until released, so a late answer is
/// the one that was read early.
private final class Discussions: Sendable {
    private struct State {
        var answers: [Int: Result<GitHub.Detail, EvError>] = [:]
        var calls = 0
        var held: Set<Int> = []
        var waiting: [Int: CheckedContinuation<Void, Never>] = [:]
    }

    private let state = OSAllocatedUnfairLock(initialState: State())

    func answer(_ n: Int, _ r: Result<GitHub.Detail, EvError>, held: Bool = false) {
        state.withLock {
            $0.answers[n] = r
            if held {
                $0.held.insert(n)
            }
        }
    }

    func waits(_ n: Int) -> Bool {
        state.withLock { $0.waiting[n] != nil }
    }

    /// Lets read `n` answer; again, or before it waits, does nothing more.
    func release(_ n: Int) {
        state.withLock { s -> CheckedContinuation<Void, Never>? in
            s.held.remove(n)
            return s.waiting.removeValue(forKey: n)
        }?.resume()
    }

    func read() async throws -> GitHub.Detail {
        let (n, answer) = state.withLock { s in
            defer { s.calls += 1 }
            return (s.calls, s.answers[s.calls])
        }
        await withCheckedContinuation { c in
            let now = state.withLock { s -> Bool in
                guard s.held.contains(n) else { return true }
                s.waiting[n] = c
                return false
            }
            if now {
                c.resume()
            }
        }
        guard let answer else { throw EvError(status: 404, code: "", message: "") }
        return try answer.get()
    }
}

extension PullChangesTests {
    /// After a stale-head refusal, Refresh Changes returns once the new
    /// page and its rows are in, while the discussion is still held. The
    /// held discussion lands later, and only a reply for the new pair
    /// places threads (#1838).
    @Test func aReviewRefreshDoesNotWaitForTheDiscussion() async throws {
        for latest in [true, false] {
            let server = Server()
            try server.answer(1, files(["a.swift"], head: "h1"))
            try server.discussion(pullChangesDetail(head: "h1", thread: 1))
            let model = model(server)
            await model.load()
            #expect(model.threads["a.swift"]?.isEmpty == false)

            try server.answer(1, files(["a.swift"], head: "h2", base: "b2"))
            server.holdDetail()
            defer { server.failDetail() }
            let returned = OSAllocatedUnfairLock<String??>(initialState: nil)
            let refresh = Task {
                let head = await model.refreshReviewHead()
                returned.withLock { $0 = .some(head) }
            }
            #expect(
                await pullChangesEventually { returned.withLock { $0 } != nil },
                "the review refresh waited for the discussion"
            )
            #expect(returned.withLock { $0 } == .some("h2"), "the review refresh lost the new page")
            #expect(!model.refreshing && model.rows["a.swift"] != nil)
            #expect(model.threads.isEmpty, "no h1 threads under h2 rows")
            #expect(await pullChangesEventually { server.detailWaits() }, "the discussion was not still held")

            try server.discussion(latest ? pullChangesDetail(head: "h2", base: "b2", thread: 1) : pullChangesDetail(
                head: "h1",
                thread: 1
            ))
            server.releaseDetail()
            await refresh.value
            if latest {
                #expect(await pullChangesEventually { model.threads["a.swift"]?.isEmpty == false })
            } else {
                #expect(await pullChangesEventually { model.threadsHidden == .moved })
                #expect(model.threads.isEmpty)
            }
            #expect(model.first?.headSha == "h2")
        }
    }

    /// The pull request's own pair, read before the discussion, is not
    /// evidence the server checked it: an older server's threads are not
    /// placed, and the page says where they are.
    @Test func anUncheckedDiscussionIsNotPlaced() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1"))
        try server.discussion(pullChangesDetail(head: "h1", checked: false))
        let model = model(server)
        await model.load()
        #expect(model.threads.isEmpty && model.threadsHidden == .unchecked)
    }

    /// A reload at the new pair recovers the discussion after a conflict.
    @Test func aDiscussionConflictAsksForAReload() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1"))
        server.refuseDetail(status: 409)
        let model = model(server)
        await model.load()
        #expect(model.threads.isEmpty && model.threadsHidden == .moved && model.files.count == 1)

        // the person reloads; the pair held this time.
        server.refuseDetail(status: nil)
        try server.discussion(pullChangesDetail(head: "h1"))
        await model.load()
        #expect(model.threads["a.swift"]?.isEmpty == false && model.threadsHidden == nil)
    }

    @Test func anOlderPreparedThreadIndexDoesNotReplaceANewerReply() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1"))
        let older = try pullChangesDetail(head: "h1", thread: 1)
        let reads = Discussions()
        reads.answer(0, .success(older))
        try reads.answer(1, .success(pullChangesDetail(head: "h1", thread: 1, more: [2])))
        let projection = Discussions()
        projection.answer(0, .success(older), held: true)
        let model = PullChangesModel(
            page: { try await server.page($0) },
            detail: { try await reads.read() },
            prepareThreads: { threads in
                if threads.count == 1 {
                    _ = try? await projection.read()
                }
                return await PullChangesModel.index(threads)
            }
        )
        let load = Task { await model.load() }
        defer { projection.release(0) }
        try #require(await pullChangesEventually { projection.waits(0) })
        await model.reloadThreads()
        let newest = PullChangesModel.Place(side: "RIGHT", line: 2)
        #expect(model.threads["a.swift"]?[newest] != nil)
        projection.release(0)
        await load.value
        #expect(model.threads["a.swift"]?[newest] != nil)
    }

    /// Keep the latest threads across an older conflict or a transient failure.
    @Test func anOlderConflictDoesNotHideANewerIndex() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1"))
        let reads = Discussions()
        reads.answer(0, .failure(EvError(status: 409, code: "conflict", message: "moved")), held: true)
        try reads.answer(1, .success(pullChangesDetail(head: "h1", thread: 1)))
        reads.answer(2, .failure(EvError(status: 502, code: "", message: "")))
        let model = PullChangesModel(page: { try await server.page($0) }, detail: { try await reads.read() })
        let load = Task { await model.load() }
        defer { reads.release(0) }
        #expect(await pullChangesEventually { reads.waits(0) && model.first?.headSha == "h1" })
        await model.reloadThreads()
        reads.release(0)
        await load.value
        #expect(!model.threads.isEmpty && model.threadsHidden == nil)
        await model.reloadThreads()
        #expect(!model.threads.isEmpty && model.threadsHidden == nil)
    }

    /// A refresh that shows another pair while a read after a comment is
    /// on its way: that read was for the old pair and changes nothing.
    @Test func aReloadForAnOldPairChangesNothing() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1"))
        let reads = Discussions()
        try reads.answer(0, .success(pullChangesDetail(head: "h1", thread: 1)))
        try reads.answer(1, .success(pullChangesDetail(head: "h1", thread: 1, more: [2])), held: true)
        try reads.answer(2, .success(pullChangesDetail(head: "h2", thread: 3)))
        let model = PullChangesModel(page: { try await server.page($0) }, detail: { try await reads.read() })
        await model.load()
        let reload = Task { await model.reloadThreads() }
        defer { reads.release(1) }
        #expect(await pullChangesEventually { reads.waits(1) })
        try server.answer(1, files(["a.swift"], head: "h2"))
        await model.load()
        reads.release(1)
        await reload.value
        #expect(model.first?.headSha == "h2")
        #expect(model.threads["a.swift"].map { Array($0.keys) } == [.init(side: "RIGHT", line: 3)])
    }

    /// A reload sent after a refresh began, while the old pair is still
    /// on screen, is for that old pair: whether it answers before or
    /// after the new pair shows, the refresh's own discussion still
    /// places the new pair's threads.
    @Test(arguments: [true, false])
    func aReloadDuringARefreshKeepsTheNewPairsThreads(answersFirst: Bool) async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1"))
        let reads = Discussions()
        try reads.answer(0, .success(pullChangesDetail(head: "h1", thread: 1)))
        try reads.answer(1, .success(pullChangesDetail(head: "h2", thread: 3)), held: true)
        try reads.answer(2, .success(pullChangesDetail(head: "h1", thread: 1, more: [2])), held: true)
        let model = PullChangesModel(page: { try await server.page($0) }, detail: { try await reads.read() })
        await model.load()

        try server.answer(1, files(["a.swift"], head: "h2"))
        server.hold(1)
        let refresh = Task { await model.load() }
        defer {
            server.release(1)
            reads.release(1)
            reads.release(2)
        }
        #expect(await pullChangesEventually { server.waits(1) && reads.waits(1) })
        let reload = Task { await model.reloadThreads() }
        #expect(await pullChangesEventually { reads.waits(2) })
        if answersFirst {
            reads.release(2)
            await reload.value
        }
        server.release(1)
        #expect(await pullChangesEventually { model.first?.headSha == "h2" })
        reads.release(1)
        await refresh.value
        reads.release(2)
        await reload.value
        #expect(model.threads["a.swift"].map { Array($0.keys) } == [.init(side: "RIGHT", line: 3)])
        #expect(model.threadsHidden == nil)
    }

    /// A next page asked for while a refresh's first page is on its way
    /// is the old snapshot's: the refresh commits a new pair, and the old
    /// page, answered last, is neither appended nor parsed (#1498).
    @Test func aPageAskedDuringARefreshIsNotAppendedToTheNewPair() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1", next: 2))
        try server.discussion(pullChangesDetail(head: "h1"))
        let model = model(server)
        await model.load()
        #expect(model.next == 2)

        try server.answer(2, files(["a2.swift"], head: "h1"))
        server.hold(2)
        try server.answer(1, files(["b.swift"], head: "h2", base: "b2", next: 2))
        try server.discussion(pullChangesDetail(head: "h2", base: "b2"))
        server.hold(1)
        let refresh = Task { await model.load() }
        #expect(await pullChangesEventually { server.waits(1) })
        let old = Task { await model.more() }
        for _ in 0 ..< 200 {
            await Task.yield()
        }
        server.release(1)
        await refresh.value
        server.release(2)
        await old.value
        #expect(model.files.map(\.path) == ["b.swift"], "an old page was appended to the new pair")
        #expect(model.next == 2 && !model.stale)
        #expect(model.rows["a2.swift"] == nil)
    }

    /// Control: a refresh that fails keeps the files and their next page.
    @Test func aFailedRefreshGivesTheNextPageBack() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1", next: 2))
        try server.answer(2, files(["a2.swift"], head: "h1"))
        try server.discussion(pullChangesDetail(head: "h1"))
        let model = model(server)
        await model.load()
        server.refuse(1, status: 502)
        await model.load()
        #expect(!model.refreshing && model.next == 2)
        await model.more()
        #expect(model.files.map(\.path) == ["a.swift", "a2.swift"])
    }

    /// A's first page is committed and its patches are still parsing; a
    /// refresh B fails meanwhile. A is still what is shown, so its rows
    /// come. Had B succeeded, A's parse would publish nothing (#1498).
    @Test(arguments: [false, true])
    func aFirstPagesRowsBelongToItsSnapshot(refreshSucceeds: Bool) async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1"))
        try server.discussion(pullChangesDetail(head: "h1"))
        let gate = ParseGate()
        let model = PullChangesModel(
            page: { try await server.page($0) },
            detail: { try await server.read() },
            prepare: { files in
                await gate.pass(files.map(\.path))
                return files.compactMap { file in file.patch.map { (file.id, Diff.rows($0)) } }
            }
        )
        gate.hold("a.swift")
        let first = Task { await model.load() }
        #expect(await pullChangesEventually { gate.waiting("a.swift") })
        if refreshSucceeds {
            try server.answer(1, files(["b.swift"], head: "h2", base: "b2"))
            try server.discussion(pullChangesDetail(head: "h2", base: "b2"))
        } else {
            server.refuse(1, status: 502)
        }
        await model.load()
        gate.release("a.swift")
        await first.value
        if refreshSucceeds {
            #expect(model.files.map(\.path) == ["b.swift"])
            #expect(model.rows["a.swift"] == nil, "A's parse published under B")
        } else {
            #expect(model.files.map(\.path) == ["a.swift"])
            #expect(model.rows["a.swift"] != nil, "A's rows were dropped though A is shown")
        }
        #expect(!model.refreshing)
    }

    private func gated(_ server: Server, _ gate: PrepareGate) -> PullChangesModel {
        PullChangesModel(
            page: { try await server.page($0) },
            detail: { try await server.read() },
            prepare: { files in
                await gate.pass()
                return files.compactMap { file in file.patch.map { (file.id, Diff.rows($0)) } }
            }
        )
    }

    /// One path across three revisions (#1905). A is read and a line on
    /// it chosen. B's first page, at another head, waits for its parse:
    /// A's rows stay readable, but no line of A takes a comment now that
    /// another pair is known. C's page arrives: B's parse is asked to
    /// stop, C commits its files and rows together, and B, finishing
    /// late as a parse that ignores cancellation would, replaces nothing.
    @Test func aRefreshKeepsTheReadableDiffUntilTheNextIsPrepared() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1"))
        try server.discussion(pullChangesDetail(head: "h1"))
        let gate = PrepareGate()
        let model = gated(server, gate)
        await model.load()
        let rowsA = try #require(model.rows["a.swift"])
        let line = try #require(rowsA.first { $0.kind == .added })
        let anchorA = try #require(model.anchor(for: line, path: "a.swift"))

        try server.answer(1, files(["a.swift"], head: "h2"))
        try server.discussion(pullChangesDetail(head: "h2"))
        gate.hold(2)
        let refreshB = Task { await model.load() }
        #expect(await pullChangesEventually { gate.waiting(2) })
        #expect(model.files.map(\.path) == ["a.swift"])
        #expect(model.rows["a.swift"] != nil, "A's rows were cleared before B's were ready")
        #expect(model.first?.headSha == "h1")
        #expect(model.anchor(for: line, path: "a.swift") == nil, "a line of A takes a comment after B is known")
        #expect(!model.holds(anchorA))

        try server.answer(1, files(["a.swift"], head: "h3"))
        try server.discussion(pullChangesDetail(head: "h3"))
        await model.load()
        #expect(gate.cancelled(2), "B's parse was not asked to stop")
        #expect(model.first?.headSha == "h3")
        #expect(model.rows["a.swift"] != nil)
        #expect(model.anchor(for: line, path: "a.swift")?.commit == "h3")

        gate.release(2)
        await refreshB.value
        #expect(model.first?.headSha == "h3", "B's late parse replaced C")
        #expect(model.anchor(for: line, path: "a.swift")?.commit == "h3")
    }

    /// The negative control: B discloses another pair and waits for its
    /// parse, then C fails. A stays readable, and its lines still take no
    /// comment: the newest read failing is no proof A is current. B, once
    /// prepared, commits and restores line comments at its own pair.
    @Test func aFailedRefreshAfterAnotherPairKeepsWritesOff() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1"))
        try server.discussion(pullChangesDetail(head: "h1"))
        let gate = PrepareGate()
        let model = gated(server, gate)
        await model.load()
        let line = try #require(model.rows["a.swift"]?.first { $0.kind == .added })

        try server.answer(1, files(["a.swift"], head: "h2"))
        try server.discussion(pullChangesDetail(head: "h2"))
        gate.hold(2)
        let refreshB = Task { await model.load() }
        #expect(await pullChangesEventually { gate.waiting(2) })
        server.refuse(1, status: 502)
        await model.load()
        #expect(model.first?.headSha == "h1")
        #expect(model.rows["a.swift"] != nil)
        #expect(model.anchor(for: line, path: "a.swift") == nil)

        gate.release(2)
        await refreshB.value
        #expect(model.first?.headSha == "h2")
        #expect(model.anchor(for: line, path: "a.swift")?.commit == "h2")
        // and B's own discussion, read at h2, is placed under its lines:
        // the failed refresh after it is no newer pair.
        #expect(await pullChangesEventually { model.threads["a.swift"] != nil }, "B's threads were never placed")
        #expect(model.threadsHidden == nil)
    }

    /// A first page refused with 409 says the pair on screen is gone
    /// (#1905): A stays readable, its lines take no comment, and A's
    /// held page 2, answered after, is neither parsed nor appended. A
    /// 502 after that keeps it stale; a page of the new pair, committed,
    /// clears it.
    @Test func aFirstPageConflictMakesTheDiffReadOnly() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1", next: 2))
        try server.answer(2, files(["a2.swift"], head: "h1"))
        try server.discussion(pullChangesDetail(head: "h1"))
        let model = model(server)
        await model.load()
        let line = try #require(model.rows["a.swift"]?.first { $0.kind == .added })

        server.hold(2)
        let page2 = Task { await model.more() }
        #expect(await pullChangesEventually { server.waits(2) })
        server.refuse(1, status: 409)
        await model.load()
        #expect(model.stale)
        #expect(model.rows["a.swift"] != nil && model.first?.headSha == "h1")
        #expect(model.anchor(for: line, path: "a.swift") == nil)
        #expect(model.pageTicket == nil)
        server.release(2)
        await page2.value
        #expect(model.files.map(\.path) == ["a.swift"], "a page of the retired pair was appended")
        #expect(model.rows["a2.swift"] == nil)

        server.refuse(1, status: 502)
        await model.load()
        #expect(model.stale, "a transient failure cleared the conflict")

        try server.answer(1, files(["b.swift"], head: "h2"))
        try server.discussion(pullChangesDetail(head: "h2"))
        await model.load()
        #expect(!model.stale && model.first?.headSha == "h2")
    }

    /// The reviewer's sequence (#1905): A shows, B's parse is held, then
    /// a newer refresh's first page is refused with 409. B is retired:
    /// released late, it commits nothing, A stays readable and its lines
    /// take no comment, before and after B's release. The same schedule
    /// with a 502 is `aFailedRefreshAfterAnotherPairKeepsWritesOff`.
    @Test func aConflictWhileAPageIsPreparedRetiresIt() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1"))
        try server.discussion(pullChangesDetail(head: "h1"))
        let gate = PrepareGate()
        let model = gated(server, gate)
        await model.load()
        let line = try #require(model.rows["a.swift"]?.first { $0.kind == .added })

        try server.answer(1, files(["a.swift"], head: "h2"))
        try server.discussion(pullChangesDetail(head: "h2"))
        gate.hold(2)
        let refreshB = Task { await model.load() }
        #expect(await pullChangesEventually { gate.waiting(2) })
        server.refuse(1, status: 409)
        await model.load()
        #expect(model.stale && model.anchor(for: line, path: "a.swift") == nil, "writes on while B is held")
        gate.release(2)
        await refreshB.value

        #expect(model.first?.headSha == "h1", "B committed after the newer read was refused")
        #expect(model.stale)
        #expect(model.rows["a.swift"] != nil)
        #expect(model.anchor(for: line, path: "a.swift") == nil)
    }

    /// The control: a 502 alone on a fresh A is no proof the pair moved.
    @Test func aTransientFirstPageFailureIsNotStale() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1"))
        try server.discussion(pullChangesDetail(head: "h1"))
        let model = model(server)
        await model.load()
        server.refuse(1, status: 502)
        await model.load()
        #expect(!model.stale)
        let line = try #require(model.rows["a.swift"]?.first { $0.kind == .added })
        #expect(model.anchor(for: line, path: "a.swift") != nil)
    }
}

/// Holds the n-th parse, counted from 1, until released, and records
/// which were asked to stop. A held parse ignores that ask, as a parse
/// that checks for it too late would.
private final class PrepareGate: Sendable {
    private struct State {
        var calls = 0
        var held: Set<Int> = []
        var waiting: [Int: CheckedContinuation<Void, Never>] = [:]
        var cancelled: Set<Int> = []
    }

    private let state = OSAllocatedUnfairLock(initialState: State())

    func hold(_ n: Int) {
        state.withLock { _ = $0.held.insert(n) }
    }

    func waiting(_ n: Int) -> Bool {
        state.withLock { $0.waiting[n] != nil }
    }

    func cancelled(_ n: Int) -> Bool {
        state.withLock { $0.cancelled.contains(n) }
    }

    func release(_ n: Int) {
        state.withLock { s -> CheckedContinuation<Void, Never>? in
            s.held.remove(n)
            return s.waiting.removeValue(forKey: n)
        }?.resume()
    }

    func pass() async {
        let n = state.withLock { s in
            s.calls += 1
            return s.calls
        }
        await withTaskCancellationHandler {
            await withCheckedContinuation { c in
                let now = state.withLock { s -> Bool in
                    guard s.held.contains(n) else { return true }
                    s.waiting[n] = c
                    return false
                }
                if now {
                    c.resume()
                }
            }
        } onCancel: {
            state.withLock { _ = $0.cancelled.insert(n) }
        }
    }
}
