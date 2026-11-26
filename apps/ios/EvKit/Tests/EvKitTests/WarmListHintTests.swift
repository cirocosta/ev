@testable import EvKit
import Foundation
import Testing

// What the server says beyond the rows (#1686): whether a saved first
// page goes on (`has_more`), and that warm pulls are switched off.

private let server = URL(string: "http://127.0.0.1:7448")!
private let repo = GitHub.Repository(owner: "o", name: "r")
private let disabledReason = "github_warm_pulls_disabled"

private func pulls() -> GitHub.ListQuery {
    GitHub.ListQuery(server: server, repository: repo, kind: .pull, state: "open", warm: true)
}

private func warm(_ ids: [Int], hasMore: Bool?) -> GitHub.Page {
    GitHub.Page(
        repository: repo.fullName, kind: .pull, state: "open", page: 1, next: nil,
        items: ids.map { GitHub.Item(id: $0, number: $0, kind: .pull, title: "pull \($0)", state: "open") },
        source: "warm", fetchedAt: "2026-11-25T10:00:00Z", revision: "r1", stale: false, checking: false,
        hasMore: hasMore
    )
}

private func stubClient() -> EvClient {
    let config = URLSessionConfiguration.ephemeral
    config.protocolClasses = [StubProtocol.self]
    return EvClient(endpoint: Endpoint(baseURL: server, token: ""), clientName: "test", configuration: config)
}

private let row = #"{"id":1,"number":1,"kind":"pull","title":"pull 1","state":"open"}"#

struct WarmListHintTests {
    @Test func noMoreOnTheServerMeansNoLoadMoreAndNoCheck() {
        var model = GitHub.ListModel()
        model.apply(model.open(pulls()), .success(warm([1], hasMore: false)))
        let seen = model.reachedEnd()
        #expect(seen == nil)
        #expect(!model.wantsMore, "only the warm read")
        #expect(!model.offersMore, "nothing more to load")
    }

    /// An older server says nothing: Load More, asked for explicitly.
    @Test func anOlderServerOffersLoadMoreOnly() {
        var model = GitHub.ListModel()
        model.apply(model.open(pulls()), .success(warm([1, 2], hasMore: nil)))
        let seen = model.reachedEnd()
        #expect(seen == nil, "the last row on screen is no ask to check GitHub")
        #expect(!model.wantsMore)
        #expect(model.offersMore)
    }

    /// More follow: reaching the end checks page 1, which alone may
    /// start a tail.
    @Test func moreOnTheServerChecksOnReachingTheEnd() throws {
        var model = GitHub.ListModel()
        model.apply(model.open(pulls()), .success(warm([1, 2], hasMore: true)))
        #expect(model.offersMore)
        #expect(!model.wantsMore, "not before the person reaches the end")
        let seen = model.reachedEnd()
        let check = try #require(seen)
        #expect(check.cursor == 1 && check.refresh && check.paging == nil, "a check, never a tail")
    }

    @Test func aDisabledWarmListFallsBackToTheUnflaggedList() throws {
        var model = GitHub.ListModel()
        let first = model.open(pulls())
        let disabled = EvError(status: 503, code: "unavailable", message: "disabled", reason: disabledReason)
        model.apply(first, .failure(disabled))
        let legacy = try #require(model.inFlight, "the unflagged list is asked for at once")
        #expect(!legacy.query.warm && legacy.cursor == 1 && !legacy.refresh)
        #expect(model.phase == .loading, "not Could Not Load")
        let page = GitHub.Page(repository: repo.fullName, kind: .pull, state: "open", page: 1, next: 2, items: [])
        model.apply(legacy, .success(page))
        #expect(model.freshness == nil)
        let again = model.show(pulls())
        #expect(again == nil, "the list on screen stays")
        model.show(GitHub.ListQuery(server: server, repository: repo, kind: .pull, state: "closed", warm: true))
        let reopened = model.show(pulls())
        #expect(reopened?.query.warm == false, "this server stays unflagged")
    }

    @Test(arguments: [
        EvError(status: 503, code: "unavailable", message: "busy"),
        EvError(status: 503, code: "unavailable", message: "busy", reason: "github_busy"),
        EvError(status: 403, code: "forbidden", message: "busy", reason: disabledReason),
        EvError(status: 404, code: "not_found", message: "busy"),
    ]) func nothingElseIsAFallback(error: EvError) {
        var model = GitHub.ListModel()
        let first = model.open(pulls())
        model.apply(first, .failure(error))
        #expect(model.inFlight == nil)
        #expect(model.query?.warm == true)
        #expect(model.phase.failure == "Busy.")
    }
}

/// Through the client and the stub transport, in the serialized suite.
extension GitHubClientTests {
    /// The three hint values as the server sends them: absent, false,
    /// true. Only true checks page 1 on reaching the end, and a check
    /// whose answer is not live starts no tail.
    @Test(arguments: [nil, false, true] as [Bool?]) func theHintOnTheWire(hasMore: Bool?) async throws {
        let queries = Queries()
        let hint = hasMore.map { #","has_more":\#($0)"# } ?? ""
        StubProtocol.answer = { request in
            let query = request.url?.query ?? ""
            await queries.note(query)
            // a check GitHub could not answer: the saved page, stale.
            let stale = query.contains("refresh=1")
            let body = #"{"repository":"o/r","kind":"pull","state":"open","page":1,"items":[\#(row)],"#
                + #""next":null,"source":"warm","stale":\#(stale),"checking":false,"revision":"r1","#
                + #""fetched_at":"2026-11-25T10:00:00Z"\#(hint)}"#
            return (200, Data(body.utf8))
        }
        let client = stubClient()
        var model = GitHub.ListModel()
        let first = model.open(pulls())
        try model.apply(first, #require(await client.githubList(for: first)))
        #expect(model.offersMore == (hasMore != false))
        if let check = model.reachedEnd() {
            try model.apply(check, #require(await client.githubList(for: check)))
        }
        #expect(!model.wantsMore, "no tail without a live page 1")
        let seen = await queries.seen
        let expected = ["state=open&page=1&warm=1"] + (hasMore == true ? ["state=open&page=1&warm=1&refresh=1"] : [])
        #expect(seen == expected)
    }

    /// The exact opt-out reply moves to the unflagged list; another 503
    /// sends nothing more.
    @Test(arguments: [true, false]) func theOptOutOnTheWire(disabled: Bool) async throws {
        let queries = Queries()
        StubProtocol.answer = { request in
            let query = request.url?.query ?? ""
            await queries.note(query)
            if query.contains("warm=1") {
                let reason = disabled ? disabledReason : "github_busy"
                let body = #"{"code":"unavailable","reason":"\#(reason)","error":"unavailable"}"#
                return (503, Data(body.utf8))
            }
            let body = #"{"repository":"o/r","kind":"pull","state":"open","page":1,"items":[\#(row)],"next":null}"#
            return (200, Data(body.utf8))
        }
        let client = stubClient()
        var model = GitHub.ListModel()
        let first = model.open(pulls())
        try model.apply(first, #require(await client.githubList(for: first)))
        if let legacy = model.inFlight {
            try model.apply(legacy, #require(await client.githubList(for: legacy)))
        }
        let seen = await queries.seen
        if disabled {
            #expect(seen == ["state=open&page=1&warm=1", "state=open&page=1"])
            #expect(model.rows.map(\.id) == [1])
        } else {
            #expect(seen == ["state=open&page=1&warm=1"])
            #expect(model.phase.failure == "Unavailable.")
        }
    }
}
