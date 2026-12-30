import EvKit
import Foundation
import Observation

@MainActor @Observable
package final class Page: Identifiable {
    package let chapter: Chapter
    package let draft: Draft
    package let id = UUID()
    package var target: Target {
        draft.target
    }

    package private(set) var view: Conversation?
    package private(set) var connected = false
    package private(set) var reconnecting = false
    package private(set) var failure: String?
    /// Keep the editor mounted during a journal reset. Only a live view
    /// authorizes a write, even while the last selection is still visible.
    package private(set) var displayedModel: ModelSelection?
    package private(set) var changingModel = false
    package enum ModelIssue: Equatable {
        case notice(String)
        case unconfirmed
    }

    package private(set) var modelError: ModelIssue?
    @ObservationIgnored private var modelReceipt: ModelReceipt?

    private struct ModelReceipt {
        let selection: ModelSelection
        let through: UInt64
        let lineage: String
    }

    init(chapter: Chapter, draft: Draft) {
        self.chapter = chapter
        self.draft = draft
    }

    package func read(from daemon: Daemon, ready: () -> Void = {}) async {
        var first = true
        defer { connected = false }
        do {
            for try await update in daemon.follow(domain: target.domain, chapter: chapter) {
                try Task.checkCancellation()
                switch update {
                case let .reconnecting(lastLive):
                    view = lastLive
                    reconnecting = true
                    connected = false
                case let .conversation(current):
                    guard current.target == target else { throw DaemonError.invalid("Different chapter.") }
                    if view?.controller != current.controller || current.closed {
                        await daemon.control.update(
                            target,
                            held: !current.closed && current.controller == daemon.client,
                        )
                        try Task.checkCancellation()
                    }
                    // A live boundary after a reconnect confirms the current
                    // settings even if the command never reached the server.
                    if !connected || displayedModel != current.settings {
                        displayedModel = current.settings
                        modelError = nil
                    }
                    view = current
                    checkModel()
                    reconnecting = false
                    connected = !current.closed
                }
                guard let view else { continue }
                draft.updateQuestion(in: view)
                if first {
                    first = false
                    ready()
                }
            }
        } catch is CancellationError {
            return
        } catch {
            guard !Task.isCancelled else { return }
            failure = error.localizedDescription
            if first {
                ready()
            }
        }
    }

    package func dismissModelError() {
        if case .notice = modelError {
            modelError = nil
        }
    }

    /// Keep a write on its original page even if the popover closes.
    package func changeModel(from displayed: ModelSelection, to next: ModelSelection, in book: Notebook) async {
        guard book.page === self, book.writable, let view, !view.closed, !changingModel,
              view.controller.isEmpty || view.controller == book.daemon.client else { return }
        guard displayed == view.settings else {
            modelError = .notice("The model or effort changed. Choose again.")
            return
        }
        guard next != displayed else { return }
        changingModel = true
        modelError = nil
        do {
            let seq = try await book.daemon.configure(target, from: displayed, to: next)
            modelReceipt = ModelReceipt(selection: next, through: seq, lineage: view.lineage)
            checkModel()
        } catch {
            changingModel = false
            guard self.view?.settings != next else { return }
            switch error {
            case let DaemonError.refused(status, _, _, message) where (400 ..< 500).contains(status) && status != 408:
                modelError = .notice(message)
            default:
                // A lost reply may follow a committed change. Never replay it.
                modelError = .unconfirmed
            }
        }
    }

    /// The receipt is a high-water mark. The journal can arrive before
    /// the receipt or include a newer selection from another client.
    private func checkModel() {
        guard let receipt = modelReceipt, let view,
              view.cursor >= receipt.through || view.lineage != receipt.lineage || view.closed else { return }
        modelReceipt = nil
        changingModel = false
        if view.settings != receipt.selection {
            modelError = .notice("The settings changed again. Showing the current model and effort.")
        }
    }
}

@MainActor @Observable
package final class Notebook {
    package let daemon: Daemon
    let outbox: Outbox
    var pendingQuestions: [QuestionSend] = []
    var sendingQuestion: String?
    var questionBusy = false
    package private(set) var catalog: Catalog?
    package private(set) var selection: ConversationID = .primary
    package private(set) var lastAssistant: ConversationID = .primary
    package private(set) var page: Page?
    package private(set) var pending: Page?
    package var requestedPage: Page? {
        pending ?? page
    }

    package private(set) var opening = false
    package var loading: Bool {
        refreshTask != nil
    }

    package internal(set) var editingLabels = false
    package private(set) var suspended = false
    package var notice: String?
    package private(set) var outboxNotice: String?

    // Two app instances can have different unconfirmed messages for
    // one chapter. The last draft viewed for that chapter comes first.
    private var drafts: [Draft] = []
    @ObservationIgnored private var restored: DaemonInfo.Owner?
    @ObservationIgnored private var chapters: [ConversationID: Chapter] = [:]
    private var refreshTask: Task<Void, Never>?

    package init(daemon: Daemon = Daemon()) {
        self.daemon = daemon
        let root = URL(filePath: daemon.socket).deletingLastPathComponent()
        outbox = Outbox(directory: root.appending(path: "assistant-outbox"))
    }

    package var title: String {
        switch selection {
        case .primary: "ev"
        case .named: profile?.name ?? "Assistant unavailable"
        case .session: item?.name ?? "Session unavailable"
        }
    }

    package var item: ConversationItem? {
        catalog?[selection]
    }

    package var recipient: String {
        selection.isSession ? "ev" : title
    }

    package var profile: Profile? {
        catalog?.profile(for: selection)
    }

    package var latest: Chapter? {
        catalog?.chapter(for: selection)
    }

    package var newer: Chapter? {
        guard let current = page?.chapter, let latest, latest.id != current.id else { return nil }
        return latest
    }

    package var unavailable: Bool {
        selection != .primary && item == nil
    }

    package var writable: Bool {
        guard !suspended, pending == nil, item?.archived == false, let page, page.connected, let latest,
              latest.status != "closed", latest.status != "provisioning" else { return false }
        return page.target.conversation == selection && page.target.session == latest.id &&
            page.target.incarnation == latest.incarnation && page.target.domain == catalog?.host.owner
    }

    package var savedDrafts: [Draft] {
        guard let owner = catalog?.host.owner, !suspended else { return [] }
        return drafts.filter { draft in
            guard draft.target.domain == owner else { return false }
            if draft.pending != nil, !draft.needsControl {
                return draft.notice != nil
            }
            return (draft !== page?.draft || page?.view?.closed == true || newer != nil) && draft.hasContent
        }
    }

    private func restore(_ owner: DaemonInfo.Owner) async {
        guard owner != restored else { return }
        do {
            let contents = try await outbox.load(for: owner)
            let existing = Set(drafts.compactMap { $0.pending?.id })
            for saved in contents.messages where !existing.contains(saved.input.id) {
                drafts.append(Draft(restoring: saved, outbox: outbox))
            }
            let saved = Set(pendingQuestions.map(\.id))
            pendingQuestions.append(contentsOf: contents.questions.filter { !saved.contains($0.id) })
            restored = owner
            outboxNotice = contents.unreadable == 0 ? nil :
                "Some saved messages could not be read in \(outbox.directory.path)."
        } catch {
            outboxNotice = "Could not load saved messages. \(error.localizedDescription)"
        }
    }

    /// Polls join the current read. A write needs a read that started
    /// after its receipt, even if an earlier poll is still in flight.
    package func refresh(acceptChange: Bool = false, afterWrite: Bool = false) async {
        if afterWrite {
            await refreshTask?.value
        }
        guard !suspended || acceptChange else { return }
        if let refreshTask {
            await refreshTask.value
            return
        }
        let task = Task {
            defer { refreshTask = nil }
            await discover(acceptChange: acceptChange)
        }
        refreshTask = task
        await task.value
    }

    private func discover(acceptChange: Bool) async {
        do {
            let new = try await daemon.catalog(reusing: catalog)
            if let old = catalog?.host.owner, old != new.host.owner, !acceptChange {
                suspended = true
                pending = nil
                page = nil
                notice = "The server or account changed. Reconnect to see its conversations."
                return
            }
            await restore(new.host.owner)
            apply(new)
        } catch is CancellationError {
            return
        } catch {
            notice = error.localizedDescription
        }
    }

    private func apply(_ new: Catalog) {
        if catalog?.host.owner != new.host.owner {
            chapters.removeAll()
            selection = .primary
            lastAssistant = .primary
            pending = nil
            page = nil
        }
        if new[lastAssistant] == nil {
            lastAssistant = .primary
        }
        suspended = false
        if catalog != new {
            catalog = new
        }
        notice = nil
        if let pending, new[pending.chapter.owner] == nil {
            self.pending = nil
            reload()
        }
        if page == nil, let chapter = latest {
            show(chapter)
        }
    }

    /// A user-initiated switch follows the destination immediately. Keep
    /// the outgoing title and transcript together until the first update.
    package func navigate(to id: ConversationID) {
        guard !suspended, let item = catalog?[id], (pending?.chapter.owner ?? selection) != id else { return }
        if let chapter = chapters[id] ?? item.chapter, page?.view != nil {
            pending = makePage(chapter)
        } else {
            select(id)
        }
    }

    package func present(_ candidate: Page) {
        guard pending === candidate, !suspended, catalog?.host.owner == candidate.target.domain,
              catalog?[candidate.chapter.owner] != nil else { return }
        install(candidate)
    }

    package func select(_ id: ConversationID) {
        guard !suspended, let item = catalog?[id], selection != id || pending != nil else { return }
        if let chapter = chapters[id] ?? item.chapter {
            show(chapter)
        } else {
            pending = nil
            selection = id
            lastAssistant = id
            notice = nil
            page = nil
        }
    }

    package func showLatest() {
        if let latest {
            show(latest)
        }
    }

    package func reload() {
        if let chapter = page?.chapter {
            show(chapter)
        }
    }

    private func makePage(_ chapter: Chapter, using saved: Draft? = nil) -> Page? {
        guard !suspended, let domain = catalog?.host.owner else { return nil }
        let target = Target(domain: domain, chapter: chapter)
        let draft = saved ?? drafts.first { $0.target == target } ?? Draft(target: target, outbox: outbox)
        guard draft.target == target else { return nil }
        return Page(chapter: chapter, draft: draft)
    }

    private func show(_ chapter: Chapter, using saved: Draft? = nil) {
        if let next = makePage(chapter, using: saved) {
            install(next)
        }
    }

    private func install(_ next: Page) {
        pending = nil
        selection = next.chapter.owner
        let draft = next.draft
        // A late send or upload still owns its original draft.
        drafts.removeAll { $0 === draft || $0.canDiscard }
        drafts.insert(draft, at: 0)
        if !selection.isSession {
            lastAssistant = selection
            chapters[selection] = next.chapter
        }
        page = next
        notice = nil
    }

    /// Lookup only. Opening an assistant here could create a new chapter.
    package func reveal(_ draft: Draft) async throws {
        guard !opening, savedDrafts.contains(where: { $0 === draft }) else {
            throw DaemonError.invalid("This draft is no longer available.")
        }
        opening = true
        defer { opening = false }
        let original = page
        let chapter = try await daemon.chapter(for: draft.target)
        guard !Task.isCancelled, original === page, pending == nil, savedDrafts.contains(where: { $0 === draft }) else {
            throw DaemonError.invalid("This draft is no longer available.")
        }
        show(chapter, using: draft)
    }

    package func open() async {
        guard let domain = catalog?.host.owner, !opening, !suspended, !unavailable, !selection.isSession else { return }
        let selected = selection
        let original = page?.id
        opening = true
        defer { opening = false }
        do {
            let chapter = try await daemon.open(selected, on: domain)
            await refresh(afterWrite: true)
            guard pending == nil, selection == selected, domain == catalog?.host.owner, original == page?.id,
                  latest?.id == chapter.id, latest?.incarnation == chapter.incarnation else { return }
            show(chapter)
        } catch {
            if selection == selected, domain == catalog?.host.owner, original == page?.id {
                notice = "Could not confirm the open. Reload the list. \(error.localizedDescription)"
            }
        }
    }

    package func previous() async {
        guard let page, let id = page.chapter.previous, !opening, !suspended else { return }
        opening = true
        defer { opening = false }
        do {
            try await daemon.verify(page.target.domain)
            let chapter: Chapter = try await daemon.read("/v1/sessions/\(id)")
            guard chapter.id == id, chapter.owner == page.target.conversation,
                  let earlier = chapter.number, let current = page.chapter.number,
                  earlier < current, chapter.status == "closed"
            else { throw DaemonError.invalid("The earlier chapter could not be verified.") }
            if page === self.page, pending == nil {
                show(chapter)
            }
        } catch {
            if page === self.page {
                notice = error.localizedDescription
            }
        }
    }
}
