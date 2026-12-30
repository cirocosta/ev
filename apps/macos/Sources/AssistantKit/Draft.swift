import EvKit
import Foundation
import Observation

/// An unfinished answer belongs to a single question in one stream.
/// A new page can reuse it after replaying that same question.
@MainActor @Observable
package final class AnswerDraft: Identifiable {
    package let question: Question
    package var replies: [Int: Reply] = [:]
    private let lineage: String
    private let turn: String?

    init(_ question: Question, in view: Conversation) {
        self.question = question
        lineage = view.lineage
        turn = view.turn
    }

    package func matches(_ view: Conversation) -> Bool {
        !view.closed && view.lineage == lineage && view.turn == turn && view.question == question
    }
}

/// Owned by a chapter, never by the current selection. A late response
/// finishes here even if the window now shows another assistant.
@MainActor @Observable
package final class Draft: Identifiable {
    package let target: Target
    package var text = ""
    package var attachments: [Attachment] = []
    package private(set) var references: [FileReference] = []
    private let outbox: Outbox
    private var outbound: SavedSend?
    package var pending: Submission? {
        outbound?.input
    }

    package private(set) var busy = false
    package private(set) var needsControl = false
    package private(set) var canRetry = false
    package var notice: String?
    package private(set) var answer: AnswerDraft?

    func updateQuestion(in view: Conversation) {
        guard view.target == target else { return }
        if let question = view.question, !view.closed {
            if answer?.matches(view) != true {
                answer = AnswerDraft(question, in: view)
            }
        } else if answer != nil {
            answer = nil
        }
    }

    package var hasContent: Bool {
        !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !attachments.isEmpty || !references.isEmpty
    }

    var canDiscard: Bool {
        !busy && !uploading && pending == nil && text.isEmpty && attachments.isEmpty && references.isEmpty &&
            answer?.replies.values.contains { !$0.text.isEmpty || !$0.options.isEmpty } != true
    }

    package var message: String {
        Submission.compose(text, references)
    }

    @discardableResult
    package func add(_ file: FileReference) -> Bool {
        guard pending == nil, !busy, FileReference.valid(file.path), (file.lines?.lowerBound ?? 1) > 0 else {
            return false
        }
        if !references.contains(file) {
            references.append(file)
        }
        return true
    }

    package func remove(_ file: FileReference) {
        guard pending == nil, !busy else { return }
        references.removeAll { $0 == file }
    }

    init(target: Target, outbox: Outbox) {
        self.target = target
        self.outbox = outbox
    }

    convenience init(restoring saved: SavedSend, outbox: Outbox) {
        self.init(target: saved.input.target, outbox: outbox)
        outbound = saved
        text = saved.input.draftText ?? saved.input.text
        references = saved.input.references ?? []
        attachments = saved.input.attachments
        screenshots = attachments.count
        notice = "Delivery is unconfirmed. Check the status before sending again."
    }

    private var uploads: [ImageSource] = []
    @ObservationIgnored private var imageTask: Task<Void, Never>?
    private var screenshots = 0
    package var uploading: Bool {
        !uploads.isEmpty
    }

    package var availableSlots: Int {
        8 - attachments.count - uploads.count
    }

    /// Stop at the first refusal. No part of an oversized batch is queued.
    package func paste(count: Int, via daemon: Daemon, read: (Int) -> Data?) {
        guard canAttach(count) else { return }
        var remaining = ImageSource.pasteLimit
        for case let .screenshot(data) in uploads {
            remaining -= data.count
        }
        var images: [ImageSource] = []
        for index in 0 ..< count {
            guard let data = read(index), !data.isEmpty else {
                notice = "Could not read all the images. No new images attached."
                return
            }
            guard data.count <= remaining else {
                notice = "Paste up to 64 MiB at a time. Wait for pending uploads before pasting more."
                return
            }
            remaining -= data.count
            images.append(.screenshot(data))
        }
        attach(images, via: daemon)
    }

    private func canAttach(_ count: Int) -> Bool {
        guard pending == nil, !busy, count > 0 else { return false }
        guard count <= availableSlots else {
            notice = "A message can have up to eight images. No new images attached."
            return false
        }
        return true
    }

    /// Reserve space before returning to the event loop. Another paste
    /// can arrive while the first image is still on its way to the daemon.
    package func attach(_ sources: [ImageSource], via daemon: Daemon) {
        guard canAttach(sources.count) else { return }
        let start = !uploading
        uploads += sources
        guard start else { return }
        imageTask = Task {
            while !Task.isCancelled, let source = uploads.first {
                do {
                    let image: Attachment
                    switch source {
                    case let .file(url):
                        image = try await daemon.upload(url, to: target)
                    case let .screenshot(bytes):
                        screenshots += 1
                        let result = try await daemon.screenshot(bytes, number: screenshots, to: target)
                        guard !Task.isCancelled else { return }
                        image = result.attachment
                        if result.resized {
                            notice = "\(image.name) resized to \(image.width) × \(image.height) pixels."
                        }
                    }
                    guard !Task.isCancelled else { return }
                    attachments.append(image)
                } catch {
                    guard !Task.isCancelled else { return }
                    notice = "Could not attach image. \(error.localizedDescription)"
                }
                uploads.removeFirst()
            }
        }
    }

    package func remove(_ file: Attachment, at index: Int) {
        guard !busy, pending == nil, attachments.indices.contains(index), attachments[index] == file else { return }
        attachments.remove(at: index)
    }

    package func send(_ view: Conversation, via daemon: Daemon) async {
        guard view.target == target, pending == nil, !busy, !uploading else { return }
        do {
            let input = try Submission(view, text: text, attachments: attachments, references: references)
            await deliver(input, via: daemon, takingControl: false)
        } catch {
            notice = error.localizedDescription
        }
    }

    /// Check the live chapter again. A saved receipt lookup says nothing
    /// about a later reconnect or a change of Plan mode.
    package func restriction(in view: Conversation) -> String? {
        guard let input = pending, !view.closed, view.target == input.target,
              matches(input)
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

    private func matches(_ input: Submission) -> Bool {
        input.draftText == text && input.references ?? [] == references && input.attachments == attachments
    }

    private func finish(_ input: Submission) {
        if matches(input) {
            text = ""
            references.removeAll()
            attachments.removeAll()
            screenshots = 0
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
            imageTask?.cancel()
            uploads.removeAll()
            screenshots = 0
            text = ""
            attachments = []
            references.removeAll()
        }
        needsControl = false
        canRetry = false
        notice = nil
    }
}
