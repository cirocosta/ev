import EvKit
import Foundation
import Observation

/// Owned by a chapter, never by the current selection. A late response
/// finishes here even if the window now shows another assistant.
@MainActor @Observable
package final class Draft: Identifiable {
    package let target: Target
    package var text = ""
    package var attachments: [Attachment] = []
    private let outbox: Outbox
    private var outbound: SavedSend?
    package var pending: Submission? {
        outbound?.input
    }

    package private(set) var busy = false
    package private(set) var needsControl = false
    package private(set) var canRetry = false
    package var notice: String?

    package var hasContent: Bool {
        !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !attachments.isEmpty
    }

    init(target: Target, outbox: Outbox) {
        self.target = target
        self.outbox = outbox
    }

    convenience init(restoring saved: SavedSend, outbox: Outbox) {
        self.init(target: saved.input.target, outbox: outbox)
        outbound = saved
        text = saved.input.text
        attachments = saved.input.attachments
        notice = "Delivery is unconfirmed. Check the status before sending again."
    }

    package func attach(_ file: URL, via daemon: Daemon) async {
        guard pending == nil, !busy, attachments.count < 8 else { return }
        busy = true
        notice = nil
        defer { busy = false }
        do {
            try await attachments.append(daemon.upload(file, to: target))
        } catch {
            notice = error.localizedDescription
        }
    }

    package func send(_ view: Conversation, via daemon: Daemon) async {
        guard view.target == target, pending == nil, !busy else { return }
        do {
            let input = try Submission(view, text: text, attachments: attachments)
            await deliver(input, via: daemon, takingControl: false)
        } catch {
            notice = error.localizedDescription
        }
    }

    /// Check the live chapter again. A saved receipt lookup says nothing
    /// about a later reconnect or a change of Plan mode.
    package func restriction(in view: Conversation) -> String? {
        guard let input = pending, !view.closed, view.target == input.target,
              input.text == text, input.attachments == attachments
        else { return "This draft or chapter changed. Review the conversation before sending." }
        if view.lineage != input.lineage {
            return "The chapter history changed. Check the conversation before sending a new message."
        }
        if view.question != nil {
            return "Answer or decline the question before sending this draft."
        }
        if view.planning != input.planning {
            return input.planning
                ? "This message requires Plan mode. The chapter has left Plan mode."
                : "This chapter entered Plan mode. The original message requires Plan mode to be off."
        }
        return nil
    }

    package func confirm(_ view: Conversation, via daemon: Daemon) async {
        guard !busy, let input = pending, needsControl || canRetry, restriction(in: view) == nil
        else { return }
        await deliver(input, via: daemon, takingControl: needsControl)
    }

    private func deliver(_ input: Submission, via daemon: Daemon, takingControl: Bool) async {
        let retry = canRetry
        busy = true
        needsControl = false
        canRetry = false
        notice = nil
        defer { busy = false }
        let saved = SavedSend(input: input, takingControl: takingControl)
        outbound = saved
        do {
            try await outbox.prepare(saved, retry: retry)
        } catch {
            if !retry {
                outbound = nil
            }
            notice = "Could not save the message. No request sent. \(error.localizedDescription)"
            return
        }
        let result = await daemon.submit(input, takeControl: takingControl)
        switch result {
        case .accepted:
            guard await remove(saved) else { return }
            finish(input)
        case .needsControl where !retry:
            guard await remove(saved) else { return }
            needsControl = true
        case let .refused(detail) where !retry:
            guard await remove(saved) else { return }
            outbound = nil
            notice = detail
        case .needsControl:
            notice = "Another client has control. The original delivery is still unconfirmed."
        case let .refused(detail):
            notice = "Delivery is unconfirmed. \(detail)"
        default:
            // A refusal on retry cannot settle the earlier send.
            notice = "Delivery is unconfirmed. Check the original message before sending again."
        }
    }

    private func remove(_ saved: SavedSend) async -> Bool {
        do {
            try await outbox.remove(saved)
            return true
        } catch {
            notice = "Could not remove the saved copy. \(error.localizedDescription)"
            return false
        }
    }

    private func finish(_ input: Submission) {
        if input.text == text, input.attachments == attachments {
            text = ""
            attachments.removeAll()
        }
        outbound = nil
        needsControl = false
        canRetry = false
        notice = nil
    }

    package func check(via daemon: Daemon) async {
        guard let saved = outbound, !busy, !needsControl else { return }
        busy = true
        canRetry = false
        defer { busy = false }
        do {
            let status = try await daemon.status(of: saved.input)
            guard await remove(saved) else { return }
            switch status {
            case .discarded:
                outbound = nil
                notice = "The server discarded this message. Your draft is still here."
            case .queued, .delivered, .consumed:
                finish(saved.input)
            }
        } catch DaemonError.refused(404, _, _, _) {
            await missingReceipt(via: daemon)
        } catch {
            notice = "Could not confirm delivery. \(error.localizedDescription)"
        }
    }

    private func missingReceipt(via daemon: Daemon) async {
        // A missing session and a missing input both return 404. A
        // transfer must never be repeated or downgraded to a normal send.
        guard outbound?.takingControl == false else {
            notice = "No receipt yet. Check the conversation before sending again."
            return
        }
        do {
            let chapter = try await daemon.chapter(for: target)
            guard chapter.status != "closed" else {
                notice = "This chapter has closed. Check the conversation before sending again."
                return
            }
            canRetry = true
            notice = "No receipt yet. Review the original chapter before sending again."
        } catch {
            notice = "Could not verify the original chapter. \(error.localizedDescription)"
        }
    }

    /// Return a refused send to the editor. For an unknown outcome the UI
    /// asks for confirmation before it lets go of the original input ID.
    package func edit(discard: Bool = false) async {
        guard !busy else { return }
        busy = true
        defer { busy = false }
        if let saved = outbound, !needsControl {
            guard await remove(saved) else { return }
        }
        outbound = nil
        if discard {
            text = ""
            attachments = []
        }
        needsControl = false
        canRetry = false
        notice = nil
    }
}
