import EvKit
import Foundation

extension SessionModel {
    /// Where the person asked this message to go. A steer always
    /// carries the ID presented when its action was offered.
    enum InputTarget {
        case queue
        case steer(String)

        init(_ selected: Command.InputMode, runningTurn: String?) {
            if selected == .steer {
                self = .steer(runningTurn ?? "")
            } else {
                self = .queue
            }
        }

        /// The turn a steer is bound to; nil for a queued message. An
        /// empty one is not sendable: the wire would drop it.
        var turn: String? {
            if case let .steer(id) = self {
                id
            } else {
                nil
            }
        }

        var wire: Command.InputMode {
            turn == nil ? .queue : .steer
        }
    }

    /// What the session is doing now, published only when it changes.
    struct State: Equatable {
        var runningTurn: String?
        var startedAt: Date?
        var pendingApproval: Approval?
        var pendingQuestion: Question?
        var activity = ""
        /// The call that runs now, in words: "Running gh pr view 1268".
        /// The status line says this in place of a general "Working".
        var runningTool: String?
        var endedTurns = 0
        var itemCount = 0
        /// The goal the session works toward, when it has one.
        var goal: Goal?
        /// Plan mode is on.
        var planning = false
        var planningPending: Bool?
        var planningSelected: Bool { planningPending ?? planning }
        /// The revision of the plan presented for review, while it stands.
        var proposal: String?
        /// The turn that failed, when the session stopped at it: nothing
        /// came after, and nothing runs. It can be tried again.
        var failedLast: String?
        /// The steps the session keeps of its work: a goal's milestones.
        var checklist: Checklist?
        /// What the goal has achieved so far.
        var milestones: [Milestone] = []
        /// Nonblocking question cards that wait to be answered or
        /// resumed, in the order they were posted.
        var waitingCards: [String] = []

        /// Capture this command when rendering Stop. A later stream update
        /// must not retarget the action, even when no turn is then running.
        var stopCommand: Command? {
            guard let runningTurn, !runningTurn.isEmpty else { return nil }
            return .interrupt(turn: runningTurn)
        }

        var isRunning: Bool {
            runningTurn != nil
        }
    }
}
