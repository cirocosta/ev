import Foundation

extension Composer {
    enum PlanDraft: Equatable {
        case pending
        case receipt(SessionModel.PlanningReceipt, enabled: Bool = true)
        case refused
        case notAttempted
        case unknown(Int)
    }

    nonisolated static func modeWasSuperseded(sameLineage: Bool, reachedReceipt: Bool, matchesMode: Bool) -> Bool {
        !sameLineage || (reachedReceipt && !matchesMode)
    }

    nonisolated static func canChooseGoal(planPending: Bool, settingGoal: Bool, goalAvailable: Bool) -> Bool {
        !planPending && !settingGoal && goalAvailable
    }

    nonisolated static func planDraft(after outcome: SessionModel.PlanningOutcome, generation: Int) -> PlanDraft {
        switch outcome {
        case let .accepted(receipt): .receipt(receipt)
        case .refused: .refused
        case .notAttempted: .notAttempted
        case .unknown: .unknown(generation)
        }
    }

    /// The previews worth holding: those of the draft, and those of the
    /// message sent last, which may come back. Every other one is of an
    /// image removed or long sent; decoded, they would add up over a long
    /// session for nothing on screen.
    nonisolated static func kept<Image>(
        _ previews: [String: Image], current: [String], restorable: Set<String>
    ) -> [String: Image] {
        let wanted = restorable.union(current)
        return previews.filter { wanted.contains($0.key) }
    }

    nonisolated static func room(attached: Int, pending: Int) -> Int {
        max(0, 8 - attached - pending)
    }

    /// Edit puts a refused message whole into the draft, so only into an
    /// empty one: no words, no images, and none still uploading, which
    /// would land on top of the eight it can give back.
    nonisolated static func canTakeBack(draft: String, attached: Int, pending: Int) -> Bool {
        draft.isEmpty && attached == 0 && pending == 0
    }
}
