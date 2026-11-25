import EvKit
import Foundation

/// What is asked of the session beyond a message.
extension SessionModel {
    func interrupt() async {
        await run(.interrupt(turn: transcript.runningTurn))
    }

    func decide(_ approval: Approval, approved: Bool) async {
        await run(.decide(approval: approval.id, approved: approved))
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
    /// Answers a question. Nil when the server took it; otherwise why not,
    /// for the sheet that asked to show: the failure is the sheet's alone
    /// and is not left in the session's bar after it closes.
    @discardableResult
    func answer(_ question: Question, replies: [Reply]) async -> String? {
        await respond(to: question, .answer(question: question.id, answers: replies))
    }

    func withdraw(_ question: Question) async -> String? {
        await respond(to: question, .answer(question: question.id, answers: [], reason: "declined from ev mobile"))
    }

    /// A sheet opened earlier may outlive its question: another client
    /// answered it or the stream dropped. Checked before anything is
    /// sent, the control claim included.
    private func respond(to question: Question, _ command: Command) async -> String? {
        guard caughtUp else { return "Reconnecting; try again in a moment." }
        guard transcript.pendingQuestion?.id == question.id else { return "This question is no longer waiting." }
        do {
            try await client.commandClaiming(id, command)
            return nil
        } catch {
            return error.localizedDescription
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
