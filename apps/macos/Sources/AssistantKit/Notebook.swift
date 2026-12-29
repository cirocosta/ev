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

    package func read(from daemon: Daemon) async {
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
                    if modelReceipt != nil {
                        checkModel()
                    }
                    reconnecting = false
                    connected = !current.closed
                }
            }
        } catch is CancellationError {
            return
        } catch {
            failure = error.localizedDescription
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
    package private(set) var selection: AssistantID = .primary
    package private(set) var page: Page?
    package private(set) var opening = false
    package private(set) var loading = false
    package private(set) var suspended = false
    package var notice: String?
    package private(set) var outboxNotice: String?

    // Two app instances can have different unconfirmed messages for
    // one chapter. The last draft viewed for that chapter comes first.
    private var drafts: [Draft] = []
    @ObservationIgnored private var restored: DaemonInfo.Owner?
    @ObservationIgnored private var chapters: [AssistantID: Chapter] = [:]
    @ObservationIgnored private var generation = 0

    package init(daemon: Daemon = Daemon()) {
        self.daemon = daemon
        let root = URL(filePath: daemon.socket).deletingLastPathComponent()
        outbox = Outbox(directory: root.appending(path: "assistant-outbox"))
    }

    package var title: String {
        switch selection {
        case .primary: "ev"
        case .named: profile?.name ?? "Assistant unavailable"
        }
    }

    package var profile: Profile? {
        guard case let .named(id) = selection else { return nil }
        return catalog?.named.first { $0.config.id == id }?.config
    }

    package var latest: Chapter? {
        catalog?.chapter(for: selection)
    }

    package var newer: Chapter? {
        guard let current = page?.chapter, let latest, latest.id != current.id else { return nil }
        return latest
    }

    package var unavailable: Bool {
        if case .named = selection, profile == nil {
            return true
        }
        return false
    }

    package var writable: Bool {
        guard !suspended, !unavailable, let page, page.connected, let latest else { return false }
        return page.target.assistant == selection && page.target.session == latest.id &&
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

    private func restore(_ owner: DaemonInfo.Owner, token: Int) async {
        guard owner != restored else { return }
        do {
            let contents = try await outbox.load(for: owner)
            guard generation == token, !Task.isCancelled else { return }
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
            if generation == token {
                outboxNotice = "Could not load saved messages. \(error.localizedDescription)"
            }
        }
    }

    /// Periodic discovery only reads the catalog. Never follow a replacement
    /// host or change the target of an open draft as a side effect.
    package func refresh(acceptChange: Bool = false) async {
        guard !suspended || acceptChange else { return }
        generation += 1
        let token = generation
        loading = true
        defer {
            if token == generation {
                loading = false
            }
        }
        do {
            let new = try await daemon.catalog(reusing: catalog)
            guard !Task.isCancelled, token == generation else { return }
            if let old = catalog?.host.owner, old != new.host.owner, !acceptChange {
                suspended = true
                page = nil
                notice = "The server or account changed. Reconnect to see its assistants."
                return
            }
            await restore(new.host.owner, token: token)
            guard !Task.isCancelled, token == generation else { return }
            apply(new)
        } catch is CancellationError {
            return
        } catch {
            guard token == generation else { return }
            notice = error.localizedDescription
        }
    }

    private func apply(_ new: Catalog) {
        if catalog?.host.owner != new.host.owner {
            chapters.removeAll()
            selection = .primary
            page = nil
        }
        suspended = false
        if catalog != new {
            catalog = new
        }
        notice = nil
        if page == nil, let chapter = latest {
            show(chapter)
        }
    }

    package func select(_ id: AssistantID) {
        guard !suspended, let catalog, selection != id else { return }
        if case let .named(key) = id, !catalog.named.contains(where: { $0.config.id == key }) {
            return
        }
        selection = id
        notice = nil
        page = nil
        if let chapter = chapters[id] ?? latest {
            show(chapter)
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

    private func show(_ chapter: Chapter, using saved: Draft? = nil) {
        guard !suspended, chapter.owner == selection, let domain = catalog?.host.owner else { return }
        let target = Target(domain: domain, chapter: chapter)
        let draft = saved ?? drafts.first { $0.target == target } ?? Draft(target: target, outbox: outbox)
        guard draft.target == target else { return }
        // A late send or upload still owns its original draft.
        drafts.removeAll {
            $0 === draft || (!$0.busy && !$0.uploading && $0.pending == nil && !$0.hasContent && $0.text.isEmpty)
        }
        drafts.insert(draft, at: 0)
        chapters[selection] = chapter
        page = Page(chapter: chapter, draft: draft)
        notice = nil
    }

    /// Lookup only. Opening an assistant here could create a new chapter.
    package func reveal(_ draft: Draft) async throws {
        guard !opening, savedDrafts.contains(where: { $0 === draft }) else {
            throw DaemonError.invalid("This draft is no longer available.")
        }
        opening = true
        defer { opening = false }
        let chapter = try await daemon.chapter(for: draft.target)
        guard !Task.isCancelled, savedDrafts.contains(where: { $0 === draft }) else {
            throw DaemonError.invalid("This draft is no longer available.")
        }
        selection = chapter.owner
        show(chapter, using: draft)
    }

    package func open() async {
        guard let domain = catalog?.host.owner, !opening, !suspended, !unavailable else { return }
        let selected = selection
        let original = page?.id
        opening = true
        defer { opening = false }
        do {
            let chapter = try await daemon.open(selected, on: domain)
            await refresh()
            guard selection == selected, domain == catalog?.host.owner, original == page?.id,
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
            guard chapter.id == id, chapter.owner == page.target.assistant,
                  chapter.number < page.chapter.number, chapter.status == "closed"
            else { throw DaemonError.invalid("The earlier chapter could not be verified.") }
            if page === self.page {
                show(chapter)
            }
        } catch {
            if page === self.page {
                notice = error.localizedDescription
            }
        }
    }
}
