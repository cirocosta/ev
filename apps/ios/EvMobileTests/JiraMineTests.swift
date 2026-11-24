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
}
