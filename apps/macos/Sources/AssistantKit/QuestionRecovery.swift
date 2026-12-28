import EvKit
import Foundation

extension Daemon {
    /// The status endpoint includes the original reply receipt. Keep this
    /// projection local as the shared feed model only needs the answers.
    func resolution(of send: QuestionSend) async throws -> String? {
        struct Detail: Decodable {
            struct Card: Decodable {
                let answer: AsyncReceipt?
                let attempt: String?
                let status: AsyncStatus
            }

            let target: AsyncTarget
            let card: Card
        }
        guard send.valid else { throw DaemonError.invalid("Invalid saved question.") }
        try await verify(send.target.domain)
        let target = send.request.target
        let info: Detail = try await read(send.target.path + "/questions/" + target.question)
        guard info.target == target else {
            throw DaemonError.invalid("This is a different question. The local copy is still saved.")
        }
        switch send.request.action {
        case .reply:
            guard let receipt = info.card.answer, receipt.question == target.question,
                  receipt.operationID == send.id, receipt.seq > 0,
                  let input = receipt.input, LinkedStatusRequest.validID(input) else { return nil }
            return "The server saved this answer."
        case let .resume(previous):
            // Another client could have resumed the same answer. The old
            // attempt is spent either way.
            guard let latest = info.card.attempt, latest != previous, LinkedStatusRequest.validID(latest)
            else { return nil }
            return "The answer has a newer delivery attempt."
        case .close:
            return info.card.status == .closed ? "The question is closed." : nil
        }
    }
}

package extension Notebook {
    var savedQuestions: [QuestionSend] {
        guard let owner = catalog?.host.owner, !suspended else { return [] }
        return pendingQuestions.filter { $0.target.domain == owner && $0.id != sendingQuestion }
    }

    /// A later connection may see the receipt that the original request
    /// missed. Leave uncertain actions available for an explicit retry.
    func checkSavedQuestions() async {
        guard let page, page.connected else { return }
        for send in savedQuestions where send.target == page.target {
            guard !Task.isCancelled, self.page === page, page.connected, !questionBusy else { return }
            guard await (try? daemon.resolution(of: send)) != nil else { continue }
            guard !Task.isCancelled, !questionBusy, pendingQuestions.contains(send) else { return }
            try? await remove(send)
        }
    }

    func respond(_ action: AsyncAction, to card: AsyncQuestionItem, on page: Page) async throws -> Delivery {
        guard !questionBusy, let view = page.view, current(card, on: page) else {
            throw DaemonError.invalid("Check the current question before answering.")
        }
        questionBusy = true
        defer { questionBusy = false }
        let send = try await daemon.prepare(action, for: card, in: view)
        guard current(card, on: page) else { throw DaemonError.invalid("This question changed.") }
        sendingQuestion = send.id
        defer { sendingQuestion = nil }
        return try await deliver(send, retry: false)
    }

    private func current(_ card: AsyncQuestionItem, on page: Page) -> Bool {
        self.page === page && writable &&
            page.view?.cards.contains {
                $0.post == card.post && $0.status == card.status && $0.attempt == card.attempt
            } == true &&
            !savedQuestions.contains { $0.target == page.target && $0.request.target.question == card.post.id }
    }

    func retry(_ send: QuestionSend) async throws -> Delivery {
        try requireSaved(send)
        questionBusy = true
        defer { questionBusy = false }
        // A failed journal sync can require the exact original operation
        // to recover, even when a status read cannot complete.
        return try await deliver(send, retry: true)
    }

    private func deliver(_ send: QuestionSend, retry: Bool) async throws -> Delivery {
        do {
            try await outbox.prepare(send, retry: retry)
        } catch CocoaError.fileReadNoSuchFile where retry {
            pendingQuestions.removeAll { $0.id == send.id }
            throw DaemonError.invalid("The saved action was removed. Check the conversation before trying again.")
        }
        if !retry {
            pendingQuestions.append(send)
        }
        let result = await daemon.submit(send)
        if result == .accepted || !retry && result != .uncertain {
            try await remove(send)
        }
        return result
    }

    func check(_ send: QuestionSend) async throws -> String {
        try requireSaved(send)
        questionBusy = true
        defer { questionBusy = false }
        guard let outcome = try await daemon.resolution(of: send) else {
            return "The server has not confirmed this action. Check the conversation before retrying."
        }
        try await remove(send)
        return outcome
    }

    func discard(_ send: QuestionSend) async throws {
        try requireSaved(send)
        questionBusy = true
        defer { questionBusy = false }
        try await remove(send)
    }

    private func requireSaved(_ send: QuestionSend) throws {
        guard !questionBusy, savedQuestions.contains(send) else {
            throw DaemonError.invalid("This saved action is unavailable.")
        }
    }

    private func remove(_ send: QuestionSend) async throws {
        try await outbox.remove(send)
        pendingQuestions.removeAll { $0.id == send.id }
    }
}
