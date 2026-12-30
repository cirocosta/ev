import EvKit
import Foundation
import Observation

/// The retry and durable handoff state for one new-session page.
@MainActor @Observable
final class SessionStart {
    var attempt: Attempt?
    var restoring = false
    /// A made session whose photos still need uploading.
    var created: (session: SessionInfo, attempt: Attempt)?
    /// The saved or edited payload chosen for a resumed start.
    var resumeChoice: (id: String, useDraft: Bool)?

    enum Outcome {
        case ready(SessionInfo, Attempt)
        case waiting(Started, String)
    }

    /// A new pairing cannot resume the old session's uploads.
    func checkPairing(in model: SessionsModel) throws {
        guard let saved = created, let original = saved.attempt.pairing,
              let current = model.client(for: saved.attempt.machine)?.endpoint, current != original
        else { return }
        created = nil
        resumeChoice = nil
        throw StartRefusal(StartPairing.replaced)
    }

    func replaceDraft(_ id: String, draft: Draft, photos: [StartPhoto], model: SessionsModel) async -> String? {
        if let failure = await replaceCreatedDraft(id, draft: draft, photos: photos, model: model) {
            return failure
        }
        return await replacePendingDraft(id, draft: draft, photos: photos, model: model)
    }

    /// Replace only the saved payload selected for this attempt.
    private func replaceCreatedDraft(
        _ id: String,
        draft: Draft,
        photos images: [StartPhoto],
        model: SessionsModel
    ) async -> String? {
        guard var saved = created, saved.attempt.id == id else { return nil }
        let machine = saved.attempt.machine
        guard let pairing = saved.attempt.pairing, model.client(for: machine)?.endpoint == pairing else {
            return StartPairing.replaced
        }
        do {
            let ref = SessionRef(server: machine, id: saved.session.id)
            let ticket = try await FirstInputs.shared.replaceUnattempted(
                saved.attempt, with: draft, photos: images, life: saved.session.incarnation, at: ref
            )
            guard model.client(for: machine)?.endpoint == pairing else { throw StartRefusal(StartPairing.replaced) }
            guard created?.attempt == saved.attempt else {
                throw StartRefusal("The saved message changed. Review it in the session.")
            }
            ResumePayload.useDraft(&saved.attempt, draft: draft, photos: images)
            saved.attempt.firstInputTicket = ticket
            created = saved
        } catch {
            return ErrorText(error)?.summary ?? error.localizedDescription
        }
        return nil
    }

    private func replacePendingDraft(
        _ id: String,
        draft: Draft,
        photos images: [StartPhoto],
        model: SessionsModel
    ) async -> String? {
        if let saved = attempt, saved.id == id {
            guard let pairing = saved.pairing, model.client(for: saved.machine)?.endpoint == pairing else {
                resumeChoice = nil
                return StartPairing.replaced
            }
            let ref = SessionRef(server: saved.machine, id: saved.id)
            if let kept = await FirstInputs.shared.pending(ref, pairing: pairing.pairing) {
                do {
                    guard let life = kept.input.expectedIncarnation else {
                        throw StartRefusal(
                            "The original session identity is unavailable. Review the saved message in the session."
                        )
                    }
                    try await FirstInputs.shared.replaceUnattempted(
                        saved,
                        with: draft,
                        photos: images,
                        life: life,
                        at: ref
                    )
                    guard model.client(for: saved.machine)?.endpoint == pairing else {
                        throw StartRefusal(StartPairing.replaced)
                    }
                } catch {
                    resumeChoice = nil
                    return ErrorText(error)?.summary ?? error.localizedDescription
                }
            }
            guard attempt == saved else {
                return "The saved message changed. Review it in the session."
            }
            var updated = saved
            ResumePayload.useDraft(&updated, draft: draft, photos: images)
            attempt = updated
        }
        return nil
    }

    /// Send and prepare the selected attempt, preserving it when a reply is lost.
    func create(
        _ initial: Attempt, live: Bool, model: SessionsModel, progress: (String) -> Void
    ) async throws -> Outcome {
        var attempt = initial
        guard let client = attempt.client(in: model) else {
            // paired again since it was sent: its tries were the old pairing's.
            self.attempt = nil
            guard model.client(for: attempt.machine) != nil else { throw URLError(.cannotFindHost) }
            throw StartRefusal(StartPairing.replaced)
        }
        // A retry stays on its original machine even if automatic placement
        // would send a new start elsewhere. Keep the attempt on refusal.
        let destination = model.machines.first { $0.client === client }
        guard destination?.isCompatible == true else {
            throw StartRefusal(destination?.error?.summary ?? "Wait for the original machine to reconnect.")
        }
        let server: ServerInfo? = if attempt.requiresGuardedInput {
            try await attempt.requireGuardedServer(on: client, in: model)
        } else {
            nil
        }
        try attempt.prepare(on: client)
        self.attempt = attempt
        let session: SessionInfo
        do {
            session = try await send(attempt, on: client, live: live, progress: progress)
        } catch {
            let finished = await attempt.settle(after: error, usesIssueInputs: !attempt.issues.isEmpty) {
                _ = try await client.session($0)
            }
            if finished {
                await PendingStarts.shared.remove(server: attempt.machine, session: attempt.id)
            }
            self.attempt = finished ? nil : attempt
            throw error
        }
        try attempt.pinGoal(session: session)
        self.attempt = attempt
        let outcome = try await prepareCreated(attempt, session: session, client: client, server: server, model: model)
        self.attempt = nil
        return outcome
    }

    /// Verify the saved input and apply the selected mode before opening.
    private func prepareCreated(
        _ initial: Attempt, session: SessionInfo, client: EvClient, server: ServerInfo?, model: SessionsModel
    ) async throws -> Outcome {
        var attempt = initial
        if attempt.requiresFirstInput {
            let admitted = try await StartPairing.admitFirst(
                attempt, session: session, client: client, current: { model.client(for: attempt.machine)?.endpoint }
            )
            switch admitted {
            case let .ready(ticket):
                attempt.firstInputTicket = ticket
            case .review:
                let ref = SessionRef(server: attempt.machine, id: session.id)
                resumeChoice = nil
                return .waiting(
                    Started(ref: ref, message: "", pairing: attempt.pairing, recovers: true),
                    "The session started, but its original identity is unknown. Open it to review your saved message."
                )
            }
        }
        do {
            attempt.planningReceipt = try await attempt.beginMode(
                on: client,
                in: model,
                session: session,
                server: server
            )
            if let receipt = attempt.planningReceipt {
                try await FirstInputs.shared.confirmPlanning(
                    receipt,
                    id: attempt.firstInput,
                    life: session.incarnation,
                    at: SessionRef(server: attempt.machine, id: session.id),
                    pairing: client.endpoint.pairing
                )
            }
        } catch let refusal as EvError where attempt.refusedGoal(refusal) {
            let ref = SessionRef(server: attempt.machine, id: session.id)
            return .waiting(
                Started(ref: ref, message: "", pairing: attempt.pairing),
                ErrorText(refusal)?.summary ?? refusal.localizedDescription
            )
        }
        return .ready(session, attempt)
    }

    /// The start's message is kept: its shared files and pending start
    /// go, and its photos go up to the session, through the pairing it
    /// was sent on. A failed upload leaves the made session to resume.
    func upload(
        _ staged: [StartPhoto], to session: SessionInfo, after done: Attempt,
        model: SessionsModel, progress: (String) -> Void
    ) async throws -> [Attachment] {
        let ref = SessionRef(server: done.machine, id: session.id)
        #if DEBUG
            if PendingStarts.hold == "handoff", !staged.isEmpty {
                try? await Task.sleep(for: .seconds(3600))
            }
        #endif
        // its photos are marked in the inbox before the record goes.
        guard let pairing = done.pairing, model.client(for: done.machine)?.endpoint == pairing else {
            throw StartRefusal(StartPairing.replaced)
        }
        if done.requiresFirstInput {
            guard let ticket = done.firstInputTicket, await FirstInputs.shared.isCurrent(ticket, at: ref),
                  model.client(for: done.machine)?.endpoint == pairing
            else {
                throw StartRefusal("The saved message changed. Review it in the session.")
            }
        }
        await PendingStarts.shared.retire(
            server: done.machine, session: session.id, input: done.firstInput, pairing: pairing.pairing
        )
        resumeChoice = nil
        #if DEBUG
            if PendingStarts.hold == "upload", !staged.isEmpty {
                try? await Task.sleep(for: .seconds(3600))
            }
        #endif
        let attachments: [Attachment]
        do {
            attachments = try await StartPhoto.upload(staged, to: session, after: done, in: model, progress: progress)
        } catch {
            if let current = model.client(for: done.machine)?.endpoint, current != done.pairing {
                created = nil
                resumeChoice = nil
            } else {
                created = (session, done)
            }
            throw error
        }
        try await keepAttachments(attachments, input: done.firstInput, session: session, done: done, ref: ref)
        created = nil
        return attachments
    }

    /// Keep uploaded references and their bytes before handing off the message.
    private func keepAttachments(
        _ attachments: [Attachment], input: String, session: SessionInfo, done: Attempt, ref: SessionRef
    ) async throws {
        if !attachments.isEmpty {
            guard let pairing = done.pairing else { throw StartRefusal(StartPairing.replaced) }
            do {
                // keep both the refs and the original bytes before handing off.
                try await FirstInputs.shared.attach(
                    attachments,
                    to: input,
                    life: session.incarnation,
                    at: ref,
                    pairing: pairing.pairing
                )
            } catch {
                created = (session, done)
                throw error
            }
        }
    }

    /// One try of the request; a photo start is on disk before it goes.
    private func send(
        _ attempt: Attempt, on client: EvClient, live: Bool, progress: (String) -> Void
    ) async throws -> SessionInfo {
        try await keepPending(attempt, live: live)
        return try await attempt.send(on: client, issues: attempt.issues, progress: progress)
    }

    /// Keeps a photo start on disk before its request goes, so a relaunch
    /// while it is out can resume it rather than lose the photos.
    private func keepPending(_ attempt: Attempt, live: Bool) async throws {
        guard !live, let pending = PendingStart(attempt, inbox: ShareInbox()) else { return }
        do {
            try await PendingStarts.shared.save(pending)
        } catch {
            throw StartRefusal("The photos could not be kept for this start. Nothing was sent.")
        }
        #if DEBUG
            if PendingStarts.hold == "create" {
                try? await Task.sleep(for: .seconds(3600))
            }
        #endif
    }
}

extension SessionStart {
    /// Freeze the message that Start will send before the first suspension.
    /// A choice belongs to one attempt, even when the destination changes.
    struct Payload {
        let draft: Draft
        let photos: [StartPhoto]
        let asksChoice: Bool
        let replacing: String?
        let goalPhotoConflict: Bool
        let canSend: Bool

        /// A saved draft replacement belongs to the attempt at the tap.
        /// A fleet refresh while saving it may change which start matches.
        func checkReplacement(resuming attempt: Attempt?) throws {
            if let replacing, replacing != attempt?.id {
                throw StartRefusal("The start changed while saving the draft. Review the selection and try again.")
            }
        }
    }

    func payload(resuming saved: Attempt?, draft: Draft, photos: DraftPhotos) -> Payload {
        let choice = resumeChoice.flatMap { $0.id == saved?.id ? $0.useDraft : nil }
        let selected = choice == false ? saved : nil
        let message = selected?.prompt ?? draft
        let images = selected?.photos ?? photos.items
        let asks = choice == nil && saved.map { ResumePayload.differs($0, draft: draft, photos: photos.items) } == true

        // A scan can find a photo. Wait for it without warning about an empty inbox.
        let pending = selected == nil && photos.isPreparing
        let checking = selected == nil && (restoring || photos.adopting)
        let conflict = message.mode == .goal && (pending || !images.isEmpty)
        let ready = !asks && !checking && !pending && !conflict
        return Payload(
            draft: message,
            photos: images,
            asksChoice: asks,
            replacing: choice == true ? saved?.id : nil,
            goalPhotoConflict: conflict,
            canSend: ready && (!message.message.isEmpty || !images.isEmpty)
        )
    }
}
