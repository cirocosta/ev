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
    paging: String? = nil, stale: Bool = false, checking: Bool = false, at: String = "2026-11-25T10:00:00Z",
    hasMore: Bool? = nil
) -> GitHub.Page {
    GitHub.Page(
        repository: repo.fullName, kind: .pull, state: "open", page: page, next: next,
        items: ids.map { GitHub.Item(id: $0, number: $0, kind: .pull, title: "pull \($0)", state: "open") },
        source: source, fetchedAt: page == 1 ? at : nil, revision: revision,
        stale: page == 1 ? stale : nil, checking: page == 1 ? checking : nil, paging: paging, hasMore: hasMore
    )
}

private extension GitHub.ListModel {
    /// The ticket Load More, or reaching the last row of a live run,
    /// must give: the person asks for the next page.
    mutating func paged() throws -> GitHub.ListTicket {
        let ticket = more(atEnd: true)
        return try #require(ticket)
    }

    /// The ticket the view asks for on its own when `wantsMore`.
    mutating func followed() throws -> GitHub.ListTicket {
        #expect(wantsMore)
        let ticket = more()
        return try #require(ticket)
    }

    mutating func revalidated() throws -> GitHub.ListTicket {
        let ticket = refresh()
        return try #require(ticket)
    }
}

/// Follows `wantsMore` as the view does, answering each ask: the asks,
/// and the phase shown after each answer, the last included.
private func follow(
    _ model: inout GitHub.ListModel, _ answer: (GitHub.ListTicket) -> GitHub.Page
) -> ([GitHub.ListTicket], [GitHub.ListPhase]) {
    var asked: [GitHub.ListTicket] = []
    var phases = [model.phase]
    while model.wantsMore, asked.count < 10, let ticket = model.more() {
        asked.append(ticket)
        model.apply(ticket, .success(answer(ticket)))
        phases.append(model.phase)
    }
    return (asked, phases)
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
    @Test func openingAnOldWarmListChecksOnceWithoutClearingItsRows() throws {
        var model = GitHub.ListModel()
        model.apply(model.open(pulls()), .success(reply([a, b], "warm", hasMore: false)))
        let checked = try #require(model.freshness?.fetchedAt)
        #expect(model.refreshWarmOnOpen(now: checked.addingTimeInterval(60)) == nil)
        let now = checked.addingTimeInterval(61)
        let requested = model.refreshWarmOnOpen(now: now)
        let check = try #require(requested)
        #expect(check.cursor == 1 && check.refresh)
        #expect(model.rows.map(\.id) == [a, b])
        #expect(model.refreshWarmOnOpen(now: now) == nil, "a check is already in flight")
        model.apply(check, .success(reply([c, b], "live", revision: "r2", at: "2026-11-25T10:01:01Z")))
        #expect(model.rows.map(\.id) == [c, b])
        #expect(model.refreshWarmOnOpen(now: now) == nil)
    }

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

    @Test func aNewRevisionWithTheSameRowOrderDoesNotScroll() throws {
        var model = try liveRun(tail: false)
        let check = try model.revalidated()
        var fresh = reply([a, b], "live", revision: "r2", next: 2, paging: "p2")
        fresh.items[1].updatedAt = "2026-11-25T10:05:00Z"
        model.apply(check, .success(fresh), visible: [b])

        #expect(model.rows == fresh.items)
        #expect(model.anchor == nil)
        #expect(try model.paged().paging == "p2")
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
        let retry = try model.followed()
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
        let check = try model.followed()
        #expect(check.refresh)
    }

    @Test(arguments: [(true, false), (false, true)]) func staleOrCheckingStillChecksAtOnce(
        stale: Bool,
        checking: Bool
    ) throws {
        var model = GitHub.ListModel()
        model.apply(model.open(pulls()), .success(reply([a, b], "warm", stale: stale, checking: checking)))
        let check = try model.followed()
        #expect(check.cursor == 1 && check.refresh)
    }

    // MARK: a pending cold read (review P2)

    @Test func loadingTwiceThenLiveIsPaced() {
        var model = GitHub.ListModel()
        let first = model.open(pulls())
        model.apply(first, .success(reply([], "loading", revision: nil, checking: true)))
        var answers = [
            reply([], "loading", revision: nil, checking: true),
            reply([a, b], "live", next: 2, paging: "p1"),
        ]
        let (retries, phases) = follow(&model) { _ in answers.removeFirst() }
        #expect(([first] + retries).count == 3, "three page 1 requests")
        #expect(retries.map(\.delay) == [.seconds(1), .seconds(2)], "each retry waits longer")
        #expect(retries.allSatisfy { $0.cursor == 1 && $0.refresh })
        #expect(!phases.contains(.empty), "pending is never shown as empty")
        #expect(model.rows.map(\.id) == [a, b] && model.phase == .ready)
        #expect(!model.wantsMore)
    }

    @Test func aLoadingBudgetEndsInAnExplicitRetry() throws {
        var model = GitHub.ListModel()
        let first = model.open(pulls())
        model.apply(first, .success(reply([], "loading", revision: nil, checking: true)))
        let (retries, phases) = follow(&model) { _ in reply([], "loading", revision: nil, checking: true) }
        #expect(([first] + retries).count == 4, "the first ask and three retries")
        #expect(retries.map(\.delay) == [.seconds(1), .seconds(2), .seconds(4)])
        #expect(!model.wantsMore, "no more automatic asks")
        let none = model.more()
        #expect(none == nil)
        guard case .failed = model.phase else {
            Issue.record("a spent budget offers Try Again, not \(model.phase)")
            return
        }
        #expect(!phases.contains(.empty))
        let retry = try model.revalidated()
        #expect(retry.cursor == 1 && retry.delay == .zero, "Try Again asks at once, with a new budget")
        model.apply(retry, .success(reply([], "loading", revision: nil, checking: true)))
        #expect(model.phase == .loading && model.wantsMore)
    }

    @Test func leavingTheFilterDropsAPacedRetry() throws {
        var model = GitHub.ListModel()
        model.apply(model.open(pulls()), .success(reply([], "loading", revision: nil, checking: true)))
        let paced = try model.followed()
        #expect(paced.delay > .zero)
        let closed = model.open(GitHub.ListQuery(server: server, repository: repo, kind: .pull, state: "closed"))
        #expect(model.inFlight == closed, "the paced retry is no longer the one to send")
        let late = model.apply(paced, .success(reply([a, b], "live", next: 2, paging: "p1")))
        #expect(!late)
        #expect(!model.wantsMore)
    }

    // MARK: a failed check's badge (review P2)

    /// The badge said checking, or fresh; the check fails in transport.
    /// The rows and the last check time stay, the badge says stale, and
    /// a successful retry of the same revision rebuilds nothing.
    @Test(arguments: [true, false]) func aFailedCheckShowsStaleNotChecking(checking: Bool) throws {
        var model = GitHub.ListModel()
        let at = "2026-11-25T10:00:00Z"
        model.apply(model.open(pulls()), .success(reply([a, b], "warm", checking: checking, at: at)))
        #expect(model.freshness?.checking == checking && model.freshness?.stale == false)
        let check = checking ? try model.followed() : try model.paged()
        let rebuilds = model.rebuilds
        model.apply(check, .failure(URLError(.timedOut)), visible: [b])
        #expect(model.rows.map(\.id) == [a, b])
        #expect(!model.revalidating)
        #expect(model.freshness == GitHub.Freshness(fetchedAt: EvTime.parse(at), stale: true, checking: false))
        #expect(model.pageError != nil, "a retry is offered")

        let tapped = model.more()
        let retry = try #require(tapped)
        #expect(retry.cursor == 1 && retry.refresh)
        let later = "2026-11-25T10:01:00Z"
        model.apply(retry, .success(reply([a, b], "live", next: 2, paging: "p1", at: later)), visible: [b])
        #expect(model.rebuilds == rebuilds, "no row rebuild")
        #expect(model.anchor == nil, "no anchor change")
        #expect(model.freshness == GitHub.Freshness(fetchedAt: EvTime.parse(later), stale: false, checking: false))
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
        #expect(model.pageError?.summary == "Busy.")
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
        #expect(model.phase.failure == "No access.")
    }

    /// The #1936 acceptance for #1514: a new pull request lands on
    /// GitHub between page 1 and page 2 of one run, so page 2 repeats B.
    /// Each pull request is listed once, in the run's order, and paging
    /// asks once per page: one check, then page 2.
    @Test func aPageThatRepeatsARowListsItOnce() throws {
        var model = GitHub.ListModel()
        model.apply(model.open(pulls()), .success(reply([a, b], "warm")))
        var asked: [GitHub.ListTicket] = []
        let check = try model.paged()
        asked.append(check)
        model.apply(check, .success(reply([a, b], "live", next: 2, paging: "p1")))
        let second = try model.paged()
        asked.append(second)
        model.apply(second, .success(reply([b, c], "live", page: 2, paging: "p1")))
        #expect(model.rows.map(\.id) == [a, b, c])
        #expect(Set(model.rows.map(\.id)).count == model.rows.count)
        #expect(asked.map(\.cursor) == [1, 2] && asked.map(\.refresh) == [true, false])
        #expect(model.more(atEnd: true) == nil)
    }

    @Test func aColdListKeepsItsFirstPageWhileItRefreshes() throws {
        var model = GitHub.ListModel()
        let first = model.open(pulls(warm: false))
        #expect(!first.query.warm && !first.refresh && first.paging == nil)
        model.apply(first, .success(reply([a, b], "live", next: 2)))
        #expect(model.freshness == nil)
        let second = try model.paged()
        #expect(second.cursor == 2 && !second.refresh && second.paging == nil)
        model.apply(second, .failure(URLError(.timedOut)))
        #expect(model.rows.map(\.id) == [a, b])
        let again = try model.revalidated()
        #expect(again.cursor == 1 && again.refresh && again.paging == nil && !again.query.warm)
        #expect(model.rows.map(\.id) == [a, b])
        model.apply(again, .success(reply([b], "live")))
        #expect(model.rows.map(\.id) == [b])
    }

    @Test func onlyOpenPullRequestsAreWarm() {
        #expect(!GitHub.ListQuery(server: server, repository: repo, kind: .pull, state: "closed", warm: true).warm)
        #expect(!GitHub.ListQuery(server: server, repository: repo, kind: .issue, state: "open", warm: true).warm)
    }
}

// MARK: continuation demand

extension WarmListTests {
    /// A stale warm [A, B] is checked at once; B, the last row, appears
    /// before or while that check runs. An unchanged live page 1 rebuilds
    /// nothing, so B never appears again: the demand must be kept.
    @Test(arguments: [false, true]) func tailDemandOutlivesTheAutomaticCheck(whileHeld: Bool) throws {
        var model = GitHub.ListModel()
        model.apply(model.open(pulls()), .success(reply([a, b], "warm", stale: true)))
        let check: GitHub.ListTicket
        if whileHeld {
            check = try model.followed()
            let none = model.reachedEnd()
            #expect(none == nil, "the check in flight is not doubled")
        } else {
            let seen = model.reachedEnd()
            check = try #require(seen, "a stale list is checked anyway; seeing B starts it")
            #expect(!model.wantsMore, "the check is in flight")
        }
        #expect(check.cursor == 1 && check.refresh)
        let rebuilds = model.rebuilds
        model.apply(check, .success(reply([a, b], "live", next: 2, paging: "p1")), visible: [a, b])
        #expect(model.rebuilds == rebuilds && model.anchor == nil, "unchanged rows are not rebuilt")
        let (tails, _) = follow(&model) { _ in reply([c, d], "live", page: 2, paging: "p1") }
        #expect(tails.map(\.cursor) == [2])
        #expect(tails.map(\.paging) == ["p1"], "page 2 continues the live run")
        #expect(model.rows.map(\.id) == [a, b, c, d])
    }

    @Test func noTailDemandAsksNoPageTwo() throws {
        var model = GitHub.ListModel()
        model.apply(model.open(pulls()), .success(reply([a, b], "warm", stale: true)))
        let check = try model.followed()
        model.apply(check, .success(reply([a, b], "live", next: 2, paging: "p1")))
        let (tails, _) = follow(&model) { _ in reply([c, d], "live", page: 2, paging: "p1") }
        #expect(tails.isEmpty, "a check made only because the rows were stale does not page")
        #expect(model.rows.map(\.id) == [a, b])
    }

    // MARK: a fresh warm prefix with no known continuation

    @Test func aFreshEmptyWarmOpenMakesOnlyTheWarmRead() {
        var model = GitHub.ListModel()
        let first = model.open(pulls())
        model.apply(first, .success(reply([], "warm")))
        let (asks, _) = follow(&model) { _ in reply([a], "live") }
        #expect(asks.isEmpty, "no automatic check of an empty fresh list")
        #expect(model.phase == .empty, "the genuinely empty state")
        #expect(!model.offersMore)
    }

    @Test func aShortFreshWarmOpenMakesOnlyTheWarmReadAndOffersLoadMore() {
        var model = GitHub.ListModel()
        let first = model.open(pulls())
        model.apply(first, .success(reply([a], "warm")))
        let seen = model.reachedEnd()
        #expect(seen == nil, "the last row on screen is no ask to check GitHub")
        let (asks, _) = follow(&model) { _ in reply([a], "live") }
        #expect(asks.isEmpty)
        #expect(model.offersMore, "Load More stands for the unknown continuation")
        #expect(model.phase == .ready)
    }

    @Test func loadMoreRevalidatesOnceThenPages() throws {
        var model = GitHub.ListModel()
        model.apply(model.open(pulls()), .success(reply([a, b], "warm")))
        #expect(model.reachedEnd() == nil)
        #expect(model.offersMore)
        let check = try model.paged()
        #expect(check.cursor == 1 && check.refresh)
        #expect(!model.offersMore, "not while the check runs")
        model.apply(check, .success(reply([a, b], "live", next: 2, paging: "p1")))
        let (asks, _) = follow(&model) { _ in reply([c, d], "live", page: 2, paging: "p1") }
        #expect(asks.map(\.cursor) == [2] && asks.map(\.paging) == ["p1"])
        #expect(model.rows.map(\.id) == [a, b, c, d])
        #expect(!model.offersMore, "the run ended")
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
                    + #""source":"warm","stale":false,"checking":false,"revision":"r1","has_more":false,\#(at)}"#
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
        #expect(!model.offersMore, "has_more decodes")
        try await load(model.more())
        try await load(model.more())
        #expect(model.rows.map(\.id) == [c, a, b, d])
        let seen = await queries.seen.map { Set($0.split(separator: "&").map(String.init)) }
        #expect(seen == [
            ["state=open", "page=1", "warm=1"],
            ["state=open", "page=1", "warm=1", "refresh=1"],
            ["state=open", "page=2", "warm=1", "paging=p2"],
        ])
    }

    /// Leaving the list cancels its paced retry before it is sent.
    @Test func leavingTheListSendsNoPacedRetry() async throws {
        let queries = Queries()
        StubProtocol.answer = { request in
            await queries.note(request.url?.query ?? "")
            let body = #"{"repository":"o/r","kind":"pull","state":"open","page":1,"items":[],"next":null,"#
                + #""source":"loading","checking":true}"#
            return (200, Data(body.utf8))
        }
        let client = stubClient()
        var model = GitHub.ListModel()
        let first = model.open(pulls())
        let answer = await client.githubList(for: first)
        try model.apply(first, #require(answer))
        #expect(model.phase == .loading)
        let asked = model.more()
        let paced = try #require(asked)
        #expect(paced.delay > .zero)
        let left = Task { await client.githubList(for: paced) }
        left.cancel()
        let sent = await left.value
        #expect(sent == nil, "a cancelled ask has no answer to apply")
        let seen = await queries.seen
        #expect(seen.count == 1, "only the first ask reached the server")
    }
}

extension GitHub.ListPhase {
    /// The sentence a failed list shows, without its raw detail.
    var failure: String? {
        if case let .failed(text) = self {
            return text.summary
        }
        return nil
    }
}
