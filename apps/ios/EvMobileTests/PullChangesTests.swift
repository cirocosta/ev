@testable import ev
import EvKit
import Foundation
import os
import Testing

private let decoder: JSONDecoder = {
    let d = JSONDecoder()
    d.keyDecodingStrategy = .convertFromSnakeCase
    return d
}()

func files(_ paths: [String], head: String, base: String = "b1", next: Int? = nil) throws -> GitHub.PullFiles {
    let items = paths.map { path -> [String: Any] in
        [
            "path": path,
            "status": "modified",
            "additions": 1,
            "deletions": 0,
            "patch": "@@ -1 +1 @@\n-a\n+b",
            "patch_state": "available",
        ]
    }
    let json: [String: Any] = [
        "items": items, "next": next as Any, "changed_files": paths.count, "additions": paths.count,
        "deletions": 0, "head_sha": head, "base_sha": base,
    ]
    return try decoder.decode(GitHub.PullFiles.self, from: JSONSerialization.data(withJSONObject: json))
}

/// A discussion the server checked at `head` and `base`; `checked: false`
/// is an older server's, which says only the pull request's own pair.
private func detail(
    head: String, base: String = "b1", thread line: Int = 1, more: [Int] = [], checked: Bool = true
) throws -> GitHub.Detail {
    var json: [String: Any] = [
        "repository": "o/r", "viewer": ["login": "me", "permission": "write"], "complete": true, "comments": [],
        "item": [
            "id": 1,
            "number": 3,
            "kind": "pull",
            "title": "t",
            "state": "open",
            "head": ["sha": head],
            "base": ["sha": base],
        ],
        "threads": ([line] + more).enumerated().map { i, line in
            ["id": 9 + i, "path": "a.swift", "side": "RIGHT", "line": line, "outdated": false, "comments": []]
        },
    ]
    if checked {
        json["head_sha"] = head
        json["base_sha"] = base
    }
    return try decoder.decode(GitHub.Detail.self, from: JSONSerialization.data(withJSONObject: json))
}

/// Answers by page number; a held page waits until released. Shared
/// with `LineAnchorTests`.
final class Server: Sendable {
    private struct State {
        var pages: [Int: Result<GitHub.PullFiles, EvError>] = [:]
        var detail: GitHub.Detail?
        var detailRefusal: EvError?
        var held: Set<Int> = []
        var waiting: [Int: CheckedContinuation<Void, Never>] = [:]
        var detailHeld = false
        var detailWaiter: CheckedContinuation<Void, Never>?
    }

    private let state = OSAllocatedUnfairLock(initialState: State())

    func answer(_ n: Int, _ page: GitHub.PullFiles) {
        state.withLock { $0.pages[n] = .success(page) }
    }

    func refuse(_ n: Int, status: Int) {
        state.withLock { $0.pages[n] = .failure(EvError(status: status, code: "conflict", message: "changed")) }
    }

    func discussion(_ d: GitHub.Detail?) {
        state.withLock { $0.detail = d }
    }

    /// The detail is refused with `status`; nil answers it again.
    func refuseDetail(status: Int?) {
        state.withLock { $0.detailRefusal = status.map { EvError(status: $0, code: "conflict", message: "changed") } }
    }

    func holdDetail() {
        state.withLock { $0.detailHeld = true }
    }

    func failDetail() {
        let waiter = state.withLock { s -> CheckedContinuation<Void, Never>? in
            s.detailHeld = false
            s.detail = nil
            defer { s.detailWaiter = nil }
            return s.detailWaiter
        }
        waiter?.resume()
    }

    /// Lets a held detail read answer with the current discussion.
    func releaseDetail() {
        state.withLock { s -> CheckedContinuation<Void, Never>? in
            s.detailHeld = false
            defer { s.detailWaiter = nil }
            return s.detailWaiter
        }?.resume()
    }

    func detailWaits() -> Bool {
        state.withLock { $0.detailWaiter != nil }
    }

    func hold(_ n: Int) {
        state.withLock { _ = $0.held.insert(n) }
    }

    func release(_ n: Int) {
        state.withLock { s -> CheckedContinuation<Void, Never>? in
            s.held.remove(n)
            return s.waiting.removeValue(forKey: n)
        }?.resume()
    }

    func waits(_ n: Int) -> Bool {
        state.withLock { $0.waiting[n] != nil }
    }

    func page(_ n: Int) async throws -> GitHub.PullFiles {
        if state.withLock({ $0.held.contains(n) }) {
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
        }
        guard let answer = state.withLock({ $0.pages[n] }) else { throw EvError(status: 404, code: "", message: "") }
        return try answer.get()
    }

    func read() async throws -> GitHub.Detail {
        if state.withLock({ $0.detailHeld }) {
            await withCheckedContinuation { c in
                let now = state.withLock { s -> Bool in
                    guard s.detailHeld else { return true }
                    s.detailWaiter = c
                    return false
                }
                if now {
                    c.resume()
                }
            }
        }
        if let refusal = state.withLock({ $0.detailRefusal }) {
            throw refusal
        }
        guard let d = state.withLock({ $0.detail }) else { throw EvError(status: 404, code: "", message: "") }
        return d
    }
}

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

@MainActor
private func eventually(_ done: () -> Bool) async -> Bool {
    let deadline = ContinuousClock.now + .seconds(5)
    while !done(), ContinuousClock.now < deadline {
        try? await Task.sleep(for: .milliseconds(1))
    }
    return done()
}

@MainActor
struct PullChangesTests {
    private func model(_ server: Server) -> PullChangesModel {
        PullChangesModel(page: { try await server.page($0) }, detail: { try await server.read() })
    }

    @Test func sharedOpenKeepsTheFirstPageAndAStaleNextPageRevokesPlacement() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1", next: 2))
        try server.answer(2, files(["b.swift"], head: "h2"))
        let shared = PullDiscussion(fetch: { try detail(head: "h1") }, isOwner: { true })
        let model = model(server)
        model.shared = shared
        await model.open()
        #expect(model.loaded)
        let placement = try #require(model.placementTicket)
        let receipt = shared.receipt
        await model.open()
        #expect(model.placementTicket == placement)
        #expect(shared.receipt == receipt)
        await model.more()
        #expect(model.stale)
        #expect(model.placementTicket == nil)
        #expect(model.files.map(\.path) == ["a.swift"])
        #expect(model.threads["a.swift"]?.values.flatMap(\.self).map(\.id) == [9])
        #expect(shared.eligibleRevision == receipt)
    }

    /// Review of #1941: a page loaded and placed, then a refresh whose
    /// first page fails with a 502. The page shown is still the one
    /// placed, so its placement actions come back once the refresh ends.
    @Test func aFailedRefreshKeepsTheShownPagesPlacement() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1"))
        let shared = PullDiscussion(fetch: { try detail(head: "h1") }, isOwner: { true })
        let model = model(server)
        model.shared = shared
        await model.open()
        let placement = try #require(model.structuralPlacementTicket)
        server.refuse(1, status: 502)
        await model.load(refreshDiscussion: false)
        #expect(!model.refreshing && !model.stale)
        #expect(model.structuralPlacementTicket == placement, "placement never came back after a failed refresh")
    }

    /// [dot]'s case on #1941: A is placed; B's first page is held before
    /// it arrives; C fails with a 502. The page shown is still A, so A's
    /// ticket comes back, and stays when B's page, older than C, lands
    /// and is dropped.
    @Test func aFailedRefreshBehindAHeldOneKeepsTheShownPagesPlacement() async throws {
        let calls = OSAllocatedUnfairLock(initialState: 0)
        let (held, release) = AsyncStream<Void>.makeStream()
        let model = PullChangesModel(
            page: { _ in
                let n = calls.withLock { n in
                    n += 1
                    return n
                }
                if n == 2 {
                    for await _ in held {
                        break
                    }
                    return try files(["a.swift"], head: "h1")
                }
                if n == 3 {
                    throw EvError(status: 502, code: "", message: "bad gateway")
                }
                return try files(["a.swift"], head: "h1")
            },
            detail: { try detail(head: "h1") }
        )
        model.shared = PullDiscussion(fetch: { try detail(head: "h1") }, isOwner: { true })
        await model.open()
        let placement = try #require(model.structuralPlacementTicket)

        let refreshB = Task { await model.load(refreshDiscussion: false) }
        #expect(await eventually { calls.withLock(\.self) == 2 })
        await model.load(refreshDiscussion: false) // C, refused
        #expect(model.structuralPlacementTicket == placement, "A's placement went with C's failure")
        release.yield()
        await refreshB.value
        #expect(model.structuralPlacementTicket == placement, "A's placement went after B was dropped")
    }

    @Test func explicitReloadRetriesDiscussionAndRecoversAtTheNewPair() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h2"))
        var reads = 0
        let shared = PullDiscussion(fetch: {
            reads += 1
            if reads == 2 {
                throw EvError(status: 503, code: "unavailable", message: "retry")
            }
            return try detail(head: reads == 1 ? "h1" : "h2")
        }, isOwner: { true })
        let model = model(server)
        model.shared = shared
        await model.open()
        #expect(model.threadsHidden == .moved)
        await model.load()
        #expect(model.loaded && model.placementTicket == nil)
        #expect(model.files.map(\.path) == ["a.swift"])
        await model.load()
        #expect(reads == 3)
        #expect(model.placementTicket != nil)
        #expect(model.threadsHidden == nil)
    }

    @Test func aHeldPageKeepsItsLoadingRowAlive() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1", next: 2))
        try server.answer(2, files(["b.swift"], head: "h1"))
        let model = model(server)
        await model.load()
        server.hold(2)
        let loading = Task { await model.more() }
        #expect(await eventually { server.waits(2) })
        #expect(model.next == 2)
        #expect(model.files.map(\.path) == ["a.swift"])
        server.release(2)
        await loading.value
        #expect(model.files.map(\.path) == ["a.swift", "b.swift"])
        #expect(model.next == nil)
    }

    @Test func aFailedRefreshLeavesTheOriginalPageRequestInFlight() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1", next: 2))
        try server.answer(2, files(["b.swift"], head: "h1"))
        let model = model(server)
        await model.load()
        server.hold(2)
        let loading = Task { await model.more() }
        #expect(await eventually { server.waits(2) })

        server.refuse(1, status: 502)
        await model.load()
        #expect(!model.refreshing && model.next == 2)
        let ticket = try #require(model.pageTicket)
        await model.more(ticket)
        server.release(2)
        await loading.value
        #expect(model.files.map(\.path) == ["a.swift", "b.swift"])
        #expect(model.next == nil)
    }

    @Test func anOldFooterCannotStartPagingFromARepinnedFirstPage() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1", next: 2))
        try server.answer(2, files(["c.swift"], head: "h1"))
        let model = model(server)
        await model.load()
        let old = try #require(model.pageTicket)

        try server.answer(1, files(["b.swift"], head: "h1", next: 2))
        await model.load()
        let current = try #require(model.pageTicket)
        #expect(old != current)
        await model.more(old)
        #expect(model.files.map(\.path) == ["b.swift"])

        await model.more(current)
        #expect(model.files.map(\.path) == ["b.swift", "c.swift"])
        #expect(model.next == nil)
    }

    @Test func aFailedPageWaitsForRetryAndKeepsTheLoadedFiles() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1", next: 2))
        server.refuse(2, status: 503)
        let model = model(server)
        await model.load()
        await model.more()
        #expect(model.nextPageFailed && model.next == 2)
        #expect(model.files.map(\.path) == ["a.swift"])

        try server.answer(2, files(["b.swift"], head: "h1", next: 3))
        await model.more()
        #expect(model.files.map(\.path) == ["a.swift"])

        model.retryNextPage()
        #expect(await eventually { !model.nextPageFailed && model.next == 3 })
        #expect(model.files.map(\.path) == ["a.swift", "b.swift"])
        try server.answer(3, files(["c.swift"], head: "h1"))
        await model.more()
        #expect(model.files.map(\.path) == ["a.swift", "b.swift", "c.swift"])
        #expect(model.next == nil)
    }

    @Test func aLaterPageAtAnotherHeadIsNotAppended() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1", next: 2))
        try server.answer(2, files(["b.swift"], head: "h2"))
        try server.discussion(detail(head: "h1"))
        let model = model(server)
        await model.load()
        await model.more()
        #expect(model.files.map(\.path) == ["a.swift"] && model.stale)
    }

    @Test func aBaseChangeOnALaterPageIsStaleToo() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1", next: 2))
        try server.answer(2, files(["b.swift"], head: "h1", base: "b2"))
        let model = model(server)
        await model.load()
        await model.more()
        #expect(model.files.count == 1 && model.stale)
    }

    @Test func aConflictOnALaterPageIsStale() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1", next: 2))
        server.refuse(2, status: 409)
        let model = model(server)
        await model.load()
        await model.more()
        #expect(model.stale && model.next == nil)
    }

    @Test func threadsArePlacedOnlyAtTheSamePair() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1"))
        try server.discussion(detail(head: "h1", thread: 1))
        let model = model(server)
        await model.load()
        #expect(model.threads["a.swift"]?[.init(side: "RIGHT", line: 1)]?.count == 1 && model.threadsHidden == nil)

        try server.discussion(detail(head: "h2", thread: 1))
        await model.reloadThreads()
        #expect(model.threads.isEmpty && model.threadsHidden == .moved)
    }

    @Test func aRefreshDropsAnOldGenerationsPage() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1", next: 2))
        try server.answer(2, files(["old.swift"], head: "h1"))
        let model = model(server)
        await model.load()
        server.hold(2)
        let old = Task { await model.more() }
        while !server.waits(2) {
            await Task.yield()
        }
        try server.answer(1, files(["new.swift"], head: "h3"))
        await model.load()
        server.release(2)
        await old.value
        #expect(model.files.map(\.path) == ["new.swift"] && model.first?.headSha == "h3")
    }

    @Test func aLineCommentsDraftNamesItsBase() throws {
        let server = try #require(URL(string: "http://a.test:7448"))
        let repo = GitHub.Repository(owner: "o", name: "r")
        func target(base: String) -> GitHub.DraftTarget {
            GitHub.DraftTarget(
                server: server, repository: repo, purpose: "line-comment", kind: .pull, number: 3,
                anchor: GitHub.Anchor(path: "a.swift", side: "LEFT", line: 4, commit: "h1", base: base)
            )
        }
        #expect(target(base: "b1") == target(base: "b1"), "the same pair reopens the draft")
        #expect(target(base: "b1") != target(base: "b2"), "a base-only change does not")
    }

    @Test func outdatedThreadsAreNotPlaced() async throws {
        let json = #"[{"id":1,"path":"a","side":"RIGHT","line":2,"outdated":true,"comments":[]}]"#
        let threads = try decoder.decode([GitHub.Thread].self, from: Data(json.utf8))
        #expect(await PullChangesModel.index(threads).isEmpty)
    }

    /// Threads placed for one pair do not survive a load of another: not
    /// while the new discussion is held, and not after it fails.
    @Test func aNewPairDropsTheOldPairsThreads() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1"))
        try server.discussion(detail(head: "h1", thread: 1))
        let model = model(server)
        await model.load()
        #expect(!model.threads.isEmpty)

        try server.answer(1, files(["a.swift"], head: "h2", base: "b2"))
        // the discussion is asked first and held; then page 1 lands.
        server.holdDetail()
        server.hold(1)
        let reload = Task { await model.load() }
        defer { server.failDetail() }
        #expect(await eventually { server.detailWaits() && server.waits(1) })
        server.release(1)
        #expect(await eventually { model.first?.headSha == "h2" }, "page 1 was not published")
        #expect(server.detailWaits(), "the discussion was not held when page 1 landed")
        #expect(model.threads.isEmpty, "no h1 threads under h2 rows while the discussion is held")
        server.failDetail()
        await reload.value
        #expect(model.threads.isEmpty && model.first?.headSha == "h2")
    }

    /// After a stale-head refusal, Refresh Changes returns once the new
    /// page and its rows are in, while the discussion is still held. The
    /// held discussion lands later, and only a reply for the new pair
    /// places threads (#1838).
    @Test func aReviewRefreshDoesNotWaitForTheDiscussion() async throws {
        for latest in [true, false] {
            let server = Server()
            try server.answer(1, files(["a.swift"], head: "h1"))
            try server.discussion(detail(head: "h1", thread: 1))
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
                await eventually { returned.withLock { $0 } != nil },
                "the review refresh waited for the discussion"
            )
            #expect(returned.withLock { $0 } == .some("h2"), "the review refresh lost the new page")
            #expect(!model.refreshing && model.rows["a.swift"] != nil)
            #expect(model.threads.isEmpty, "no h1 threads under h2 rows")
            #expect(await eventually { server.detailWaits() }, "the discussion was not still held")

            try server.discussion(latest ? detail(head: "h2", base: "b2", thread: 1) : detail(head: "h1", thread: 1))
            server.releaseDetail()
            await refresh.value
            if latest {
                #expect(await eventually { model.threads["a.swift"]?.isEmpty == false })
            } else {
                #expect(await eventually { model.threadsHidden == .moved })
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
        try server.discussion(detail(head: "h1", checked: false))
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
        try server.discussion(detail(head: "h1"))
        await model.load()
        #expect(model.threads["a.swift"]?.isEmpty == false && model.threadsHidden == nil)
    }

    @Test func anOlderPreparedThreadIndexDoesNotReplaceANewerReply() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1"))
        let older = try detail(head: "h1", thread: 1)
        let reads = Discussions()
        reads.answer(0, .success(older))
        try reads.answer(1, .success(detail(head: "h1", thread: 1, more: [2])))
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
        try #require(await eventually { projection.waits(0) })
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
        try reads.answer(1, .success(detail(head: "h1", thread: 1)))
        reads.answer(2, .failure(EvError(status: 502, code: "", message: "")))
        let model = PullChangesModel(page: { try await server.page($0) }, detail: { try await reads.read() })
        let load = Task { await model.load() }
        defer { reads.release(0) }
        #expect(await eventually { reads.waits(0) && model.first?.headSha == "h1" })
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
        try reads.answer(0, .success(detail(head: "h1", thread: 1)))
        try reads.answer(1, .success(detail(head: "h1", thread: 1, more: [2])), held: true)
        try reads.answer(2, .success(detail(head: "h2", thread: 3)))
        let model = PullChangesModel(page: { try await server.page($0) }, detail: { try await reads.read() })
        await model.load()
        let reload = Task { await model.reloadThreads() }
        defer { reads.release(1) }
        #expect(await eventually { reads.waits(1) })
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
        try reads.answer(0, .success(detail(head: "h1", thread: 1)))
        try reads.answer(1, .success(detail(head: "h2", thread: 3)), held: true)
        try reads.answer(2, .success(detail(head: "h1", thread: 1, more: [2])), held: true)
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
        #expect(await eventually { server.waits(1) && reads.waits(1) })
        let reload = Task { await model.reloadThreads() }
        #expect(await eventually { reads.waits(2) })
        if answersFirst {
            reads.release(2)
            await reload.value
        }
        server.release(1)
        #expect(await eventually { model.first?.headSha == "h2" })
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
        try server.discussion(detail(head: "h1"))
        let model = model(server)
        await model.load()
        #expect(model.next == 2)

        try server.answer(2, files(["a2.swift"], head: "h1"))
        server.hold(2)
        try server.answer(1, files(["b.swift"], head: "h2", base: "b2", next: 2))
        try server.discussion(detail(head: "h2", base: "b2"))
        server.hold(1)
        let refresh = Task { await model.load() }
        #expect(await eventually { server.waits(1) })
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
        try server.discussion(detail(head: "h1"))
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
        try server.discussion(detail(head: "h1"))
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
        #expect(await eventually { gate.waiting("a.swift") })
        if refreshSucceeds {
            try server.answer(1, files(["b.swift"], head: "h2", base: "b2"))
            try server.discussion(detail(head: "h2", base: "b2"))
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
        try server.discussion(detail(head: "h1"))
        let gate = PrepareGate()
        let model = gated(server, gate)
        await model.load()
        let rowsA = try #require(model.rows["a.swift"])
        let line = try #require(rowsA.first { $0.kind == .added })
        let anchorA = try #require(model.anchor(for: line, path: "a.swift"))

        try server.answer(1, files(["a.swift"], head: "h2"))
        try server.discussion(detail(head: "h2"))
        gate.hold(2)
        let refreshB = Task { await model.load() }
        #expect(await eventually { gate.waiting(2) })
        #expect(model.files.map(\.path) == ["a.swift"])
        #expect(model.rows["a.swift"] != nil, "A's rows were cleared before B's were ready")
        #expect(model.first?.headSha == "h1")
        #expect(model.anchor(for: line, path: "a.swift") == nil, "a line of A takes a comment after B is known")
        #expect(!model.holds(anchorA))

        try server.answer(1, files(["a.swift"], head: "h3"))
        try server.discussion(detail(head: "h3"))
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
        try server.discussion(detail(head: "h1"))
        let gate = PrepareGate()
        let model = gated(server, gate)
        await model.load()
        let line = try #require(model.rows["a.swift"]?.first { $0.kind == .added })

        try server.answer(1, files(["a.swift"], head: "h2"))
        try server.discussion(detail(head: "h2"))
        gate.hold(2)
        let refreshB = Task { await model.load() }
        #expect(await eventually { gate.waiting(2) })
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
        #expect(await eventually { model.threads["a.swift"] != nil }, "B's threads were never placed")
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
        try server.discussion(detail(head: "h1"))
        let model = model(server)
        await model.load()
        let line = try #require(model.rows["a.swift"]?.first { $0.kind == .added })

        server.hold(2)
        let page2 = Task { await model.more() }
        #expect(await eventually { server.waits(2) })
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
        try server.discussion(detail(head: "h2"))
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
        try server.discussion(detail(head: "h1"))
        let gate = PrepareGate()
        let model = gated(server, gate)
        await model.load()
        let line = try #require(model.rows["a.swift"]?.first { $0.kind == .added })

        try server.answer(1, files(["a.swift"], head: "h2"))
        try server.discussion(detail(head: "h2"))
        gate.hold(2)
        let refreshB = Task { await model.load() }
        #expect(await eventually { gate.waiting(2) })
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
        try server.discussion(detail(head: "h1"))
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
