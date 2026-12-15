import EvKit
import Foundation

/// The message a session was started with, kept on the phone from the
/// moment the session exists until its server has it (#1566). The page
/// that sends it may never get to: the system can end the app between
/// the start and the send. Opening the session again sends it once more
/// under the same id, which the server knows if it already has it.
/// After a relaunch it is never sent on its own: the person sends it or
/// discards it, since by then the session may be another one under the
/// same id.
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

    private let directory: URL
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

    /// The id a start's first message goes under, and whether it is kept
    /// on disk: only then may the start let go of its draft. A start with
    /// no message, as one by voice, keeps nothing.
    /// `id` is the attempt's, fixed before its create request, so a start
    /// handed off twice is still one input.
    func start(
        _ text: String, photos: [StagedPhoto] = [], id: String = EvID.make(), pairing: String = "",
        incarnation: String? = nil, planningReceipt: SessionModel.PlanningReceipt? = nil,
        requiresPlanning: Bool = false,
        for ref: SessionRef
    ) -> (id: String, kept: Bool) {
        let result = startTracked(
            text,
            photos: photos,
            id: id,
            pairing: pairing,
            incarnation: incarnation,
            planningReceipt: planningReceipt,
            requiresPlanning: requiresPlanning,
            for: ref
        )
        return (result.id, result.kept)
    }

    func startTracked(
        _ text: String, photos: [StagedPhoto], id: String, pairing: String, incarnation: String?,
        planningReceipt: SessionModel.PlanningReceipt?, requiresPlanning: Bool, for ref: SessionRef
    ) -> (id: String, kept: Bool, created: Bool) {
        let input = FirstInput(
            id: id,
            text: text,
            photos: photos,
            expectedIncarnation: incarnation,
            planningReceipt: planningReceipt,
            requiresPlanning: requiresPlanning,
            attempted: incarnation == nil
        )
        guard !input.isEmpty else { return (id, true, false) }
        do {
            if let existing = files.read(ref) {
                guard existing.pairing == pairing, existing.input.id == id,
                      let saved = files.materialize(existing, at: ref) else { return (id, false, false) }
                let matches = saved.input.text == text && saved.input.photos == photos
                    && saved.input.requiresPlanning == requiresPlanning
                return (id, matches, false)
            }
            if FileManager.default.fileExists(atPath: files.manifest(ref).path(percentEncoded: false)) {
                return (id, false, false)
            }
            try keep(input, for: ref, pairing: pairing)
            return (id, true, true)
        } catch {
            return (id, false, false)
        }
    }

    /// Replace only the payload that this still-unsubmitted start kept.
    func replaceUnattempted(
        _ original: Attempt,
        with draft: Draft,
        photos: [StartPhoto],
        life: String,
        at ref: SessionRef,
        pairing: String
    ) throws {
        guard !life.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              original.prompt?.mode == draft.mode,
              let kept = stored(ref), kept.pairing == pairing, kept.input.id == original.firstInput,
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
        try keep(input, for: ref, now: kept.at, pairing: pairing)
    }

    func confirmPlanning(
        _ receipt: SessionModel.PlanningReceipt,
        id: String,
        life: String,
        at ref: SessionRef,
        pairing: String
    ) throws {
        guard var record = files.read(ref) else { throw changedInput() }
        let kept = record.kept
        guard kept.pairing == pairing, kept.input.id == id,
              kept.input.expectedIncarnation == life, kept.input.requiresPlanning,
              kept.input.planningReceipt == nil || kept.input.planningReceipt == receipt
        else {
            throw EvError(status: 0, code: "first_input_changed", message: "The saved message changed.")
        }
        var input = kept.input
        input.planningReceipt = receipt
        record.input = input
        try files.update(record, at: ref)
    }

    func markAttempted(
        _ id: String,
        life: String,
        text: String,
        attachments: [Attachment],
        planningReceipt: SessionModel.PlanningReceipt?,
        at ref: SessionRef,
        pairing: String
    ) throws {
        guard var record = files.read(ref) else { throw changedInput() }
        let kept = record.kept
        guard kept.pairing == pairing, kept.input.id == id,
              kept.input.expectedIncarnation == life,
              kept.input.text.trimmingCharacters(in: .whitespacesAndNewlines) == text,
              kept.input.attachments == attachments, kept.input.planningReceipt == planningReceipt
        else {
            throw EvError(status: 0, code: "first_input_changed", message: "The saved message changed.")
        }
        var input = kept.input
        input.attempted = true
        record.input = input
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

    /// The file's record for `ref`, whatever pairing kept it.
    private var files: FirstInputFiles { FirstInputFiles(directory: directory) }

    private func changedInput() -> EvError {
        EvError(status: 0, code: "first_input_changed", message: "The saved message changed.")
    }

    private func stored(_ ref: SessionRef) -> Kept? {
        files.read(ref).flatMap { files.materialize($0, at: ref) }
    }

    /// Keep uploaded refs while retaining the original bytes until acceptance.
    /// Only while the file still holds that input, not a newer start's.
    func attach(_ attachments: [Attachment], to id: String, life: String, at ref: SessionRef, pairing: String) throws {
        guard var record = files.read(ref) else { throw changedInput() }
        let kept = record.kept
        guard !life.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty, kept.pairing == pairing,
              kept.input.id == id,
              kept.input.expectedIncarnation == life,
              (record.photoSet?.photos.count ?? kept.input.photos.count) == attachments.count,
              kept.input.attachments.isEmpty || kept.input.attachments == attachments,
              !kept.input.attempted || kept.input.attachments == attachments
        else {
            throw EvError(status: 0, code: "first_input_changed", message: "The saved message changed.")
        }
        var input = kept.input
        input.attachments = attachments
        record.input = input
        try files.update(record, at: ref)
    }

    func keepRecoveredPhotos(
        _ attachments: [Attachment], matching original: FirstInput, life: String,
        forDraft: Bool, at ref: SessionRef, pairing: String
    ) throws -> FirstInput {
        guard !life.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              let kept = stored(ref), kept.pairing == pairing, kept.input == original,
              forDraft || kept.input.expectedIncarnation == life,
              forDraft || kept.input.attachments.isEmpty || kept.input.attachments == attachments
        else {
            throw EvError(status: 0, code: "first_input_changed", message: "The saved message changed.")
        }
        var input = kept.input
        if forDraft {
            input.draftCopy = FirstInput.DraftCopy(incarnation: life, attachments: attachments)
        } else {
            input.attachments = attachments
        }
        guard var record = files.read(ref) else { throw changedInput() }
        if record.photoSet == nil {
            record.input = input
        } else {
            var metadata = input
            metadata.photos = []
            record.input = metadata
        }
        try files.update(record, at: ref)
        return input
    }

    /// Persist the guard before the first request can leave the phone.
    func pin(_ incarnation: String, input id: String, at ref: SessionRef, pairing: String) throws {
        guard var record = files.read(ref) else { throw changedInput() }
        var kept = record.kept
        guard kept.pairing == pairing, kept.input.id == id,
              kept.input.expectedIncarnation == nil || kept.input.expectedIncarnation == incarnation
        else { throw EvError(
            status: 0,
            code: "first_input_changed",
            message: "Could not keep the first message's session identity"
        ) }
        var input = kept.input
        input.expectedIncarnation = incarnation
        kept = Kept(server: kept.server, session: kept.session, input: input, at: kept.at, pairing: kept.pairing)
        record.input = kept.input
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
        guard let kept = files.read(ref), kept.input.id == id,
              expectedIncarnation.map({ kept.input.expectedIncarnation == $0 }) ?? true
        else { return }
        do {
            try FileManager.default.removeItem(at: files.manifest(ref))
            files.cleanup(ref)
        } catch {
            return
        }
    }
}
