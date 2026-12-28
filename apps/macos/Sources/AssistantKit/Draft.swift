import EvKit
import Foundation
import Observation

/// Owned by a chapter, never by the current selection. A late response
/// finishes here even if the window now shows another assistant.
@MainActor @Observable
package final class Draft {
    package let target: Target
    package var text = ""
    package var attachments: [Attachment] = []
    package private(set) var pending: Submission?
    package private(set) var busy = false
    package private(set) var needsControl = false
    package private(set) var canRetry = false
    private var attemptedTransfer = false
    package var notice: String?

    package var hasContent: Bool {
        !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !attachments.isEmpty
    }

    package init(target: Target) {
        self.target = target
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
            pending = input
            attemptedTransfer = false
            await deliver(input, via: daemon, takingControl: false)
        } catch {
            notice = error.localizedDescription
        }
    }

    package func confirm(_ view: Conversation, via daemon: Daemon) async {
        guard !busy, let input = pending, needsControl || canRetry, !view.closed,
              input.text == text, input.attachments == attachments,
              view.target == input.target, view.planning == input.planning, view.lineage == input.lineage
        else { return }
        await deliver(input, via: daemon, takingControl: needsControl)
    }

    private func deliver(_ input: Submission, via daemon: Daemon, takingControl: Bool) async {
        let retry = canRetry
        attemptedTransfer = takingControl
        busy = true
        needsControl = false
        canRetry = false
        notice = nil
        defer { busy = false }
        let result = await daemon.submit(input, takeControl: takingControl)
        switch result {
        case .accepted:
            finish(input)
        case .needsControl where !retry:
            needsControl = true
        case let .refused(detail) where !retry:
            pending = nil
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

    private func finish(_ input: Submission) {
        if input.text == text, input.attachments == attachments {
            text = ""
            attachments.removeAll()
        }
        pending = nil
        needsControl = false
        canRetry = false
        notice = nil
    }

    package func check(via daemon: Daemon) async {
        guard let input = pending, !busy, !needsControl else { return }
        busy = true
        canRetry = false
        defer { busy = false }
        do {
            switch try await daemon.status(of: input) {
            case .discarded:
                pending = nil
                notice = "The server discarded this message. Your draft is still here."
            case .queued, .delivered, .consumed:
                finish(input)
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
        guard !attemptedTransfer else {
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
            notice = "The server has no receipt yet. Retry uses the same message ID."
        } catch {
            notice = "Could not verify the original chapter. \(error.localizedDescription)"
        }
    }

    /// Return a refused send to the editor. For an unknown outcome the UI
    /// asks for confirmation before it lets go of the original input ID.
    package func edit() {
        guard !busy else { return }
        pending = nil
        needsControl = false
        canRetry = false
        notice = nil
    }
}
