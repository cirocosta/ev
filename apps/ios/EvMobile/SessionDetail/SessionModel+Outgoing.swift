import EvKit
import Foundation

extension SessionModel {
    /// Sends a message as an outgoing item with its own input id, apart
    /// from the editable draft. A failure keeps it here to retry with the
    /// same id, so a lost receipt can never run it twice.
    @discardableResult
    func send(
        _ text: String, mode: InputTarget, attachments: [Attachment] = [], planRevision: String? = nil,
        planningReceipt: PlanningReceipt? = nil, expectedPlanning: Bool? = nil, captureSelection: Bool = true
    ) -> String? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty || !attachments.isEmpty, mode.turn != "" else { return nil }
        if !attachments.isEmpty {
            let life: String
            do { life = try setupIncarnation() } catch {
                self.error = ErrorText(error)
                return nil
            }
            guard attachments.allSatisfy({ draftAttachmentOwners[$0] == life }) else {
                error = ErrorText(summary: "The session changed. Remove the photos and add them again before sending.")
                return nil
            }
        }
        var receipt = planningReceipt
        var expected = expectedPlanning
        if captureSelection, mode.turn == nil, receipt == nil, planRevision == nil {
            guard let lineage = confirmedLineage else {
                error = ErrorText(summary: "Wait for the current session feed before sending.")
                return nil
            }
            receipt = PlanningReceipt(lineage: lineage, sequence: transcript.cursor)
            expected = state.planningSelected
        }
        guard expected == nil || (mode.turn == nil && receipt != nil) else { return nil }
        let item = Outgoing(
            id: EvID.make(),
            text: trimmed,
            mode: mode.wire,
            attachments: attachments,
            turn: mode.turn,
            expectedIncarnation: inputIncarnation,
            inputGeneration: inputLifeGeneration,
            planRevision: planRevision,
            planningReceipt: receipt,
            expectedPlanning: expected
        )
        outbox.append(item)
        sent = Sent(id: item.id, revision: (sent?.revision ?? 0) + 1)
        Task { await outbox.deliver(item.id, in: self, takeControlOnRefusal: true) }
        return item.id
    }

    /// What a steer says when its turn ended before it arrived.
    static let missedTurn = "Its turn ended before it arrived."

    func retry(_ item: Outgoing) {
        guard outbox.beginRetry(item.id) else { return }
        // sent again: it is the message to hold in view once more.
        sent = Sent(id: item.id, revision: (sent?.revision ?? 0) + 1)
        Task {
            if supportsSessionInputs != true {
                await resolveSessionInputs(force: true)
            }
            await outbox.deliver(item.id, in: self)
        }
    }

    /// Drops a message the server refused, handing it back whole, text
    /// and attachments, for editing. One whose delivery is unknown stays:
    /// edited and sent anew it could arrive twice, once under each id.
    func takeBack(_ item: Outgoing, forEditing: Bool = true) -> Outgoing? {
        outbox.takeBack(item.id, forEditing: forEditing)
    }

    /// The send of `id`, or of what took its place, failed.
    func failed(_ id: String) -> Bool {
        outgoing.contains { $0.id == id && $0.failure != nil }
    }

    /// Accepts the plan as read; how it went is in `handoff`. While an
    /// earlier handoff is unresolved, that one is sent again in its place.
    func accept(plan file: FileContent) async {
        await outbox.accept(plan: file, in: self)
    }
}
