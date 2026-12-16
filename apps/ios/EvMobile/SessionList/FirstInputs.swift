import EvKit
import Foundation

/// The message a session was started with, kept on the phone from the
/// moment the session exists until its server has it (#1566). The page
/// that would send it may never appear if the system ends the app.
/// On relaunch the person decides whether to retry the same input ID or
/// discard it. A reused session ID alone does not establish ownership.
struct FirstInput: Codable, Hashable {
    let id: String
    let text: String
    /// Its images once uploaded to the session (#1568).
    var attachments: [Attachment] = []
    /// Its images before they reach the session: a start keeps them from
    /// the moment the session exists, so an app ended before the upload
    /// still has them to offer.
    var photos: [StagedPhoto] = []
    /// The life this input was first submitted to, if guarded.
    var expectedIncarnation: String?
    var planningReceipt: SessionModel.PlanningReceipt?
    var requiresPlanning = false
    /// Old records do not prove that no request left the device.
    var attempted = true
    /// Uploaded copies for a deliberate new draft; original bytes remain saved.
    var draftCopy: DraftCopy?

    struct DraftCopy: Codable, Hashable {
        let incarnation: String
        let attachments: [Attachment]
    }

    init(
        id: String,
        text: String,
        attachments: [Attachment] = [],
        photos: [StagedPhoto] = [],
        expectedIncarnation: String? = nil,
        planningReceipt: SessionModel.PlanningReceipt? = nil,
        requiresPlanning: Bool = false,
        attempted: Bool = true
    ) {
        self.id = id
        self.text = text
        self.attachments = attachments
        self.photos = photos
        self.expectedIncarnation = expectedIncarnation
        self.planningReceipt = planningReceipt
        self.requiresPlanning = requiresPlanning
        self.attempted = attempted
    }

    /// A file kept before images could be attached has none.
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        text = try c.decode(String.self, forKey: .text)
        attachments = try c.decodeIfPresent([Attachment].self, forKey: .attachments) ?? []
        photos = try c.decodeIfPresent([StagedPhoto].self, forKey: .photos) ?? []
        expectedIncarnation = try c.decodeIfPresent(String.self, forKey: .expectedIncarnation)
        planningReceipt = try c.decodeIfPresent(SessionModel.PlanningReceipt.self, forKey: .planningReceipt)
        requiresPlanning = try c.decodeIfPresent(Bool.self, forKey: .requiresPlanning) ?? false
        attempted = try c.decodeIfPresent(Bool.self, forKey: .attempted) ?? true
        draftCopy = try c.decodeIfPresent(DraftCopy.self, forKey: .draftCopy)
    }

    /// Nothing to send: no words, and no image either way.
    var isEmpty: Bool {
        text.isEmpty && attachments.isEmpty && photos.isEmpty
    }
}

/// An image picked for a first message, as it will be uploaded.
struct StagedPhoto: Codable, Hashable {
    let bytes: Data
    let mime: String
}

/// One small file per session, written before the start lets go of its
/// draft: a write that returned is on disk when the process is killed,
/// which a preference, flushed later by another process, may not be.
/// An actor, so a write, a read and a removal never overlap, and none
/// of it runs on the main actor. Only a start, the first send's outcome
/// and opening a session touch it.
actor FirstInputs {
    static let shared = FirstInputs(
        directory: URL.applicationSupportDirectory.appending(path: "first-inputs"), starts: .shared
    )

    /// What a start kept, for which session, and when.
    struct Kept: Codable, Equatable {
        let server: URL
        let session: String
        let input: FirstInput
        let at: Date
        /// The pairing it was kept under (`Endpoint.pairing`). A file
        /// without one is from before pairings were named: it does not
        /// decode, and is never offered.
        var pairing: String
    }

    struct StartTicket: Equatable {
        fileprivate let ref: SessionRef
        fileprivate let pairing: String
        fileprivate let at: Date
        fileprivate let metadata: FirstInput
        fileprivate let revision: UUID
        fileprivate let created: Bool
    }

    struct StartResult {
        let saved: Kept
        let ticket: StartTicket
    }

    private let directory: URL
    private var swept = false
    /// Photo starts kept from before their create request: settling the
    /// first message settles its start too.
    private let starts: PendingStarts?

    #if DEBUG
        /// Where a test stops the first send, to end the app there:
        /// `send`, before it goes; `receipt`, after the server took it.
        static let hold = ProcessInfo.processInfo.environment["EV_FIRST_INPUT_HOLD"]
    #endif

    init(directory: URL, starts: PendingStarts? = nil) {
        self.directory = directory
        self.starts = starts
    }

    /// Pins the original payload before a create hands off its draft.
    /// Retrying a handoff can reuse only the same pairing and input.
    func start(_ input: FirstInput, pairing: String, for ref: SessionRef) -> StartResult? {
        guard !input.isEmpty else { return nil }
        do {
            if var existing = files.read(ref) {
                guard existing.pairing == pairing, existing.input.id == input.id,
                      let saved = files.materialize(existing, at: ref),
                      saved.input.text == input.text, saved.input.photos == input.photos,
                      saved.input.requiresPlanning == input.requiresPlanning else { return nil }
                if existing.photoSet == nil {
                    existing = try files.write(saved, at: ref, verified: true)
                }
                return result(saved, record: existing, created: false)
            }
            let saved = Kept(server: ref.server, session: ref.id, input: input, at: .now, pairing: pairing)
            let record = try files.write(saved, at: ref, onlyNew: true)
            return result(saved, record: record, created: true)
        } catch {
            return nil
        }
    }

    /// Replace only the payload that this still-unsubmitted start kept.
    @discardableResult
    func replaceUnattempted(
        _ original: Attempt,
        with draft: Draft,
        photos: [StartPhoto],
        life: String,
        at ref: SessionRef
    ) throws -> StartTicket {
        guard let pairing = original.pairing?.pairing,
              !life.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              original.prompt?.mode == draft.mode,
              let record = files.read(ref), let kept = files.materialize(record, at: ref),
              kept.pairing == pairing, kept.input.id == original.firstInput,
              kept.input.expectedIncarnation == life, !kept.input.attempted,
              kept.input.text == original.prompt?.message,
              kept.input.photos == original.photos.map(\.staged),
              kept.input.requiresPlanning == (draft.mode == .plan)
        else {
            throw EvError(
                status: 0,
                code: "first_input_changed",
                message: "The saved message or mode changed. Review it in the session."
            )
        }
        let input = FirstInput(
            id: kept.input.id,
            text: draft.message,
            photos: photos.map(\.staged),
            expectedIncarnation: life,
            planningReceipt: kept.input.planningReceipt,
            requiresPlanning: kept.input.requiresPlanning,
            attempted: false
        )
        let replacement = Kept(server: kept.server, session: kept.session, input: input, at: kept.at, pairing: pairing)
        let updated = try files.write(replacement, at: ref, verified: true)
        guard let ticket = result(replacement, record: updated, created: false)?.ticket else { throw changedInput() }
        return ticket
    }

    func confirmPlanning(
        _ receipt: SessionModel.PlanningReceipt,
        id: String,
        life: String,
        at ref: SessionRef,
        pairing: String
    ) throws {
        var record = try record(ref, id: id, life: life, pairing: pairing)
        guard record.input.requiresPlanning,
              record.input.planningReceipt == nil || record.input.planningReceipt == receipt
        else {
            throw EvError(status: 0, code: "first_input_changed", message: "The saved message changed.")
        }
        record.input.planningReceipt = receipt
        try files.update(record, at: ref)
    }

    func markAttempted(_ input: FirstInput, life: String, at ref: SessionRef, pairing: String) throws {
        var record = try record(ref, id: input.id, life: life, pairing: pairing)
        guard record.input.text.trimmingCharacters(in: .whitespacesAndNewlines) == input.text,
              record.input.attachments == input.attachments, record.input.planningReceipt == input.planningReceipt
        else {
            throw changedInput()
        }
        record.input.attempted = true
        try files.update(record, at: ref)
    }

    /// Writes `input` for the session at `ref`; on disk when it returns.
    func keep(_ input: FirstInput, for ref: SessionRef, now: Date = .now, pairing: String = "") throws {
        let kept = Kept(server: ref.server, session: ref.id, input: input, at: now, pairing: pairing)
        try files.write(kept, at: ref)
    }

    /// What a start kept for the session at `ref` and has yet to send.
    /// It stays until the person sends or discards it, or the server is
    /// seen to have it: never dropped on a timer they cannot see.
    /// Only under the pairing it was kept under: the same address paired
    /// again is another owner, and gets nothing of this.
    func pending(_ ref: SessionRef, pairing: String = "") -> Kept? {
        guard let kept = stored(ref), kept.pairing == pairing else { return nil }
        return kept
    }

    /// An explicit draft replacement keeps the same ID. The first input wins
    /// even if its contents changed, provided its own photos are still intact.
    func keeps(_ id: String, at ref: SessionRef, pairing: String) -> Bool {
        guard let record = files.read(ref), record.pairing == pairing, record.input.id == id else { return false }
        return record.photoSet == nil || files.isIntact(record, at: ref)
    }

    private var files: FirstInputFiles {
        let files = FirstInputFiles(directory: directory)
        if !swept {
            swept = true
            files.sweepOrphans()
        }
        return files
    }

    private func result(_ saved: Kept, record: FirstInputFiles.Record, created: Bool) -> StartResult? {
        guard let set = record.photoSet else {
            return nil
        }
        var metadata = saved.input
        metadata.photos = []
        let ticket = StartTicket(
            ref: SessionRef(server: saved.server, id: saved.session),
            pairing: saved.pairing,
            at: saved.at,
            metadata: metadata,
            revision: set.id,
            created: created
        )
        return StartResult(saved: saved, ticket: ticket)
    }

    private func matches(_ record: FirstInputFiles.Record, ticket: StartTicket, ref: SessionRef) -> Bool {
        ticket.ref == ref && record.photoSet?.id == ticket.revision
            && record.pairing == ticket.pairing && record.at == ticket.at
            && record.input.id == ticket.metadata.id && record.input.text == ticket.metadata.text
            && record.input.expectedIncarnation == ticket.metadata.expectedIncarnation
            && record.input.requiresPlanning == ticket.metadata.requiresPlanning
    }

    func isCurrent(_ ticket: StartTicket, at ref: SessionRef) -> Bool {
        guard let record = files.read(ref) else { return false }
        return matches(record, ticket: ticket, ref: ref)
    }

    /// Verify bytes at the handoff before another copy may be retired.
    func isIntact(_ ticket: StartTicket, at ref: SessionRef) -> Bool {
        guard let record = files.read(ref), matches(record, ticket: ticket, ref: ref) else { return false }
        return files.isIntact(record, at: ref) && isCurrent(ticket, at: ref)
    }

    /// Undo only a newly created record that no one has changed.
    func rollback(_ ticket: StartTicket, at ref: SessionRef) {
        guard ticket.created, ticket.ref == ref else { return }
        files.remove(ref) { record in
            record.photoSet?.id == ticket.revision && record.pairing == ticket.pairing
                && record.at == ticket.at && record.input == ticket.metadata
        }
    }

    private func record(_ ref: SessionRef, id: String, life: String, pairing: String) throws -> FirstInputFiles.Record {
        guard let record = files.read(ref), record.pairing == pairing, record.input.id == id,
              record.input.expectedIncarnation == life else { throw changedInput() }
        return record
    }

    private func changedInput() -> EvError {
        EvError(status: 0, code: "first_input_changed", message: "The saved message changed.")
    }

    private func stored(_ ref: SessionRef) -> Kept? {
        files.read(ref).flatMap { files.materialize($0, at: ref) }
    }

    /// Keep uploaded refs while retaining the original bytes until acceptance.
    /// Only while the file still holds that input, not a newer start's.
    func attach(_ attachments: [Attachment], to id: String, life: String, at ref: SessionRef, pairing: String) throws {
        var record = try record(ref, id: id, life: life, pairing: pairing)
        guard !life.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              (record.photoSet?.photos.count ?? record.input.photos.count) == attachments.count,
              record.input.attachments.isEmpty || record.input.attachments == attachments,
              !record.input.attempted || record.input.attachments == attachments
        else {
            throw EvError(status: 0, code: "first_input_changed", message: "The saved message changed.")
        }
        record.input.attachments = attachments
        try files.update(record, at: ref)
    }

    func keepRecoveredPhotos(
        _ uploaded: FirstInput.DraftCopy, matching original: FirstInput,
        forDraft: Bool, at ref: SessionRef, pairing: String
    ) throws -> FirstInput {
        let life = uploaded.incarnation
        let attachments = uploaded.attachments
        guard !life.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              var record = files.read(ref), let kept = files.materialize(record, at: ref),
              kept.pairing == pairing, kept.input == original,
              forDraft || kept.input.expectedIncarnation == life,
              forDraft || kept.input.attachments.isEmpty || kept.input.attachments == attachments
        else {
            throw EvError(status: 0, code: "first_input_changed", message: "The saved message changed.")
        }
        var input = kept.input
        if forDraft {
            input.draftCopy = uploaded
            record.input.draftCopy = uploaded
        } else {
            input.attachments = attachments
            record.input.attachments = attachments
        }
        try files.update(record, at: ref)
        return input
    }

    /// Persist the guard before the first request can leave the phone.
    func pin(_ incarnation: String, input id: String, at ref: SessionRef, pairing: String) throws {
        guard var record = files.read(ref),
              record.pairing == pairing, record.input.id == id,
              record.input.expectedIncarnation == nil || record.input.expectedIncarnation == incarnation
        else { throw changedInput() }
        record.input.expectedIncarnation = incarnation
        try files.update(record, at: ref)
    }

    /// The input `id` of the session at `ref` needs keeping no more: the
    /// server has it or the person explicitly discards it. Its file
    /// goes only if it still holds that input, not a newer start's.
    func settle(_ id: String, at ref: SessionRef, expectedIncarnation: String? = nil) async {
        if let expectedIncarnation {
            guard let kept = files.read(ref), kept.input.id == id,
                  kept.input.expectedIncarnation == expectedIncarnation else { return }
        }
        // a photo start handed off as this input is done with as well:
        // after a relaunch it is not offered again under the same id.
        // a start that could not be retired keeps this input on disk as
        // well, so the two agree after a relaunch (#1893).
        if let starts, await !starts.settle(server: ref.server, session: ref.id, input: id) {
            return
        }
        files.remove(ref) { record in
            record.input.id == id
                && (expectedIncarnation.map { record.input.expectedIncarnation == $0 } ?? true)
        }
    }
}
