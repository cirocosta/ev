@testable import AssistantKit
@testable import EvAssistant
import Observation
import Synchronization
import Testing

@MainActor struct PageTests {
    private let sample: SampleChapter
    private let book: Notebook
    private let page: Page

    init() async throws {
        let server = CatalogServer()
        sample = server.first
        let book = Notebook(daemon: Daemon(http: server))
        await book.refresh()
        page = try #require(book.page)
        self.book = book
    }

    private func observe(_ read: () -> Void) -> () -> Bool {
        let changed = Mutex(false)
        withObservationTracking(read) {
            changed.withLock { $0 = true }
        }
        return { changed.withLock { $0 } }
    }

    @Test func `text deltas update the thread without invalidating window controls`() async throws {
        var journal = try sample.journal()
        let start = #"{"seq":1,"type":"session","session":{\#(sample.identity),"cwd":"/Root"}}"#
        let bytes = sample.line(start + "\n" + sample.live)
        let initial = try #require(try journal.receive(lineage: sample.log, bytes: bytes))
        try await page.apply(.conversation(initial), from: book.daemon)
        page.draft.text = "unfinished"

        let workspace = Workspace()
        workspace.attach(book)
        let browser = try #require(workspace.browser)
        #expect(browser.canAsk)
        let threadChanged = observe { _ = page.view }
        let windowChanged = observe {
            _ = Workspace.Scope(book)
            _ = browser.current
            _ = browser.canAsk
            _ = book.savedDrafts
            _ = book.writable
            _ = page.turn
            _ = page.controller
            _ = page.endedTurns
            _ = page.hasUnfinishedChildren
            _ = page.tasks
        }

        let text = #"{"type":"text","text":{"turn":"a","offset":0,"delta":"hi"}}"#
        let next = try #require(try journal.receive(lineage: sample.log, bytes: sample.line(text)))
        try await page.apply(.conversation(next), from: book.daemon)
        #expect(page.view?.reply?.blocks == [.paragraph("hi")])
        #expect(threadChanged())
        #expect(!windowChanged())

        try await page.apply(.reconnecting(next), from: book.daemon)
        #expect(windowChanged())
        #expect(browser.current)
        #expect(!browser.canAsk)
        try await page.apply(.reconnecting(nil), from: book.daemon)
        #expect(!browser.current)
        #expect(Workspace.Scope(book) == nil)
        try await page.apply(.conversation(next), from: book.daemon)
        #expect(browser.canAsk)
        let close = sample.line(#"{"seq":2,"type":"close"}"#)
        let end = try #require(try journal.receive(lineage: sample.log, bytes: close))
        try await page.apply(.conversation(end), from: book.daemon)
        #expect(!browser.canAsk)
        #expect(book.savedDrafts.first === page.draft)
    }

    @Test func `page controls follow turn, ownership and worker transitions`() async throws {
        var journal = try sample.journal()
        let records = [
            sample.start,
            #"{"seq":2,"type":"turn.start","turn_start":{"id":"a"}}"#,
            sample.delegation(seq: 3, task: "Check the results"),
            sample.live,
        ]
        let running = try #require(try journal.receive(
            lineage: sample.log,
            bytes: sample.line(records.joined(separator: "\n")),
        ))
        try await page.apply(.conversation(running), from: book.daemon)
        #expect(page.turn == "a")
        #expect(page.endedTurns == 0)
        #expect(page.hasUnfinishedChildren)
        #expect(page.workspaceKey?.lineage == sample.log)
        #expect(page.tasks?.children.first?.id == sample.worker)
        #expect(page.tasks?.children.first?.finished == false)
        let tasksChanged = observe { _ = page.tasks }

        let control = sample.line(#"{"type":"control","control":{"client":"other"}}"#)
        let held = try #require(try journal.receive(lineage: sample.log, bytes: control))
        try await page.apply(.conversation(held), from: book.daemon)
        #expect(page.controller == "other")
        #expect(!tasksChanged())
        let child = sample.worker
        let done = [
            #"{"seq":4,"type":"turn.end","turn_end":{"id":"a","status":"done"}}"#,
            #"{"seq":5,"type":"delegation","delegation":{"action":"update","child":"\#(child)","status":"done"}}"#,
        ]
        let ended = try #require(try journal.receive(
            lineage: sample.log,
            bytes: sample.line(done.joined(separator: "\n")),
        ))
        try await page.apply(.conversation(ended), from: book.daemon)
        #expect(page.turn == nil)
        #expect(page.endedTurns == 1)
        #expect(!page.hasUnfinishedChildren)
        #expect(tasksChanged())
        #expect(page.tasks?.children.first?.finished == true)
        try await page.apply(.reconnecting(nil), from: book.daemon)
        #expect(page.tasks == nil)
        #expect(page.controller.isEmpty)
        #expect(page.endedTurns == nil)
        #expect(page.workspaceKey == nil)
    }

    @Test(arguments: [true, false])
    func `a reconnect can replace an unread change of control`(wasHeld: Bool) async throws {
        let daemon = book.daemon
        let before = wasHeld ? daemon.client : "other"
        let after = wasHeld ? "other" : daemon.client
        func live(_ client: String) -> String {
            #"{"type":"live","live":{"lineage":"\#(sample.log)","controller":"\#(client)"}}"#
        }

        var journal = try sample.journal()
        let replay = sample.line(sample.start + "\n" + live(before))
        let initial = try #require(try journal.receive(lineage: sample.log, bytes: replay))
        try await page.apply(.conversation(initial), from: daemon)
        #expect(await daemon.control.held.contains(page.target) == wasHeld)

        let change = sample.line(#"{"type":"control","control":{"client":"\#(after)"}}"#)
        let latest = try #require(try journal.receive(lineage: sample.log, bytes: change))
        try await page.apply(.reconnecting(latest), from: daemon)
        #expect(!book.writable)
        _ = journal.reconnect()
        let next = try #require(try journal.receive(lineage: sample.log, bytes: sample.line(live(after))))
        try await page.apply(.conversation(next), from: daemon)
        #expect(await daemon.control.held.contains(page.target) == !wasHeld)
    }

    @Test func `the page rejects both kinds of updates for a different chapter`() async throws {
        let otherChapter = SampleChapter()
        var journal = try otherChapter.journal()
        let records = [otherChapter.start, otherChapter.live].joined(separator: "\n")
        let other = try #require(try journal.receive(lineage: otherChapter.log, bytes: otherChapter.line(records)))
        for update in [FollowUpdate.reconnecting(other), .conversation(other)] {
            await #expect(throws: DaemonError.self) {
                try await page.apply(update, from: book.daemon)
            }
            #expect(page.view == nil)
            #expect(!page.connected)
            #expect(!page.reconnecting)
        }
    }
}
