import EvKit
import Foundation

extension SessionModel {
    enum Connection: Equatable {
        case connecting
        case live
        case reconnecting
        case failed(ErrorText)
    }

    struct Sent: Equatable {
        var id: String
        var revision = 0
    }

    struct PlanningReceipt: Codable, Hashable {
        let lineage: String
        let sequence: UInt64
    }

    struct Outgoing: Identifiable, Equatable {
        let id: String
        let text: String
        let mode: Command.InputMode
        let attachments: [Attachment]
        let turn: String?
        var expectedIncarnation: String?
        var inputGeneration: Int?
        var planRevision: String?
        var planningReceipt: PlanningReceipt?
        var expectedPlanning: Bool?
        var failure: String?
        /// The last authoritative input disposition, when observed.
        var disposition: SessionInput.Status?
        var discarded: Bool {
            disposition == .discarded
        }

        /// The server answered and refused it: nothing was recorded, so it
        /// can be edited and sent again as something new. A failure without
        /// this, a lost connection or a timeout, leaves delivery unknown:
        /// the server may hold it, so it can only be retried as itself.
        var rejected = false
        /// An attempt ended without the server's word. From then on a
        /// refusal proves nothing either: the first attempt may be the
        /// one recorded.
        var uncertain = false
        /// The server took it. It stays on screen, with nothing to retry,
        /// until its journal record shows as a row: a receipt can arrive
        /// before that record does.
        var acknowledged = false
    }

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
        var incarnation = ""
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
        var planningSelected: Bool {
            planningPending ?? planning
        }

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
            guard let runningTurn, !runningTurn.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
                  !incarnation.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return nil }
            return .interrupt(turn: runningTurn, expectedIncarnation: incarnation)
        }

        var isRunning: Bool {
            runningTurn != nil
        }
    }
}

extension SessionModel.State {
    init(_ transcript: Transcript) {
        incarnation = transcript.incarnation
        runningTurn = transcript.runningTurn.flatMap { $0.isEmpty ? nil : $0 }
        startedAt = transcript.turnStartedAt
        pendingApproval = transcript.pendingApproval
        pendingQuestion = transcript.pendingQuestion
        activity = transcript.activity
        endedTurns = transcript.endedTurns
        itemCount = transcript.items.count
        failedLast = transcript.failedLast
        waitingCards = transcript.cards.waiting
        goal = transcript.goal
        planning = transcript.planning
        planningPending = transcript.planningPending
        proposal = transcript.plan.proposal
        checklist = transcript.checklist
        milestones = transcript.milestones
        if transcript.runningTurn != nil, case let .tool(tool)? = transcript.items.last?.kind,
           tool.isRunning, !tool.isBackground, !tool.awaitsDecision
        {
            let shown = ToolPresentation(tool)
            runningTool = shown.subject.isEmpty ? shown.verb : "\(shown.verb) \(shown.subject)"
        }
    }
}
