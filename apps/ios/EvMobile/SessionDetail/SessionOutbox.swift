import EvKit
import Foundation
import Observation

/// Sends belong to the open session. The feed may record them before a
/// receipt arrives or while a retry is checking what the server kept.
@MainActor @Observable
final class SessionOutbox {
    typealias Outgoing = SessionModel.Outgoing

    private(set) var items: [Outgoing] = []
    /// The last handoff of a reviewed plan. The session holds it, not the
    /// sheet: one whose answer was lost is sent again as the same input.
    private(set) var handoff: PlanHandoff?
    /// Sends a replay has recorded, which leave when its rows are published.
    @ObservationIgnored private var recordedDuringReplay: Set<String> = []
    @ObservationIgnored private var reconciling: Set<String> = []

    private let sendCommand: SessionModel.Submit

    init(sendCommand: @escaping SessionModel.Submit) {
        self.sendCommand = sendCommand
    }

    func append(_ item: Outgoing) {
        items.append(item)
    }

    func updateFirst(_ first: Outgoing) {
        guard let i = index(first.id) else { return }
        items[i] = first
    }

    func beginRetry(_ id: String) -> Bool {
        guard let i = index(id), items[i].failure != nil, !items[i].discarded else { return false }
        items[i].failure = nil
        items[i].rejected = false
        return true
    }

    func takeBack(_ id: String, forEditing: Bool) -> Outgoing? {
        guard let i = index(id), items[i].rejected, !forEditing || items[i].planRevision == nil else { return nil }
        return items.remove(at: i)
    }

    private func index(_ id: String) -> Int? {
        items.firstIndex { $0.id == id }
    }

    /// A replay holds its rows until the live frame. Keep the matching
    /// bubbles until that frame so the feed never shows a gap.
    func recorded(_ id: String, in session: SessionModel) {
        let incarnation = session.transcript.incarnation
        observeHandoff(id, status: .queued, incarnation: incarnation)
        let item = items.first { $0.id == id }
        let recovered = session.recovered
        let life = item?.expectedIncarnation ?? (recovered?.id == id ? recovered?.expectedIncarnation : nil)
        guard !incarnation.isEmpty, life == incarnation else { return }

        let awaitingReceipt = item?.expectedIncarnation != nil && item?.failure == nil && item?.acknowledged == false
        if !awaitingReceipt, !reconciling.contains(id), id == session.tracked || id == recovered?.id {
            Task { await session.settleFirst(id, incarnation: incarnation) }
        }
        guard item != nil else { return }
        if session.caughtUp {
            items.removeAll { $0.id == id }
        } else {
            recordedDuringReplay.insert(id)
        }
    }

    func publishReplay() {
        guard !recordedDuringReplay.isEmpty else { return }
        items.removeAll { recordedDuringReplay.contains($0.id) }
        recordedDuringReplay = []
    }

    func resetReplay() {
        recordedDuringReplay = []
    }

    func observeHandoff(_ id: String, status: SessionInput.Status, incarnation: String) {
        guard handoff?.id == id else { return }
        if let life = handoff?.expectedIncarnation, life.isEmpty || life != incarnation {
            return
        }
        handoff?.observed(id, status: status)
    }
}

extension SessionOutbox {
    func deliver(_ id: String, in session: SessionModel, takeControlOnRefusal: Bool = false) async {
        guard let item = await prepare(id, in: session),
              let incarnation = checkedIncarnation(item, in: session) else { return }
        if item.uncertain {
            guard await !reconcile(item, in: session), checkedIncarnation(item, in: session) != nil else { return }
        }
        guard planningReady(item, in: session) else { return }
        if id == session.tracked {
            do {
                try await session.markFirstAttempted(item, incarnation: incarnation)
            } catch {
                fail(id, "Could not keep the first message before sending.")
                return
            }
            guard ready(item, in: session) else { return }
        }

        do {
            try await submit(item, incarnation: incarnation, in: session, takeControlOnRefusal: takeControlOnRefusal)
        } catch {
            if (error as? EvError)?.isRefusal != true, await reconcile(item, in: session) {
                return
            }
            if let i = index(id) {
                items[i].failed(error)
            }
        }
    }

    /// Find the input afresh when the send task runs. Taking back another
    /// message can shift the list, and the feed may already show its row.
    private func prepare(_ id: String, in session: SessionModel) async -> Outgoing? {
        await session.holdFirst(id, at: "send")
        guard var item = items.first(where: { $0.id == id }) else { return nil }
        guard id == session.tracked else { return item }
        let kept = await session.keptFirst(item.id)
        if kept?.requiresPlanning == true, kept?.planningReceipt == nil {
            fail(item.id, "Plan confirmation is unavailable. Copy this message to a new draft.")
            return nil
        }
        if let kept, let life = kept.expectedIncarnation, !life.isEmpty {
            guard item.expectedIncarnation == life else {
                markUnavailable(item.id, in: session, attempted: true)
                return nil
            }
            item.restoreGuards(kept, created: false)
        } else if let life = item.expectedIncarnation {
            do {
                try await session.pinFirst(item.id, incarnation: life)
            } catch {
                if let i = index(item.id) {
                    items[i].failure = "Could not keep the first message's session identity."
                }
                return nil
            }
        }
        guard let i = index(item.id) else { return nil }
        items[i].expectedIncarnation = item.expectedIncarnation
        items[i].planningReceipt = item.planningReceipt
        items[i].expectedPlanning = item.expectedPlanning
        items[i].uncertain = item.uncertain
        return item
    }

    /// Only a new composer action can authorize one guarded takeover. A
    /// recovered first input or a manual retry keeps its original identity.
    private func submit(
        _ item: Outgoing, incarnation: String, in session: SessionModel, takeControlOnRefusal: Bool
    ) async throws {
        let command = item.command(incarnation: incarnation)
        guard current(item, in: session) else { return }
        do {
            try await sendCommand(command)
        } catch let refusal as EvError where refusal.status == 409 && refusal.code == "not_controller" {
            guard takeControlOnRefusal, item.id != session.tracked, !item.uncertain,
                  item.planningReceipt == nil || item.expectedPlanning != nil,
                  let takeover = command.takingControl else { throw refusal }
            guard current(item, in: session), ready(item, in: session) else { return }
            try await sendCommand(takeover)
        }
        await acknowledge(item, in: session)
    }

    private func current(_ item: Outgoing, in session: SessionModel) -> Bool {
        guard session.pairingAvailable(),
              item.inputGeneration == nil || item.inputGeneration == session.inputLifeGeneration || item.uncertain
        else {
            fail(item.id, "The session or machine pairing changed. Review the message before retrying.")
            return false
        }
        return true
    }

    /// Check every boundary that can suspend a fresh send or a control claim.
    func ready(_ item: Outgoing, in session: SessionModel) -> Bool {
        checkedIncarnation(item, in: session) != nil && index(item.id) != nil && planningReady(item, in: session)
    }

    private func planningReady(_ item: Outgoing, in session: SessionModel) -> Bool {
        guard let receipt = item.planningReceipt, !item.uncertain,
              !session.confirmsPlanning(
                  receipt,
                  enabled: item.expectedPlanning ?? true,
                  selected: item.expectedPlanning != nil
              )
        else { return true }
        let mode = item.expectedPlanning == false ? "Go mode" : "Plan"
        fail(item.id, "\(mode) is not confirmed. No message sent on this attempt.")
        return false
    }

    private func fail(_ id: String, _ message: String) {
        guard let i = index(id) else { return }
        items[i].failure = message
        items[i].rejected = !items[i].uncertain
    }

    private func checkedIncarnation(_ item: Outgoing, in session: SessionModel, attempted: Bool = false) -> String? {
        guard let life = item.expectedIncarnation, session.inputAvailable(life) else {
            markUnavailable(item.id, in: session, attempted: attempted)
            return nil
        }
        return life
    }

    private func markUnavailable(_ input: String, in session: SessionModel, attempted: Bool) {
        guard let i = index(input) else { return }
        items[i].uncertain = items[i].uncertain || attempted
        items[i].rejected = !items[i].uncertain
        if session.supportsSessionInputs == false {
            items[i].failure = SessionModel.upgradeMessage
        } else if items[i].expectedIncarnation == nil, !items[i].uncertain {
            items[i].failure = SessionModel.missingInputIdentity
        } else if items[i].uncertain {
            items[i].failure = "Delivery is unconfirmed. Reconnect to the original session before retrying."
        } else {
            items[i].failure = "The session identity or server capability is unavailable. Reconnect and retry."
        }
    }

    private func acknowledge(_ item: Outgoing, in session: SessionModel) async {
        guard checkedIncarnation(item, in: session, attempted: true) != nil else { return }
        await session.holdFirst(item.id, at: "receipt")
        guard let life = checkedIncarnation(item, in: session, attempted: true) else { return }
        await session.settleFirst(item.id, incarnation: life)
        guard checkedIncarnation(item, in: session, attempted: true) != nil, let i = index(item.id) else { return }
        items[i].acknowledged = true
    }

    private func reconcile(_ item: Outgoing, in session: SessionModel) async -> Bool {
        guard reconciling.insert(item.id).inserted else { return false }
        defer { reconciling.remove(item.id) }
        guard let life = item.expectedIncarnation,
              let found = await session.inputRecorded(
                  item.id,
                  incarnation: life,
                  lineage: item.planningReceipt?.lineage
              )
        else { return false }
        if found.status == .discarded {
            // A replay can publish the accepted input while this lookup is in flight.
            let i = index(item.id)
            var discarded = i.map { items[$0] } ?? item
            discarded.disposition = .discarded
            discarded.failure = "The message was discarded before delivery."
            discarded.rejected = true
            discarded.uncertain = false
            discarded.acknowledged = false
            if let i {
                items[i] = discarded
            } else {
                items.append(discarded)
            }
            return true
        }
        await session.settleFirst(item.id, incarnation: life)
        guard session.inputAvailable(life) else { return false }
        if let i = index(item.id) {
            items[i].disposition = found.status
            items[i].acknowledged = true
        }
        return true
    }
}

extension SessionOutbox {
    func accept(plan file: FileContent, in session: SessionModel) async {
        guard handoff?.phase != .sending else { return }
        let incarnation: String
        do {
            incarnation = try session.setupIncarnation()
        } catch {
            session.error = ErrorText(error)
            return
        }
        if let pending = handoff, pending.isPending, pending.expectedIncarnation == nil {
            session.error = ErrorText(summary: "The original session identity is unavailable. Review the plan again.")
            return
        }
        let attempt = PlanHandoff.attempt(
            after: handoff, version: file.version, content: file.content, expectedIncarnation: incarnation,
            requiresIncarnation: true
        )
        handoff = attempt
        if attempt.uncertain, let found = await session.inputRecorded(
            attempt.id,
            incarnation: attempt.expectedIncarnation
        ) {
            handoff?.observed(attempt.id, status: found.status)
            return
        }
        guard session.inputAvailable(attempt.expectedIncarnation) else {
            let error = EvError(
                status: 0,
                code: "incarnation_unavailable",
                message: "The original session is unavailable."
            )
            handoff?.answered(attempt.id, error: error)
            return
        }
        do {
            try await sendCommand(attempt.command)
            guard session.inputAvailable(attempt.expectedIncarnation) else {
                let error = EvError(status: 502, code: "invalid_result", message: "The session changed.")
                handoff?.answered(attempt.id, error: error)
                return
            }
            handoff?.answered(attempt.id)
        } catch {
            if (error as? EvError)?.isRefusal != true,
               let found = await session.inputRecorded(attempt.id, incarnation: attempt.expectedIncarnation)
            {
                handoff?.observed(attempt.id, status: found.status)
            } else {
                handoff?.answered(attempt.id, error: error)
            }
        }
    }
}

private extension SessionModel {
    func inputRecorded(_ input: String, incarnation: String?, lineage: String? = nil) async -> SessionInput? {
        guard let incarnation, inputAvailable(incarnation),
              let found = try? await client.input(id, id: input),
              found.incarnation == incarnation, lineage.map({ found.lineage == $0 }) ?? true,
              inputAvailable(incarnation)
        else { return nil }
        return found
    }
}

private extension SessionModel.Outgoing {
    func command(incarnation: String) -> Command {
        if let planningReceipt {
            return .submitPlanGuarded(
                id: id, text: text, mode: mode, attachments: attachments,
                turn: turn, lineage: planningReceipt.lineage, expectedIncarnation: incarnation,
                expectedPlanning: expectedPlanning
            )
        }
        if let planRevision {
            return .revisePlanGuarded(id: id, revision: planRevision, text: text, expectedIncarnation: incarnation)
        }
        return .submitGuarded(
            id: id, text: text, mode: mode, attachments: attachments, turn: turn, expectedIncarnation: incarnation
        )
    }

    @MainActor
    mutating func failed(_ error: Error) {
        // A missed steer never becomes a queue automatically. A refusal
        // only proves non-delivery if no earlier attempt was in doubt.
        let missed = (error as? EvError)?.missedSteerTurn == true
        failure = missed ? SessionModel.missedTurn : ErrorText(error)?.summary ?? error.localizedDescription
        uncertain = uncertain || (error as? EvError)?.isRefusal != true
        rejected = !uncertain
    }
}
