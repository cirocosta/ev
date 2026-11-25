@testable import EvKit
import Foundation
import Testing

// The warm open pull request list (#1514), two rows per page. A warm
// page 1 is shown at once; only a revalidated live page 1 starts a
// paging run, and a changed first page replaces the run.

private let server = URL(string: "http://127.0.0.1:7448")!
private let repo = GitHub.Repository(owner: "o", name: "r")
private let (a, b, c, d) = (1, 2, 3, 4)

private func pulls(warm: Bool = true) -> GitHub.ListQuery {
    GitHub.ListQuery(server: server, repository: repo, kind: .pull, state: "open", warm: warm)
}

private func reply(
    _ ids: [Int], _ source: String, revision: String? = "r1", page: Int = 1, next: Int? = nil,
    paging: String? = nil, stale: Bool = false, checking: Bool = false, at: String = "2026-11-25T10:00:00Z"
) -> GitHub.Page {
    GitHub.Page(
        repository: repo.fullName, kind: .pull, state: "open", page: page, next: next,
        items: ids.map { GitHub.Item(id: $0, number: $0, kind: .pull, title: "pull \($0)", state: "open") },
        source: source, fetchedAt: page == 1 ? at : nil, revision: revision,
        stale: page == 1 ? stale : nil, checking: page == 1 ? checking : nil, paging: paging
    )
}

private extension GitHub.ListModel {
    /// The ticket `more()` must give.
    mutating func paged() throws -> GitHub.ListTicket {
        let ticket = more()
        return try #require(ticket)
    }

    mutating func revalidated() throws -> GitHub.ListTicket {
        let ticket = refresh()
        return try #require(ticket)
    }
}

/// A model showing the live run `r1` of [a, b], then [c, d] from page 2.
private func liveRun(tail: Bool) throws -> GitHub.ListModel {
    var model = GitHub.ListModel()
    model.apply(model.open(pulls()), .success(reply([a, b], "warm")))
    let check = try model.paged()
    model.apply(check, .success(reply([a, b], "live", next: 2, paging: "p1")))
    if tail {
        let second = try model.paged()
        model.apply(second, .success(reply([c, d], "live", page: 2, paging: "p1")))
    }
    return model
}

struct WarmListTests {
    @Test func aWarmPageShowsAtOnceAndPagesOnlyAfterRevalidation() throws {
        var model = GitHub.ListModel()
        let first = model.open(pulls())
        #expect(first.cursor == 1 && !first.refresh && first.paging == nil)
        model.apply(first, .success(reply([a, b], "warm")))
        #expect(model.rows.map(\.id) == [a, b])
        #expect(model.phase == .ready)
        #expect(model.freshness?.fetchedAt == EvTime.parse("2026-11-25T10:00:00Z"))
        #expect(!model.wantsMore, "a current warm page waits for the person to page")

        let check = try model.paged()
        #expect(check.cursor == 1 && check.refresh, "paging starts with a revalidation of page 1")
        #expect(model.rows.map(\.id) == [a, b], "the warm rows stay while it runs")
        #expect(model.revalidating)
        model.apply(check, .success(reply([a, b], "live", next: 2, paging: "p1")))
        #expect(model.wantsMore, "a check made to page goes on to page 2")

        let second = try model.paged()
        #expect(second.cursor == 2 && !second.refresh && second.paging == "p1")
        model.apply(second, .success(reply([c, d], "live", page: 2, paging: "p1")))
        #expect(model.rows.map(\.id) == [a, b, c, d])
        let none = model.more()
        #expect(none == nil)
    }

    /// Warm page 1 is [A, B]; C moves to the front; live page 2 is [B, D].
    /// Splicing would give [A, B, D] and never show C.
    @Test func aPromotedPullRequestReseedsTheWalk() throws {
        var model = GitHub.ListModel()
        var seen: [[Int]] = []
        model.apply(model.open(pulls()), .success(reply([a, b], "warm")))
        seen.append(model.rows.map(\.id))
        let check = try model.paged()
        model.apply(check, .success(reply([c, a], "live", revision: "r2", next: 2, paging: "p2")))
        seen.append(model.rows.map(\.id))
        let second = try model.paged()
        #expect(second.paging == "p2", "page 2 continues the new run")
        model.apply(second, .success(reply([b, d], "live", revision: "r2", page: 2, paging: "p2")))
        seen.append(model.rows.map(\.id))
        #expect(seen == [[a, b], [c, a], [c, a, b, d]])
        #expect(!seen.contains([a, b, d]))
    }

    @Test func aHeldPageTwoCannotAppendAcrossAChangedRevision() throws {
        var model = try liveRun(tail: false)
        let held = try model.paged()
        #expect(held.paging == "p1")
        let check = try model.revalidated()
        model.apply(check, .success(reply([c, a], "live", revision: "r2", next: 2, paging: "p2")))
        #expect(!model.wantsMore, "a pull to refresh does not page")
        let late = model.apply(held, .success(reply([b, d], "live", page: 2, paging: "p1")))
        #expect(!late)
        #expect(model.rows.map(\.id) == [c, a])
        let fresh = try model.paged()
        #expect(fresh != held && fresh.paging == "p2")
        let again = model.apply(held, .success(reply([b, d], "live", page: 2, paging: "p1")))
        #expect(!again, "nor once a page of the new run is in flight")
    }

    @Test func anUnchangedRevalidationOnlyUpdatesFreshness() throws {
        var model = try liveRun(tail: true)
        let rebuilds = model.rebuilds
        let check = try model.revalidated()
        #expect(model.rows.map(\.id) == [a, b, c, d])
        let later = "2026-11-25T10:05:00Z"
        model.apply(check, .success(reply([a, b], "live", next: 2, paging: "p1", at: later)), visible: [c, d])
        #expect(model.rows.map(\.id) == [a, b, c, d], "the tail stays")
        #expect(model.rebuilds == rebuilds)
        #expect(model.anchor == nil, "no scroll")
        #expect(model.freshness?.fetchedAt == EvTime.parse(later))
        let none = model.more()
        #expect(none == nil, "the run had ended")
    }

    @Test func aChangedFirstPageRestoresTheTopSurvivingVisibleRow() throws {
        var model = try liveRun(tail: true)
        let check = try model.revalidated()
        model.apply(check, .success(reply([d, c], "live", revision: "r2", next: 2, paging: "p2")), visible: [b, c, d])
        #expect(model.rows.map(\.id) == [d, c], "the old tail is discarded")
        #expect(model.anchor?.id == c, "b is gone; c was the next one shown")

        // at the top, the list stays at the top and shows what came in.
        var top = try liveRun(tail: false)
        let again = try top.revalidated()
        top.apply(again, .success(reply([c, a], "live", revision: "r2", next: 2, paging: "p2")), visible: [a, b])
        #expect(top.anchor == nil)
    }

    @Test func loadingIsNotEmpty() throws {
        var model = GitHub.ListModel()
        model.apply(model.open(pulls()), .success(reply([], "loading", revision: nil, checking: true)))
        #expect(model.phase == .loading)
        #expect(model.wantsMore, "the first page is asked for again")
        let retry = try model.paged()
        #expect(retry.cursor == 1)
        model.apply(retry, .success(reply([a, b], "live", next: 2, paging: "p1")))
        #expect(model.rows.map(\.id) == [a, b])
        #expect(model.phase == .ready)
        #expect(!model.wantsMore, "page 2 waits for the person to page")
    }

    @Test func aStaleWarmPageIsCheckedAtOnce() throws {
        var model = GitHub.ListModel()
        model.apply(model.open(pulls()), .success(reply([a, b], "warm", stale: true)))
        #expect(model.rows.map(\.id) == [a, b])
        #expect(model.freshness?.stale == true)
        #expect(model.wantsMore)
        let check = try model.paged()
        #expect(check.refresh)
    }

    @Test func anUnavailableRevalidationKeepsThePrefixAndRetriesPageOne() throws {
        var model = GitHub.ListModel()
        model.apply(model.open(pulls()), .success(reply([a, b], "warm")))
        let check = try model.paged()
        model.apply(check, .success(reply([a, b], "warm", stale: true)))
        #expect(model.rows.map(\.id) == [a, b])
        #expect(model.pageError != nil, "a retry is offered")
        #expect(!model.wantsMore)
        let retry = try model.paged()
        #expect(retry.cursor == 1 && retry.refresh, "never a live tail on a stale prefix")

        model.apply(retry, .failure(EvError(status: 503, code: "unavailable", message: "busy")))
        #expect(model.rows.map(\.id) == [a, b])
        #expect(model.pageError == "busy")
        let third = try model.paged()
        #expect(third.cursor == 1 && third.refresh)
    }

    @Test func aSupersededTailRestartsAtPageOne() throws {
        var model = try liveRun(tail: false)
        let second = try model.paged()
        model.apply(second, .failure(EvError(status: 409, code: "conflict", message: "revalidate")))
        #expect(model.rows.map(\.id) == [a, b])
        #expect(model.pageError == nil)
        #expect(model.wantsMore)
        let check = try model.paged()
        #expect(check.cursor == 1 && check.refresh)
        model.apply(check, .success(reply([a, b], "live", next: 2, paging: "p1")))
        #expect(model.wantsMore, "then on to the page that was wanted")
    }

    @Test(arguments: [403, 404]) func aDenialClearsTheWarmRows(status: Int) throws {
        var model = GitHub.ListModel()
        model.apply(model.open(pulls()), .success(reply([a, b], "warm")))
        let check = try model.paged()
        model.apply(check, .failure(EvError(status: status, code: "forbidden", message: "no access")))
        #expect(model.rows.isEmpty)
        #expect(model.freshness == nil)
        #expect(model.phase == .failed("no access"))
    }

    @Test func aLegacyServerIsUnchanged() throws {
        var model = GitHub.ListModel()
        let first = model.open(pulls(warm: false))
        #expect(!first.query.warm && !first.refresh && first.paging == nil)
        model.apply(first, .success(reply([a, b], "live", next: 2)))
        #expect(model.freshness == nil)
        let second = try model.paged()
        #expect(second.cursor == 2 && !second.refresh && second.paging == nil)
        model.apply(second, .failure(EvError(status: 404, code: "not_found", message: "gone")))
        #expect(model.rows.map(\.id) == [a, b], "only a 403 clears a legacy list")
        let again = try model.revalidated()
        #expect(again.cursor == 1 && !again.refresh)
        #expect(model.rows.isEmpty, "a legacy refresh starts over")
    }

    @Test func onlyOpenPullRequestsAreWarm() {
        #expect(!GitHub.ListQuery(server: server, repository: repo, kind: .pull, state: "closed", warm: true).warm)
        #expect(!GitHub.ListQuery(server: server, repository: repo, kind: .issue, state: "open", warm: true).warm)
    }
}

// MARK: through the client

private func stubClient() -> EvClient {
    let config = URLSessionConfiguration.ephemeral
    config.protocolClasses = [StubProtocol.self]
    return EvClient(endpoint: Endpoint(baseURL: server, token: ""), clientName: "test", configuration: config)
}

private func rows(_ ids: [Int]) -> String {
    ids.map { #"{"id":\#($0),"number":\#($0),"kind":"pull","title":"pull \#($0)","state":"open"}"# }
        .joined(separator: ",")
}

/// Requests seen by the stub, as their query strings.
actor Queries {
    private(set) var seen: [String] = []
    func note(_ query: String) {
        seen.append(query)
    }
}

/// in the serialized suite: the stub's answer is shared.
extension GitHubClientTests {
    @Test func theWarmWalkAsksForWhatTheContractSays() async throws {
        let queries = Queries()
        StubProtocol.answer = { request in
            let query = request.url?.query ?? ""
            await queries.note(query)
            let at = #""fetched_at":"2026-11-25T10:00:00.123456789Z""#
            let body = if query.contains("refresh=1") {
                #"{"repository":"o/r","kind":"pull","state":"open","page":1,"items":[\#(rows([c, a]))],"next":2,"#
                    + #""source":"live","stale":false,"checking":false,"revision":"r2","paging":"p2",\#(at)}"#
            } else if query.contains("page=2") {
                #"{"repository":"o/r","kind":"pull","state":"open","page":2,"items":[\#(rows([b, d]))],"next":null,"#
                    + #""source":"live","revision":"r2","paging":"p2"}"#
            } else {
                #"{"repository":"o/r","kind":"pull","state":"open","page":1,"items":[\#(rows([a, b]))],"next":null,"#
                    + #""source":"warm","stale":false,"checking":false,"revision":"r1",\#(at)}"#
            }
            return (200, Data(body.utf8))
        }
        let client = stubClient()
        var model = GitHub.ListModel()
        func load(_ ticket: GitHub.ListTicket?) async throws {
            let ticket = try #require(ticket)
            let page = try await client.githubList(
                repo, kind: .pull, state: "open", page: ticket.cursor,
                warm: ticket.query.warm, refresh: ticket.refresh, paging: ticket.paging
            )
            model.apply(ticket, .success(page))
        }
        try await load(model.open(pulls()))
        #expect(model.freshness?.fetchedAt != nil, "nanosecond times parse")
        try await load(model.more())
        try await load(model.more())
        #expect(model.rows.map(\.id) == [c, a, b, d])
        let seen = await queries.seen.map { Set($0.split(separator: "&").map(String.init)) }
        #expect(seen == [
            ["state=open", "page=1", "warm=1"],
            ["state=open", "page=1", "warm=1", "refresh=1"],
            ["state=open", "page=2", "warm=1", "paging=p2"],
        ])

        try await load(model.open(pulls(warm: false)))
        let legacy = await queries.seen.last
        #expect(legacy == "state=open&page=1", "no warm parameters for a server without the capability")
    }
}
