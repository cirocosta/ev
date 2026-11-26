import EvKit
import Foundation

/// What is asked of the session beyond a message.
extension SessionModel {
    func decide(_ approval: Approval, approved: Bool) async {
        do {
            try await submit(.decide(approval: approval.id, approved: approved))
            error = nil
        } catch {
            self.error = Self.saying(error)
        }
    }

    /// What a decision refused for control says, here and in the question
    /// sheet: the page offers Take Control beside it (#1500).
    static let controlRefusal = "Another client controls this session. Take control, then decide again."

    static func saying(_ error: Error) -> String {
        (error as? EvError)?.refusesControl == true ? controlRefusal : error.localizedDescription
    }

    /// Takes control of the session, as the person asked: the decision
    /// they were refused is theirs to make again, never sent again here.
    /// One claim at a time: a second tap while one is out claims nothing,
    /// so a control Desk takes meanwhile is not taken back unasked. Nil
    /// when it went through.
    @discardableResult
    func takeControl() async -> String? {
        guard !claiming else { return nil }
        claiming = true
        defer { claiming = false }
        do {
            try await submit(.claimControl)
            error = nil
            return nil
        } catch {
            self.error = error.localizedDescription
            return error.localizedDescription
        }
    }

    /// Sets, pauses, resumes or clears the goal; the server's refusal,
    /// such as a machine with no way to check a goal, shows as the error.
    @discardableResult
    func goal(_ command: Command) async -> Bool {
        await run(command)
    }

    /// Starts a new session from this one's conversation through the
    /// message recorded at `seq`, as session `id`, and returns it. Asking
    /// again with the same id after a lost answer finds the same fork.
    func fork(at seq: UInt64, as id: String) async -> SessionInfo? {
        do {
            return try await client.fork(self.id, id: id, at: seq)
        } catch {
            self.error = "Could not fork: \(error.localizedDescription)"
            return nil
        }
    }

    /// Turns Plan mode on or off.
    func plan(_ on: Bool) async {
        await run(.setPlanning(on))
    }
}

/// The commands a session takes that are not a message: answers, a
/// withdrawn input, an upload.
extension SessionModel {
    /// Answers the question `draft` is of with what it says. The result
    /// lands in the draft, so a sheet closed meanwhile shows it when it
    /// opens again; one send at a time, so no answer goes twice.
    func answer(_ draft: QuestionDraft) {
        respond(draft, .answer(question: draft.question, answers: draft.replies))
    }

    func decline(_ draft: QuestionDraft) {
        respond(draft, .answer(question: draft.question, answers: [], reason: "declined from ev mobile"))
    }

    private func respond(_ draft: QuestionDraft, _ command: Command) {
        guard !draft.sending, !draft.taken else { return }
        // only the session's own draft sends: one of an older history,
        // as a sheet open across a reset holds, may share the replayed
        // question's id but answers nothing of it. a reset always drops
        // the draft, so this identity also pins the journal's lineage.
        guard draft === questionDraft else {
            draft.failure = "This question is no longer waiting."
            return
        }
        draft.sending = true
        draft.failure = nil
        Task {
            if let why = await respond(to: draft.question, command) {
                draft.failure = why
                draft.sending = false
            } else {
                // still sending, to a sheet opened again before the
                // journal shows the answer: nothing to send twice.
                draft.taken = true
            }
        }
    }

    /// A sheet opened earlier may outlive its question: another client
    /// answered it or the stream dropped. Checked before anything is
    /// sent, the control claim included.
    private func respond(to question: String, _ command: Command) async -> String? {
        guard caughtUp else { return "Reconnecting; try again in a moment." }
        guard transcript.pendingQuestion?.id == question else { return "This question is no longer waiting." }
        do {
            try await submit(command)
            return nil
        } catch {
            return Self.saying(error)
        }
    }

    func discard(_ input: Input) async {
        await run(.discard(input: input.id))
    }

    func upload(_ data: Data, mime: String, name: String) async -> Attachment? {
        do {
            return try await client.uploadBlob(id, data: data, mime: mime, name: name)
        } catch {
            self.error = error.localizedDescription
            return nil
        }
    }

    @discardableResult
    func run(_ command: Command) async -> Bool {
        do {
            try await client.commandClaiming(id, command)
            error = nil
            return true
        } catch {
            self.error = error.localizedDescription
            return false
        }
    }

    /// Saves a title. Nil when the server took it; otherwise the error,
    /// for the sheet that asked: it tells a refusal from an answer lost.
    func rename(_ request: Rename) async -> Error? {
        do {
            try await client.commandClaiming(id, request.command)
            // the title shows from the session's entry: read it back.
            await refreshInfo()
            return nil
        } catch {
            return error
        }
    }
}
