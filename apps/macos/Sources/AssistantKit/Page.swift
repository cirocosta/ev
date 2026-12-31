import EvKit
import Foundation
import Observation

/// One reader and model selection for a particular chapter. The last
/// snapshot can stay on screen during a reconnect, but cannot authorize
/// a write until the reader reaches a live boundary again.
@MainActor @Observable
package final class Page: Identifiable {
    package let chapter: Chapter
    package let draft: Draft
    package let id = UUID()
    package var target: Target {
        draft.target
    }

    /// The thread observes the whole snapshot. Keep window controls on
    /// equatable values so a text delta only invalidates the thread.
    package private(set) var view: Conversation? {
        didSet {
            let snapshot = view
            workspaceKey = snapshot.map(WorkspaceKey.init)
            turn = snapshot?.turn
            endedTurns = snapshot?.endedTurns
            controller = snapshot?.controller ?? ""
            closed = snapshot?.closed == true
            hasUnfinishedChildren = snapshot?.hasUnfinishedChildren == true
            tasks = snapshot.map(Tasks.init)
        }
    }

    package private(set) var workspaceKey: WorkspaceKey?
    package private(set) var turn: String?
    package private(set) var endedTurns: Int?
    package private(set) var controller = ""
    package private(set) var closed = false
    package private(set) var hasUnfinishedChildren = false
    package private(set) var tasks: Tasks?

    /// A polling task can outlive many replies. Share the journal's
    /// copy-on-write collections without retaining the message history.
    package struct Tasks: Equatable {
        package let lineage: String
        package let children: [LinkedChild]
        package let reports: [String: String]
        package let goal: Goal?
        package let checklist: Checklist?

        init(_ view: Conversation) {
            lineage = view.lineage
            children = view.children
            reports = view.reports
            goal = view.goal
            checklist = view.checklist
        }
    }

    private enum Connection: Equatable {
        case offline, live, reconnecting, failed(String)
    }

    private var connection = Connection.offline
    package var connected: Bool {
        connection == .live
    }

    package var reconnecting: Bool {
        connection == .reconnecting
    }

    package var failure: String? {
        if case let .failed(message) = connection {
            return message
        }
        return nil
    }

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
        connection = .offline
        defer {
            if connected || reconnecting {
                connection = .offline
            }
        }
        do {
            for try await update in daemon.follow(domain: target.domain, chapter: chapter) {
                try Task.checkCancellation()
                try await apply(update, from: daemon)
                if first, view != nil {
                    first = false
                    ready()
                }
            }
        } catch is CancellationError {
            return
        } catch {
            guard !Task.isCancelled else { return }
            connection = .failed(error.localizedDescription)
            if first {
                ready()
            }
        }
    }

    func apply(_ update: FollowUpdate, from daemon: Daemon) async throws {
        switch update {
        case let .reconnecting(lastLive):
            if let lastLive, lastLive.target != target {
                throw DaemonError.invalid("Different chapter.")
            }
            view = lastLive
            connection = .reconnecting
        case let .conversation(current):
            guard current.target == target else { throw DaemonError.invalid("Different chapter.") }
            // A reconnect can replace an unread control event. Reconcile
            // the release list on the first live frame even if the cached
            // controller already matches it.
            if !connected || controller != current.controller || current.closed {
                await daemon.control.update(target, held: !current.closed && current.controller == daemon.client)
                try Task.checkCancellation()
            }
            // A live boundary after a reconnect confirms the current settings
            // even if the command never reached the server.
            if !connected || displayedModel != current.settings {
                displayedModel = current.settings
                modelError = nil
            }
            view = current
            checkModel()
            connection = current.closed ? .offline : .live
        }
        if let view {
            draft.updateQuestion(in: view)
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
