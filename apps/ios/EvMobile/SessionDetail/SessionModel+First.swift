import EvKit
import Foundation

/// The first message of a session started here, kept on disk by
/// `FirstInputs` until the server has it (#1566). Only that message
/// touches the store: its receipt, journal record or explicit discard
/// settles it, and no other send does any storage work.
extension SessionModel {
    func keptFirst(_ id: String) async -> FirstInput? {
        guard let kept = await firsts.pending(ref, pairing: client.endpoint.pairing), kept.input.id == id
        else { return nil }
        return kept.input
    }

    func pinFirst(_ id: String, incarnation: String) async throws {
        try await firsts.pin(incarnation, input: id, at: ref, pairing: client.endpoint.pairing)
    }

    func markFirstAttempted(_ item: Outgoing, incarnation: String) async throws {
        try await firsts.markAttempted(
            FirstInput(
                id: item.id,
                text: item.text,
                attachments: item.attachments,
                planningReceipt: item.planningReceipt
            ),
            life: incarnation, at: ref, pairing: client.endpoint.pairing
        )
    }

    func needsNewDraft(_ input: FirstInput) -> Bool {
        input.expectedIncarnation == nil || (input.requiresPlanning && input.planningReceipt == nil)
            || (inputIncarnation.map { $0 != input.expectedIncarnation } ?? false)
    }

    /// A session opened from the list, whose start the app may have ended
    /// before it sent its message, once its replay is in. A journal that
    /// holds the kept input settles it. Otherwise the message is offered,
    /// never sent on its own: the session may be a new one under the same
    /// id by now, and only the server could tell for certain.
    func recoverFirst() async {
        guard tracked == nil, recovered == nil,
              let kept = await firsts.pending(ref, pairing: client.endpoint.pairing)
        else { return }
        let id = kept.input.id
        let recorded = transcript.items.lazy.compactMap { item -> UserItem? in
            if case let .user(user) = item.kind, user.input.id == id {
                return user
            }
            return nil
        }.first
        let sameLife = kept.input.expectedIncarnation.map { $0 == transcript.incarnation && !$0.isEmpty } ?? false
        if let recorded, sameLife {
            if case .discarded = recorded.state {
                recovered = kept.input
                recoveredDiscarded = true
            } else {
                await firsts.settle(id, at: ref)
            }
        } else {
            recovered = kept.input
            recoveredDiscarded = false
        }
    }

    /// The person sends the offered message: under its kept id, kept on
    /// disk until the server has it.
    func sendRecovered() {
        guard let input = recovered, !recoveredDiscarded, !needsNewDraft(input) else { return }
        guard input.photos.isEmpty else {
            guard inputAvailable(input.expectedIncarnation) else {
                error = ErrorText(
                    summary: supportsSessionInputs == false ? Self.upgradeMessage
                        : "The original session is unavailable. The message was not sent."
                )
                return
            }
            Task { await uploadRecovered(input) }
            return
        }
        recovered = nil
        adopt(input)
    }

    /// Copy, never resend, an unpinned recovered message. Its original file
    /// survives until the person explicitly discards it.
    func copyRecoveredToDraft(_ input: FirstInput) async -> (String, [Attachment])? {
        guard recovered == input, !uploadingRecovered else { return nil }
        let life: String
        do { life = try setupIncarnation() } catch {
            self.error = ErrorText(error)
            return nil
        }
        guard !input.photos.isEmpty else {
            if !input.attachments.isEmpty, input.expectedIncarnation != life {
                error = ErrorText(summary: "The saved photos are only available in the original session.")
                return nil
            }
            rememberDraftAttachments(input.attachments, incarnation: life)
            return (input.text, input.attachments)
        }
        let generation = inputLifeGeneration
        guard let saved = await prepareRecoveredPhotos(input, life: life, forDraft: true),
              generation == inputLifeGeneration, inputAvailable(life), recovered == saved,
              let copy = saved.draftCopy else { return nil }
        rememberDraftAttachments(copy.attachments, incarnation: life)
        return (saved.text, copy.attachments)
    }

    /// Images the app ended before uploading go up now, as the person
    /// sends them. Their bytes remain on disk until the message is accepted.
    private func uploadRecovered(_ input: FirstInput) async {
        guard let life = input.expectedIncarnation else { return }
        let generation = inputLifeGeneration
        guard let saved = await prepareRecoveredPhotos(input, life: life, forDraft: false),
              generation == inputLifeGeneration, inputAvailable(life), recovered == saved else { return }
        recovered = nil
        adopt(saved)
    }

    /// Save the exact refs before sending the input or returning a draft.
    private func prepareRecoveredPhotos(_ input: FirstInput, life: String, forDraft: Bool) async -> FirstInput? {
        guard !uploadingRecovered, inputAvailable(life), recovered == input else { return nil }
        let generation = inputLifeGeneration
        let pairing = client.endpoint.pairing
        uploadingRecovered = true
        defer { uploadingRecovered = false }
        func current() -> Bool {
            generation == inputLifeGeneration && inputAvailable(life) && recovered == input
        }
        let attachments: [Attachment]
        if input.expectedIncarnation == life, input.attachments.count == input.photos.count {
            attachments = input.attachments
        } else if let copy = input.draftCopy, copy.incarnation == life, copy.attachments.count == input.photos.count {
            attachments = copy.attachments
        } else {
            var uploaded: [Attachment] = []
            for (i, photo) in input.photos.enumerated() {
                guard let attachment = await upload(
                    photo.bytes, mime: photo.mime, name: "photo-\(i + 1)", expectedIncarnation: life
                ), current() else { return nil }
                uploaded.append(attachment)
            }
            attachments = uploaded
        }
        do {
            let saved = try await firsts.keepRecoveredPhotos(
                FirstInput.DraftCopy(incarnation: life, attachments: attachments),
                matching: input, forDraft: forDraft, at: ref, pairing: pairing
            )
            guard current(), client.endpoint.pairing == pairing else { return nil }
            recovered = saved
            return saved
        } catch {
            self.error = ErrorText(error)
            return nil
        }
    }

    /// The person does not want the offered message: it is forgotten.
    func discardRecovered() async {
        guard let input = recovered else { return }
        recovered = nil
        recoveredDiscarded = false
        await firsts.settle(input.id, at: ref)
    }

    private var ref: SessionRef {
        SessionRef(server: client.endpoint.baseURL, id: id)
    }

    /// The server has the kept message, by its receipt or its journal
    /// record: an offer of it goes too.
    func settleFirst(_ id: String, incarnation: String? = nil) async {
        guard id == tracked || id == recovered?.id else { return }
        await firsts.settle(id, at: ref, expectedIncarnation: incarnation)
        if let incarnation, !transcript.incarnation.isEmpty, transcript.incarnation != incarnation {
            return
        }
        if tracked == id {
            tracked = nil
        }
        if recovered?.id == id {
            recovered = nil
        }
    }

    /// A test's stop for the first message, `send` before it goes or
    /// `receipt` after the server took it, so it can end the app there.
    func holdFirst(_ id: String, at point: String) async {
        #if DEBUG
            if id == tracked, FirstInputs.hold == point {
                try? await Task.sleep(for: .seconds(3600))
            }
        #endif
    }
}

extension SessionModel.Outgoing {
    mutating func restoreGuards(_ kept: FirstInput, created: Bool) {
        if kept.expectedIncarnation == expectedIncarnation {
            uncertain = kept.attempted
            planningReceipt = kept.planningReceipt
            expectedPlanning = kept.planningReceipt == nil ? nil : true
            if kept.requiresPlanning, kept.planningReceipt == nil {
                expectedIncarnation = nil
            }
        } else if kept.expectedIncarnation != nil {
            uncertain = true
        } else if created {
            expectedIncarnation = nil
            uncertain = true
        }
    }
}
