import EvKit
import Foundation

/// Each operation belongs to the card the person saw. A retry must
/// name the same operation, including the attempt being resumed.
package struct QuestionSend: Identifiable, OutboxEntry {
    package let target: Target
    package let request: AsyncRequest
    package let summary: String
    package var id: String {
        request.operationID
    }

    var filename: String {
        id + ".card"
    }

    var allowsRetry: Bool {
        !request.takeControl
    }

    var valid: Bool {
        let card = request.target
        if case let .named(id) = target.assistant, !LinkedStatusRequest.validID(id) {
            return false
        }
        guard !target.domain.server.isEmpty, !target.domain.account.isEmpty,
              !request.takeControl, card.matches(target),
              [id, card.question, target.incarnation, target.session].allSatisfy(LinkedStatusRequest.validID)
        else { return false }
        switch request.action {
        case let .resume(attempt): return LinkedStatusRequest.validID(attempt)
        case let .reply(answers): return Self.valid(answers, for: nil)
        case .close: return true
        }
    }

    init(_ action: AsyncAction, card: AsyncQuestionItem, target: Target, detail: AsyncQuestionDetail) throws {
        guard detail.target.matches(target), detail.target.question == card.post.id,
              detail.card.post == card.post, detail.card.status == card.status, card.status.needsReply,
              detail.card.attempt == card.attempt, !detail.card.deliveryUncertain, !card.deliveryUncertain
        else { throw DaemonError.invalid("The question changed. Check the conversation.") }
        let questions = card.post.questions
        switch action {
        case let .reply(replies):
            guard card.status == .open, Self.valid(replies, for: questions)
            else { throw DaemonError.invalid("Choose an option or write a short answer for each question.") }
            summary = zip(questions, replies).map { query, answer in
                query.question + "\n" + query.describe(answer)
            }.joined(separator: "\n")
        case let .resume(attempt):
            guard card.status == .deliveryInterrupted, card.attempt == attempt else {
                throw DaemonError.invalid("Only the interrupted answer can be resumed.")
            }
            summary = "Resume answer to “\(questions.first?.question ?? "")”"
        case .close:
            summary = "Close “\(questions.first?.question ?? "")”"
        }
        self.target = target
        request = AsyncRequest(target: detail.target, operationID: newID(), action: action)
        guard valid else { throw DaemonError.invalid("Could not verify this question.") }
    }

    private static func valid(_ answers: [Reply], for questions: [Query]?) -> Bool {
        guard (1 ... 4).contains(answers.count), questions == nil || questions?.count == answers.count,
              let data = try? JSONEncoder().encode(answers), data.count <= 16 << 10
        else { return false }
        return answers.enumerated().allSatisfy { index, answer in
            let choices = answer.options
            if choices.isEmpty {
                return !answer.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty &&
                    answer.text.unicodeScalars.count <= 4000
            }
            let query = questions?[index]
            let count = query?.options.count ?? 5
            return answer.text.isEmpty && (query?.multiple != false || choices.count == 1) &&
                choices.allSatisfy { (0 ..< count).contains($0) } && Set(choices).count == choices.count
        }
    }
}

private extension AsyncTarget {
    func matches(_ target: Target) -> Bool {
        // A card binds its lineage to the session incarnation. The stream's
        // X-Ev-Lineage belongs to the journal and can change during recovery.
        session == target.session && lineage == target.incarnation &&
            owner.serverID == target.domain.server && owner.accountID == target.domain.account
    }
}

extension Daemon {
    func prepare(
        _ action: AsyncAction,
        for card: AsyncQuestionItem,
        in view: Conversation,
    ) async throws -> QuestionSend {
        let id = card.post.id
        guard !view.closed, LinkedStatusRequest.validID(id), view.cards.contains(where: { $0.post == card.post })
        else { throw DaemonError.invalid("That question is no longer open.") }
        try await verify(view.target.domain)
        let detail: AsyncQuestionDetail = try await read(view.target.path + "/questions/" + id)
        return try QuestionSend(action, card: card, target: view.target, detail: detail)
    }

    func submit(_ send: QuestionSend) async -> Delivery {
        let request = send.request
        let body: Data
        do {
            guard send.valid else { throw DaemonError.invalid("Could not verify this question.") }
            body = try JSONEncoder().encode(request)
            try await verify(send.target.domain)
            try Task.checkCancellation()
        } catch {
            return .refused(error.localizedDescription)
        }
        do {
            let path = send.target.path + "/questions/" + request.target.question + "/" + request.action.name
            let receipt: AsyncReceipt = try await read(path, method: "POST", body: body)
            guard receipt.seq > 0, receipt.question == request.target.question, receipt.operationID == send.id,
                  request.action == .close ? receipt.input == nil : receipt.input
                      .map(LinkedStatusRequest.validID) == true
            else { return .uncertain }
            return .accepted
        } catch {
            return Delivery(error)
        }
    }
}
