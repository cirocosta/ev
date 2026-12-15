import EvKit
import Foundation

extension SessionModel {
    var inputIncarnation: String? {
        let life = !transcript.incarnation.isEmpty || transcript.cursor > 0 || replayed
            ? transcript.incarnation : (info?.incarnation ?? "")
        return life.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : life
    }

    static let upgradeMessage = "Upgrade the server to send messages or change session controls."
    static let missingInputIdentity = "The session identity was unavailable. Edit this message to send a new one."

    func inputAvailable(_ incarnation: String?) -> Bool {
        supportsSessionInputs == true && incarnation != nil && inputIncarnation == incarnation
    }

    func setupIncarnation() throws -> String {
        if supportsSessionInputs == false {
            throw EvError(status: 0, code: "upgrade_required", message: Self.upgradeMessage)
        }
        guard supportsSessionInputs == true, let incarnation = inputIncarnation else {
            throw EvError(
                status: 0, code: "incarnation_unavailable",
                message: "The session identity or server capability is unavailable. Reconnect and try again."
            )
        }
        return incarnation
    }

    private func submitSetup(expectedIncarnation: String? = nil, _ command: (String) -> Command) async throws {
        let incarnation = try setupIncarnation()
        let changed = EvError(status: 0, code: "incarnation_unavailable", message: "The session changed.")
        if let expectedIncarnation, expectedIncarnation != incarnation { throw changed }
        try await submit(command(incarnation))
        guard inputAvailable(incarnation) else { throw changed }
        error = nil
    }

    /// Whether the failed turn `turn` can be tried again: it is the
    /// failure the session stopped at, the feed is caught up with the
    /// server, and nothing is on its way or waiting, from here or from
    /// another client. A plan handed over whose answer is not in yet is
    /// on its way too: it may already have started the work.
    func canTryAgain(_ turn: String) -> Bool {
        caughtUp && state.failedLast == turn && outgoing.isEmpty && handoff?.isPending != true
    }

    /// Asks for the failed turn again, if that still holds when tapped:
    /// the feed may have moved on, or gone stale, since the button drew.
    func tryAgain(_ turn: String) {
        guard canTryAgain(turn), transcript.failedLast == turn else { return }
        send("Try again.", mode: .queue, captureSelection: false)
    }

    /// Moves the session to another provider, model or effort: it takes
    /// effect with the next turn. A provider that stopped serving is the
    /// usual reason, so the session's own page has to be able to do it.
    func change(provider: String? = nil, model: String? = nil, effort: String? = nil) async {
        do {
            try await submitSetup {
                .changeSettings(provider: provider, model: model, effort: effort, expectedIncarnation: $0)
            }
            // the change is in; reading it back is another matter. a read
            // that fails keeps the entry the page already has.
            await refreshInfo()
        } catch {
            self.error = ErrorText(error)?.of("Could not change the model")
        }
    }
}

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

    /// Nil for a cancellation, which has nothing to say.
    static func saying(_ error: Error) -> ErrorText? {
        (error as? EvError)?.refusesControl == true ? ErrorText(summary: controlRefusal) : ErrorText(error)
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
            try await submitSetup { .claimControlGuarded(expectedIncarnation: $0) }
            return nil
        } catch {
            self.error = ErrorText(error)
            return self.error?.summary
        }
    }

    /// The details sheet stays open over a reconnect. Keep the tap tied
    /// to the displayed session and goal while the task waits to run.
    func requestGoalAction(_ action: Command.GoalAction, for shown: Goal) {
        do {
            let incarnation = try setupIncarnation()
            let command = Command.goalActionGuarded(action, expectedIncarnation: incarnation)
            Task {
                guard caughtUp, state.goal?.id == shown.id else {
                    error = "Check the current goal before trying again."
                    return
                }
                await goal(command)
            }
        } catch {
            self.error = ErrorText(error)
        }
    }

    /// Sets, pauses, resumes or clears the goal; the server's refusal,
    /// such as a machine with no way to check a goal, shows as the error.
    @discardableResult
    func goal(_ command: Command) async -> Bool {
        do {
            switch command {
            case let .setGoal(id, objective, expected):
                try await submitSetup(expectedIncarnation: expected) {
                    .setGoal(id: id, objective: objective, expectedIncarnation: $0)
                }
            case let .goalActionGuarded(_, expected):
                try await submitSetup(expectedIncarnation: expected) { _ in command }
            case .pauseGoal:
                try await submitSetup { .goalActionGuarded(.pause, expectedIncarnation: $0) }
            case .resumeGoal:
                try await submitSetup { .goalActionGuarded(.resume, expectedIncarnation: $0) }
            case .clearGoal:
                try await submitSetup { .goalActionGuarded(.clear, expectedIncarnation: $0) }
            default: return false
            }
            return true
        } catch {
            self.error = ErrorText(error)
            return false
        }
    }

    /// Starts a new session from this one's conversation through the
    /// message recorded at `seq`, as session `id`, and returns it. Asking
    /// again with the same id after a lost answer finds the same fork.
    func fork(at seq: UInt64, as id: String, expectedIncarnation: String) async -> SessionInfo? {
        do {
            let life = try setupIncarnation()
            guard life == expectedIncarnation, caughtUp, transcript.incarnation == life else {
                throw EvError(status: 0, code: "incarnation_unavailable", message: "The session feed is not ready.")
            }
            let fork = try await client.fork(self.id, id: id, at: seq, expectedIncarnation: life)
            guard inputAvailable(life), transcript.incarnation == life else {
                throw EvError(status: 0, code: "incarnation_unavailable", message: "The source session changed.")
            }
            return fork
        } catch {
            self.error = ErrorText(error)?.of("Could not fork")
            return nil
        }
    }

    var canSendPlanningDraft: Bool { caughtUp && planningReceiptReached && state.planningSelected }

    var confirmedLineage: String? {
        guard caughtUp, let lineage,
              !lineage.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return nil }
        return lineage
    }

    func planningFeedReplayed(after generation: Int) -> Bool {
        caughtUp && planningFeedGeneration > generation && lineage != nil
    }

    func confirmsPlanning(_ receipt: PlanningReceipt, enabled: Bool = true, selected: Bool = true) -> Bool {
        confirmedLineage == receipt.lineage && transcript.cursor >= receipt.sequence
            && (selected ? state.planningSelected : state.planning) == enabled
    }

    enum PlanningOutcome {
        case accepted(PlanningReceipt)
        case refused
        case notAttempted
        case unknown
    }

    func confirmPlan(_ enabled: Bool = true) async -> PlanningOutcome {
        guard let lineage = confirmedLineage else { return .notAttempted }
        do {
            let incarnation = try setupIncarnation()
            let receipt = try await client.commandReceiptClaiming(
                id, .setPlanning(enabled, expectedIncarnation: incarnation)
            )
            guard inputAvailable(incarnation), self.lineage == lineage,
                  let sequence = receipt.seq, sequence > 0, receipt.lineage == lineage else { return .unknown }
            return .accepted(PlanningReceipt(lineage: lineage, sequence: sequence))
        } catch {
            self.error = ErrorText(error)
            return (error as? EvError)?.isRefusal == true ? .refused : .unknown
        }
    }

    /// Turns Plan mode on or off.
    func plan(_ on: Bool) async {
        do {
            let incarnation = try setupIncarnation()
            await run(.setPlanning(on, expectedIncarnation: incarnation))
        } catch {
            self.error = ErrorText(error)
        }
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

    /// The question that waits on the person, for its banner: while a
    /// replay comes in, the one shown before it, so the banner does not
    /// leave and come back on every reconnect. After a reset, only a
    /// question whose draft waits for the replay, and only until the
    /// replay names another life. Its sheet sends nothing until the feed
    /// is caught up.
    var waitingQuestion: Question? {
        guard !caughtUp, let held = draftLineage else { return state.pendingQuestion }
        return lineage == nil || lineage == held ? questionDraft?.asked : nil
    }

    /// Whether the draft is of `pending`: the same question, and after a
    /// reset, the same question asked again in the life it was made in.
    func keepsDraft(for pending: Question?) -> Bool {
        guard let held = draftLineage else { return pending?.id == questionDraft?.question }
        return held == lineage && pending == questionDraft?.asked
    }

    /// What a reset keeps for its replay: the draft, in a named life only
    /// (#1681). A tap whose send has not begun is not sent: the person
    /// sends it again once the replay is in (#1718).
    func holdForReplay() -> (QuestionDraft, String)? {
        questionDraft?.queued = false
        return (draftLineage ?? lineage).flatMap { life in questionDraft.map { ($0, life) } }
    }

    func decline(_ draft: QuestionDraft) {
        respond(draft, .answer(question: draft.question, answers: [], reason: "declined from ev mobile"))
    }

    private func respond(_ draft: QuestionDraft, _ command: Command) {
        guard !draft.sending, !draft.taken else { return }
        guard draft === questionDraft else {
            draft.failure = Self.notWaiting
            return
        }
        (draft.sending, draft.queued) = (true, true)
        draft.failure = nil
        Task {
            switch await respond(draft, sending: command) {
            case .accepted:
                // still sending, to a sheet opened again before the
                // journal shows the answer: nothing to send twice.
                draft.taken = true
            case let .unconfirmed(message):
                draft.failure = message
                draft.sending = false
            }
        }
    }

    private enum AnswerReceipt {
        case accepted
        case unconfirmed(String?)
    }

    private static let notWaiting = "This question is no longer waiting."
    /// Tapped as the stream dropped: the answer stays, for a tap of the
    /// person's own once the feed is in, never sent on its own.
    private static let notSent = "Not sent: the session reconnected. Send it again."

    /// Checked as the send starts, not only when it was asked for: the
    /// task may run after a reset whose replay asked the same question
    /// again. Only the session's own draft sends, by identity: one of an
    /// older history may share the question's id and the caught-up state
    /// but answers nothing of the new one. A reset keeps the draft only
    /// for the same question in the same life of the journal, so
    /// identity also pins the journal's lineage. Nothing suspends
    /// between these checks and the send.
    private func respond(_ draft: QuestionDraft, sending command: Command) async -> AnswerReceipt {
        guard caughtUp else { return .unconfirmed(Self.notSent) }
        guard draft === questionDraft, transcript.pendingQuestion?.id == draft.question else {
            return .unconfirmed(Self.notWaiting)
        }
        // a reset since the tap: see `holdForReplay`.
        guard draft.queued else { return .unconfirmed(Self.notSent) }
        draft.queued = false
        do {
            try await submit(command)
            return .accepted
        } catch {
            // cancellation has no display text, but it gives no receipt.
            return .unconfirmed(Self.saying(error)?.summary)
        }
    }

    func discard(_ input: Input) async {
        await run(.discard(input: input.id))
    }

    func upload(_ data: Data, mime: String, name: String, expectedIncarnation: String) async -> Attachment? {
        let generation = inputLifeGeneration
        let changed = EvError(
            status: 0,
            code: "incarnation_unavailable",
            message: "The session changed. Add the photo again."
        )
        do {
            guard try setupIncarnation() == expectedIncarnation else { throw changed }
            let photo = try await client.uploadBlob(
                id, expectedIncarnation: expectedIncarnation, data: data, mime: mime, name: name
            )
            guard inputLifeGeneration == generation, inputAvailable(expectedIncarnation) else { throw changed }
            rememberDraftAttachments([photo], incarnation: expectedIncarnation)
            return photo
        } catch {
            self.error = ErrorText(error)
            return nil
        }
    }

    func stop(_ command: Command?, sessions: SessionsModel?) async {
        guard case let .interrupt(turn?, false, incarnation?) = command else {
            error = ErrorText(summary: "The turn or session identity is unavailable. Reconnect and try again.")
            return
        }
        guard supportsSessionInputs == true else {
            error = ErrorText(summary: "The server capability is unavailable. Reconnect or upgrade the server.")
            return
        }
        do {
            guard let sessions else {
                throw EvError(status: 0, code: "pairing_changed", message: "The machine pairing is unavailable.")
            }
            try await sessions.stop(client: client, session: id, turn: turn, incarnation: incarnation) {
                self.supportsSessionInputs == true
            }
            error = nil
        } catch {
            self.error = ErrorText(error)
        }
    }

    @discardableResult
    func run(_ command: Command) async -> Bool {
        do {
            try await client.commandClaiming(id, command)
            error = nil
            return true
        } catch {
            self.error = ErrorText(error)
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
