import EvKit
import Foundation

extension Composer {
    enum PlanDraft: Equatable {
        case pending
        case receipt(SessionModel.PlanningReceipt, enabled: Bool = true)
        case refused
        case notAttempted
        case unknown(Int)
    }

    struct DraftIntent {
        var planDraft: PlanDraft?
        var planRequest: UUID?
        var goalDraft: UUID?

        /// Whether the text means the same in the next chapter. Every
        /// message carries a receipt of its mode: one with Plan off is an
        /// ordinary message, and a chapter starts with Plan off.
        var isPlainText: Bool {
            guard planRequest == nil, goalDraft == nil else { return false }
            return switch planDraft {
            case nil, .receipt(_, enabled: false): true
            default: false
            }
        }

        mutating func restore(_ item: SessionModel.Outgoing) {
            goalDraft = nil
            planDraft = item.planningReceipt.map { .receipt($0, enabled: item.expectedPlanning ?? true) }
        }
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

@MainActor extension SessionModel {
    struct DisplayedInput {
        let target: InputTarget
        let incarnation: String?
        let generation: Int
        let receipt: PlanningReceipt?
        let expectedPlanning: Bool?
    }

    func displayedInput(
        mode: Command.InputMode, state: State, planning: Bool, proof: PlanningReceipt?
    ) -> DisplayedInput {
        let target = InputTarget(mode, runningTurn: state.runningTurn)
        let selection = proof ?? confirmedLineage.map { PlanningReceipt(lineage: $0, sequence: transcript.cursor) }
        return DisplayedInput(
            target: target, incarnation: inputIncarnation, generation: inputLifeGeneration,
            receipt: target.turn == nil ? selection : nil,
            expectedPlanning: target.turn == nil ? planning : nil
        )
    }

    @discardableResult
    func sendDisplayed(_ text: String, attachments: [Attachment] = [], intent: DisplayedInput) -> String? {
        guard intent.generation == inputLifeGeneration, inputAvailable(intent.incarnation) else {
            error =
                ErrorText(
                    summary: "The session changed or its identity is unavailable. Review the draft before sending."
                )
            return nil
        }
        guard intent.target.turn != nil || intent.receipt != nil else {
            error = ErrorText(summary: "Wait for the current session feed before sending.")
            return nil
        }
        return send(
            text, mode: intent.target, attachments: attachments, planningReceipt: intent.receipt,
            expectedPlanning: intent.expectedPlanning, captureSelection: false
        )
    }
}
