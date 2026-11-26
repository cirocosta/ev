@testable import ev
import EvKit
import Foundation
import os
import Testing

private func item(_ key: String) -> Jira.Item {
    Jira.Item(key: key, summary: key, status: .init(name: "To Do", category: "new"), type: .init(name: "Task"))
}

/// Pages by cursor; a held cursor waits until released, and a failing one
/// throws once.
private final class Pages: Sendable {
    private struct State {
        var answers: [String: Jira.Page] = [:]
        var held: Set<String> = []
        var waiting: [String: CheckedContinuation<Void, Never>] = [:]
        var failOnce: Set<String> = []
        var refusals: [String: EvError] = [:]
    }

    private let state = OSAllocatedUnfairLock(initialState: State())

    func answer(_ cursor: String?, _ page: Jira.Page) {
        state.withLock { $0.answers[cursor ?? ""] = page }
    }

    func hold(_ cursor: String) {
        state.withLock { _ = $0.held.insert(cursor) }
    }

    func release(_ cursor: String) {
        let waiter = state.withLock { s -> CheckedContinuation<Void, Never>? in
            s.held.remove(cursor)
            return s.waiting.removeValue(forKey: cursor)
        }
        waiter?.resume()
    }

    func failOnce(_ cursor: String) {
        state.withLock { _ = $0.failOnce.insert(cursor) }
    }

    /// Every ask for `cursor` is refused with `code` until answered again.
    func refuse(_ cursor: String?, code: String, status: Int = 403) {
        state.withLock { $0.refusals[cursor ?? ""] = EvError(status: status, code: code, message: code) }
    }

    func isWaiting(_ cursor: String) -> Bool {
        state.withLock { $0.waiting[cursor] != nil }
    }

    func fetch(_ cursor: String?) async throws -> Jira.Page {
        let key = cursor ?? ""
        if state.withLock({ $0.held.contains(key) }) {
            await withCheckedContinuation { c in
                let resume = state.withLock { s -> Bool in
                    guard s.held.contains(key) else { return true }
                    s.waiting[key] = c
                    return false
                }
                if resume {
                    c.resume()
                }
            }
        }
        if let refusal = state.withLock({ $0.refusals[key] }) {
            throw refusal
        }
        if state.withLock({ $0.failOnce.remove(key) != nil }) {
            throw URLError(.networkConnectionLost)
        }
        return state.withLock { $0.answers[key] ?? Jira.Page(items: []) }
    }
}

@MainActor
struct JiraMineTests {
    /// A page asked for before a refresh, answered after it, changes
    /// neither the rows nor the cursor the refresh brought.
    @Test func aLatePageFromBeforeARefreshChangesNothing() async {
        let pages = Pages()
        pages.answer(nil, Jira.Page(items: [item("A-1")], cursor: "c1"))
        pages.answer("c1", Jira.Page(items: [item("A-2")], cursor: "c1b"))
        let model = JiraMineModel { try await pages.fetch($0) }
        await model.load()

        pages.hold("c1")
        let old = Task { await model.more() }
        while !pages.isWaiting("c1") {
            await Task.yield()
        }
        pages.answer(nil, Jira.Page(items: [item("B-1")], cursor: "c2"))
        await model.load()
        pages.release("c1")
        await old.value

        #expect(model.items.map(\.key) == ["B-1"])
        #expect(model.cursor == "c2")
    }

    /// A page that fails keeps the rows and offers to try again; trying
    /// again brings it.
    @Test func aFailedPageKeepsTheRowsAndRetries() async {
        let pages = Pages()
        pages.answer(nil, Jira.Page(items: [item("A-1")], cursor: "c1"))
        pages.answer("c1", Jira.Page(items: [item("A-2")]))
        pages.failOnce("c1")
        let model = JiraMineModel { try await pages.fetch($0) }
        await model.load()

        await model.more()
        #expect(model.pageFailed && model.items.map(\.key) == ["A-1"] && model.cursor == "c1")
        await model.more()
        #expect(model.items.map(\.key) == ["A-1"], "a failed page waits for Try Again")
        await model.retry()
        #expect(!model.pageFailed && model.items.map(\.key) == ["A-1", "A-2"] && model.cursor == nil)
    }

    /// A refresh while an old page is on its way leaves the new page free
    /// to load: the old one does not hold the paging slot.
    @Test func aRefreshDuringAnOldPageCanStillPage() async {
        let pages = Pages()
        pages.answer(nil, Jira.Page(items: [item("A-1")], cursor: "c1"))
        let model = JiraMineModel { try await pages.fetch($0) }
        await model.load()

        pages.hold("c1")
        let old = Task { await model.more() }
        while !pages.isWaiting("c1") {
            await Task.yield()
        }
        pages.answer(nil, Jira.Page(items: [item("B-1")], cursor: "c2"))
        pages.answer("c2", Jira.Page(items: [item("B-2")]))
        await model.load()
        // the footer asks for the new cursor's page while the old is held.
        await model.more()
        #expect(model.items.map(\.key) == ["B-1", "B-2"] && model.cursor == nil)
        pages.release("c1")
        await old.value
        #expect(model.items.map(\.key) == ["B-1", "B-2"], "the old page changed nothing")
    }

    /// A description whose first block alone is huge still previews within
    /// the budget, says it left something out, and expands whole.
    @Test func aHugeFirstBlockIsCutAndStillExpands() {
        let text = String(repeating: "word ", count: 50000)
        let blocks = [MarkdownBlock.paragraph(text)]
        let preview = JiraIssuePage.preview(blocks)
        #expect(preview.blocks.count == 1 && preview.blocks[0].textLength <= 601)
        #expect(preview.truncated, "Show More stays available for the rest")
        // expanded shows the blocks themselves, the paragraph intact.
        #expect(blocks[0] == .paragraph(text))
    }

    /// A short description previews whole and needs no Show More.
    @Test func aShortDescriptionIsNotTruncated() {
        let preview = JiraIssuePage.preview([.paragraph("Short."), .paragraph("Also short.")])
        #expect(preview.blocks.count == 2 && !preview.truncated)
    }

    /// Access is revoked after a good load: the tickets go, with their
    /// cursor, and a page asked for before the refusal changes nothing.
    @Test func aDeniedRefreshTakesTheTicketsAway() async {
        let pages = Pages()
        pages.answer(nil, Jira.Page(items: [item("A-1")], cursor: "c1"))
        pages.answer("c1", Jira.Page(items: [item("A-2")], cursor: nil))
        let model = JiraMineModel { try await pages.fetch($0) }
        await model.load()

        pages.hold("c1")
        let old = Task { await model.more() }
        while !pages.isWaiting("c1") {
            await Task.yield()
        }
        pages.refuse(nil, code: "jira_inaccessible")
        await model.load()
        #expect(model.items.isEmpty && model.cursor == nil && model.error?.code == "jira_inaccessible")

        pages.release("c1")
        await old.value
        #expect(model.items.isEmpty && model.cursor == nil, "the held page belongs to the denied generation")
    }

    /// A busy or unreachable Jira on refresh keeps the last good tickets,
    /// with the error the page shows above them.
    @Test func aBusyRefreshKeepsTheTickets() async {
        let pages = Pages()
        pages.answer(nil, Jira.Page(items: [item("A-1")], cursor: "c1"))
        let model = JiraMineModel { try await pages.fetch($0) }
        await model.load()

        pages.refuse(nil, code: "jira_busy", status: 503)
        await model.load()
        #expect(model.items.map(\.key) == ["A-1"] && model.cursor == "c1" && model.error?.code == "jira_busy")
    }

    /// A ticket page forgets what it read when Jira is denied or the
    /// ticket is gone; a transient failure keeps it.
    @Test func aTicketIsForgottenOnlyWhenItCannotBeRead() {
        func error(_ code: String, _ status: Int) -> EvError {
            EvError(status: status, code: code, message: "")
        }
        #expect(JiraIssuePage.forgets(error("jira_unconfigured", 409)))
        #expect(JiraIssuePage.forgets(error("jira_inaccessible", 403)))
        #expect(JiraIssuePage.forgets(error("not_found", 404)))
        #expect(!JiraIssuePage.forgets(error("jira_busy", 503)))
        #expect(!JiraIssuePage.forgets(error("", 0)))
    }

    /// A busy refresh while the next page is on its way changes nothing
    /// the page was asked under: the rows it belongs to are still the ones
    /// shown, so it lands when it comes, and no second ask is needed (#1498).
    @Test func aBusyRefreshDuringAPageStillPages() async {
        let pages = Pages()
        pages.answer(nil, Jira.Page(items: [item("A-1")], cursor: "c1"))
        pages.answer("c1", Jira.Page(items: [item("A-2")], cursor: nil))
        let model = JiraMineModel { try await pages.fetch($0) }
        await model.load()

        pages.hold("c1")
        let old = Task { await model.more() }
        while !pages.isWaiting("c1") {
            await Task.yield()
        }
        pages.refuse(nil, code: "jira_busy", status: 503)
        await model.load()
        #expect(model.items.map(\.key) == ["A-1"] && !model.refreshing, "the busy refresh kept the rows")
        pages.release("c1")
        await old.value
        #expect(model.items.map(\.key) == ["A-1", "A-2"] && model.cursor == nil && !model.pageFailed)
    }

    /// A retry of the old cursor that fails after a refresh brought a new
    /// one does not mark the new cursor as failed.
    @Test func anOldRetrysFailureIsNotTheNewCursors() async {
        let pages = Pages()
        pages.answer(nil, Jira.Page(items: [item("A-1")], cursor: "c1"))
        let model = JiraMineModel { try await pages.fetch($0) }
        await model.load()
        pages.failOnce("c1")
        await model.more()
        #expect(model.pageFailed)

        // a refresh starts, and is held; the person taps Try Again.
        pages.answer(nil, Jira.Page(items: [item("B-1")], cursor: "c2"))
        pages.hold("")
        let refresh = Task { await model.load() }
        while !pages.isWaiting("") {
            await Task.yield()
        }
        // while the refresh is out, Try Again asks for nothing: the rows
        // it would page may be about to go (#1498).
        await model.retry()
        #expect(!model.pageFailed)
        pages.release("")
        await refresh.value
        #expect(model.cursor == "c2" && model.items.map(\.key) == ["B-1"] && !model.pageFailed)
    }

    /// One huge bullet first is cut in the preview like a paragraph, so
    /// the folded row never parses all of it.
    @Test func aHugeFirstBulletIsCut() {
        let huge = String(repeating: "x", count: 50000)
        let blocks = MarkdownBlock.cached("- \(huge)\n- \(huge)\n")
        let preview = JiraIssuePage.preview(blocks)
        #expect(preview.blocks.count == 1 && preview.blocks[0].textLength <= 601 && preview.truncated)
    }

    /// The machine no longer taking the phone's token is a denial too.
    @Test func anUnauthorizedServerIsADenial() {
        #expect(Jira.denies(EvError(status: 401, code: "unauthorized", message: "")))
        #expect(!Jira.denies(EvError(status: 503, code: "jira_busy", message: "")))
    }

    /// A next page asked for while a refresh's first page is on its way
    /// belongs to the old rows. The refresh commits; the old page's late
    /// denial, even under the same cursor, does not wipe the new rows. A
    /// refresh that fails gives the old rows their next page back (#1498).
    @Test func aPageAskedDuringARefreshCannotTouchTheNewRows() async {
        let pages = Pages()
        pages.answer(nil, Jira.Page(items: [item("A-1")], cursor: "c"))
        let model = JiraMineModel { try await pages.fetch($0) }
        await model.load()
        #expect(model.items.map(\.key) == ["A-1"])

        pages.answer(nil, Jira.Page(items: [item("B-1")], cursor: "c"))
        pages.hold("")
        pages.hold("c")
        let refresh = Task { await model.load() }
        for _ in 0 ..< 1000 where !pages.isWaiting("") {
            await Task.yield()
        }
        let old = Task { await model.more() }
        for _ in 0 ..< 200 {
            await Task.yield()
        }
        pages.release("")
        await refresh.value
        pages.refuse("c", code: "jira_inaccessible")
        pages.release("c")
        await old.value
        #expect(model.items.map(\.key) == ["B-1"], "the old page's denial wiped the new rows")
        #expect(model.error == nil)
    }

    /// Control: a refresh that fails keeps the rows and their next page.
    @Test func aFailedRefreshGivesTheNextPageBack() async {
        let pages = Pages()
        pages.answer(nil, Jira.Page(items: [item("A-1")], cursor: "c"))
        pages.answer("c", Jira.Page(items: [item("A-2")]))
        let model = JiraMineModel { try await pages.fetch($0) }
        await model.load()
        pages.failOnce("")
        await model.load()
        #expect(model.items.map(\.key) == ["A-1"] && !model.refreshing)
        await model.more()
        #expect(model.items.map(\.key) == ["A-1", "A-2"])
    }

    /// A denial of the first page itself ends that refresh: the rows go,
    /// the error shows, and the refresh is no longer pending (#1498).
    @Test func aDeniedFirstPageEndsItsOwnRefresh() async {
        let pages = Pages()
        pages.answer(nil, Jira.Page(items: [item("A-1")], cursor: "c"))
        let model = JiraMineModel { try await pages.fetch($0) }
        await model.load()
        pages.refuse(nil, code: "jira_inaccessible")
        await model.load()
        #expect(model.items.isEmpty && model.error != nil && !model.refreshing)
    }

    /// An old page's denial lands while a newer refresh is on its way: the
    /// old rows go, and the refresh, newer than the denial, still lands
    /// its rows and ends its loading state (#1498).
    @Test func aNewerRefreshRecoversFromAnOlderPagesDenial() async {
        let pages = Pages()
        pages.answer(nil, Jira.Page(items: [item("A-1")], cursor: "c"))
        let model = JiraMineModel { try await pages.fetch($0) }
        await model.load()
        pages.hold("c")
        let old = Task { await model.more() }
        for _ in 0 ..< 1000 where !pages.isWaiting("c") {
            await Task.yield()
        }
        pages.answer(nil, Jira.Page(items: [item("B-1")], cursor: nil))
        pages.hold("")
        let refresh = Task { await model.load() }
        for _ in 0 ..< 1000 where !pages.isWaiting("") {
            await Task.yield()
        }
        pages.refuse("c", code: "jira_inaccessible")
        pages.release("c")
        await old.value
        #expect(model.items.isEmpty, "the denied rows went")
        pages.release("")
        await refresh.value
        #expect(model.items.map(\.key) == ["B-1"] && model.error == nil && !model.refreshing)
    }
}

/// A load given up on says nothing (#1679): no error, and the page stays
/// as it was before the load began.
@MainActor
struct JiraCancelledLoadTests {
    private final class Answers: Sendable {
        let cancel = OSAllocatedUnfairLock(initialState: false)

        func fetch(_: String?) async throws -> Jira.Page {
            if cancel.withLock({ $0 }) {
                throw URLError(.cancelled)
            }
            return Jira.Page(items: [item("A-1")])
        }
    }

    @Test func aCancelledFirstLoadLeavesTheSpinner() async {
        let answers = Answers()
        answers.cancel.withLock { $0 = true }
        let model = JiraMineModel(fetch: answers.fetch)
        await model.load()
        #expect(model.error == nil, "a cancellation is not an error to show")
        #expect(!model.loaded, "still loading, as before the load began")
        #expect(!model.refreshing)
    }

    @Test func aCancelledRefreshKeepsTheRowsWithoutAWarning() async {
        let answers = Answers()
        let model = JiraMineModel(fetch: answers.fetch)
        await model.load()
        answers.cancel.withLock { $0 = true }
        await model.load()
        #expect(model.items.map(\.key) == ["A-1"])
        #expect(model.error == nil)
        #expect(model.loaded && !model.refreshing)
    }

    @Test func aCancelledNextPageCanLoadAgainWithoutRetry() async {
        let cancelled = OSAllocatedUnfairLock(initialState: true)
        let model = JiraMineModel { cursor in
            guard cursor != nil else { return Jira.Page(items: [item("A-1")], cursor: "next") }
            if cancelled.withLock({ $0 }) {
                throw URLError(.cancelled)
            }
            return Jira.Page(items: [item("A-2")])
        }
        await model.load()
        await model.more()
        #expect(!model.pageFailed)
        #expect(model.items.map(\.key) == ["A-1"] && model.cursor == "next")

        cancelled.withLock { $0 = false }
        await model.more()
        #expect(model.items.map(\.key) == ["A-1", "A-2"] && model.cursor == nil)
    }
}
