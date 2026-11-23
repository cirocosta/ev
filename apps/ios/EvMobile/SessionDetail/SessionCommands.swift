import EvKit
import Foundation

/// What is asked of the session beyond a message.
extension SessionModel {
    func interrupt() async {
        await run(.interrupt(turn: transcript.runningTurn))
    }

    func decide(_ approval: Approval, approved: Bool, reason: String? = nil) async {
        await run(.decide(approval: approval.id, approved: approved, reason: reason))
    }

    /// Sets, pauses, resumes or clears the goal; the server's refusal,
    /// such as a machine with no way to check a goal, shows as the error.
    @discardableResult
    func goal(_ command: Command) async -> Bool {
        await run(command)
    }

    /// Turns Plan mode on or off.
    func plan(_ on: Bool) async {
        await run(.setPlanning(on))
    }

    /// Accepts the plan as read: the session leaves Plan mode and works on
    /// it as its goal. Nil when the server took it; otherwise why not, for
    /// the sheet that asked.
    func accept(plan file: FileContent) async -> String? {
        do {
            try await client.commandClaiming(
                id,
                .implementPlan(id: EvID.make(), version: file.version, content: file.content)
            )
            return nil
        } catch {
            return error.localizedDescription
        }
    }
}
