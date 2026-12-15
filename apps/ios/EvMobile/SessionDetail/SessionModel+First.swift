import EvKit
import Foundation

/// The first message of a session started here, kept on disk by
/// `FirstInputs` until the server has it (#1566). Only that message
/// touches the store: its receipt, a refusal, or its journal record
/// settles it, and no other send does any storage work.
extension SessionModel {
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
        let recorded = transcript.items.compactMap { item -> UserItem? in
            if case let .user(user) = item.kind, user.input.id == id { return user }
            return nil
        }.first
        let sameLife = kept.input.expectedIncarnation.map { $0 == transcript.incarnation && !$0.isEmpty } ?? true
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
        guard let input = recovered, !recoveredDiscarded else { return }
        guard input.photos.isEmpty else {
            guard inputAvailable(input.expectedIncarnation, required: input.expectedIncarnation != nil) else {
                error = ErrorText(summary: "The original session is unavailable. The message was not sent.")
                return
            }
            Task { await uploadRecovered(input) }
            return
        }
        recovered = nil
        adopt(input)
    }

    /// Images the app ended before uploading go up now, as the person
    /// sends them, and are kept by their refs before the message goes.
    /// A failed upload leaves the message offered, photos and all.
    private func uploadRecovered(_ input: FirstInput) async {
        guard !uploadingRecovered else { return }
        uploadingRecovered = true
        defer { uploadingRecovered = false }
        var attachments: [Attachment] = []
        for (i, photo) in input.photos.enumerated() {
            // `upload` says why it failed.
            guard let attachment = await upload(photo.bytes, mime: photo.mime, name: "photo-\(i + 1)") else { return }
            attachments.append(attachment)
        }
        do {
            try await firsts.attach(attachments, to: input.id, at: ref)
        } catch {
            self.error = ErrorText(error)
            return
        }
        guard recovered?.id == input.id else { return }
        recovered = nil
        adopt(FirstInput(id: input.id, text: input.text, attachments: attachments, expectedIncarnation: input.expectedIncarnation))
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

    /// The server has the kept message, by its receipt, a refusal or its
    /// journal record: an offer of it goes too.
    func settleFirst(_ id: String, incarnation: String? = nil) async {
        guard id == tracked || id == recovered?.id else { return }
        await firsts.settle(id, at: ref, expectedIncarnation: incarnation)
        if let incarnation, !transcript.incarnation.isEmpty, transcript.incarnation != incarnation { return }
        if tracked == id { tracked = nil }
        if recovered?.id == id { recovered = nil }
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
