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
func pullChangesDetail(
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

@MainActor
func pullChangesEventually(_ done: () -> Bool) async -> Bool {
    let deadline = ContinuousClock.now + .seconds(5)
    while !done(), ContinuousClock.now < deadline {
        try? await Task.sleep(for: .milliseconds(1))
    }
    return done()
}

@MainActor
struct PullChangesTests {
    func model(_ server: Server) -> PullChangesModel {
        PullChangesModel(page: { try await server.page($0) }, detail: { try await server.read() })
    }

    @Test func sharedOpenKeepsTheFirstPageAndAStaleNextPageRevokesPlacement() async throws {
        let server = Server()
        try server.answer(1, files(["a.swift"], head: "h1", next: 2))
        try server.answer(2, files(["b.swift"], head: "h2"))
        let shared = PullDiscussion(fetch: { try pullChangesDetail(head: "h1") }, isOwner: { true })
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
        let shared = PullDiscussion(fetch: { try pullChangesDetail(head: "h1") }, isOwner: { true })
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
            detail: { try pullChangesDetail(head: "h1") }
        )
        model.shared = PullDiscussion(fetch: { try pullChangesDetail(head: "h1") }, isOwner: { true })
        await model.open()
        let placement = try #require(model.structuralPlacementTicket)

        let refreshB = Task { await model.load(refreshDiscussion: false) }
        #expect(await pullChangesEventually { calls.withLock(\.self) == 2 })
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
            return try pullChangesDetail(head: reads == 1 ? "h1" : "h2")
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
        #expect(await pullChangesEventually { server.waits(2) })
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
        #expect(await pullChangesEventually { server.waits(2) })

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
        #expect(await pullChangesEventually { !model.nextPageFailed && model.next == 3 })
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
        try server.discussion(pullChangesDetail(head: "h1"))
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
        try server.discussion(pullChangesDetail(head: "h1", thread: 1))
        let model = model(server)
        await model.load()
        #expect(model.threads["a.swift"]?[.init(side: "RIGHT", line: 1)]?.count == 1 && model.threadsHidden == nil)

        try server.discussion(pullChangesDetail(head: "h2", thread: 1))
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
        try server.discussion(pullChangesDetail(head: "h1", thread: 1))
        let model = model(server)
        await model.load()
        #expect(!model.threads.isEmpty)

        try server.answer(1, files(["a.swift"], head: "h2", base: "b2"))
        // the discussion is asked first and held; then page 1 lands.
        server.holdDetail()
        server.hold(1)
        let reload = Task { await model.load() }
        defer { server.failDetail() }
        #expect(await pullChangesEventually { server.detailWaits() && server.waits(1) })
        server.release(1)
        #expect(await pullChangesEventually { model.first?.headSha == "h2" }, "page 1 was not published")
        #expect(server.detailWaits(), "the discussion was not held when page 1 landed")
        #expect(model.threads.isEmpty, "no h1 threads under h2 rows while the discussion is held")
        server.failDetail()
        await reload.value
        #expect(model.threads.isEmpty && model.first?.headSha == "h2")
    }
}
