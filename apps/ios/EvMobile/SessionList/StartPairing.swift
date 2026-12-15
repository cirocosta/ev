import EvKit
import Foundation

/// A start belongs to the pairing it was sent on (#1691). Its retries, the
/// page it opens and that page's first message and room go through that
/// pairing only. When the machine is paired again while the start is
/// under way, or before a start that finished in the background is
/// opened, nothing is sent or opened under the new pairing by itself: the
/// draft stays, and the person starts again.
enum StartPairing {
    /// What the page says when that happens.
    static let replaced = "This machine was paired again while the session started. "
        + "Your words are still here: start again to send them."

    enum Admission {
        case ready
        case review
    }

    /// Keeps the first input and decides whether the created session can send it.
    /// An unbound uncertain input is offered for review instead.
    @MainActor static func admitFirst(
        _ attempt: Attempt, session: SessionInfo, client: EvClient, current: () -> Endpoint?
    ) async throws -> Admission {
        let ref = SessionRef(server: attempt.machine, id: session.id)
        let life = session.incarnation.trimmingCharacters(in: .whitespacesAndNewlines)
        let message = attempt.prompt?.message ?? ""
        let knownLife: String? = attempt.uncertain || life.isEmpty ? nil : session.incarnation
        guard let written = await keep(
                  message, photos: attempt.photos.map(\.staged), for: ref, after: attempt,
                  incarnation: knownLife, current: current
              ), written.kept, let saved = await FirstInputs.shared.pending(ref, pairing: client.endpoint.pairing),
              saved.input.id == attempt.firstInput, saved.input.text == message,
              saved.input.photos == attempt.photos.map(\.staged),
              saved.input.requiresPlanning == (attempt.prompt?.mode == .plan)
        else {
            throw StartRefusal("The original session identity is unavailable. Review the saved message in the session.")
        }
        if saved.input.expectedIncarnation == nil, await recoverUnbound(attempt, at: ref, current: current) {
            return .review
        }
        guard let pinned = saved.input.expectedIncarnation, !pinned.isEmpty, pinned == session.incarnation else {
            throw StartRefusal("The original session identity is unavailable. Review the saved message in the session.")
        }
        return .ready
    }

    /// Hand an uncertain create to recovery without adopting the reply's life.
    @MainActor static func recoverUnbound(
        _ attempt: Attempt, at ref: SessionRef, firsts: FirstInputs = .shared,
        starts: PendingStarts = .shared, current: () -> Endpoint?
    ) async -> Bool {
        guard attempt.uncertain, let pairing = attempt.pairing, pairing == current(),
              let saved = await firsts.pending(ref, pairing: pairing.pairing),
              saved.input.id == attempt.firstInput, saved.input.expectedIncarnation == nil,
              saved.input.attempted, saved.input.text == (attempt.prompt?.message ?? ""),
              saved.input.photos == attempt.photos.map(\.staged), pairing == current(),
              await starts.retire(
                  server: ref.server,
                  session: ref.id,
                  input: attempt.firstInput,
                  pairing: pairing.pairing
              ) != nil else { return false }
        return pairing == current()
    }

    /// Keeps the start's first message on disk for the session at `ref`
    /// (see `FirstInputs`), while `done` still lands on its pairing:
    /// `current` is the machine's pairing as it is at each call. Nil when
    /// it does not: nothing is left for a later recovery under the new
    /// pairing to offer, and the draft stays.
    @MainActor static func keep(
        _ message: String, photos: [StagedPhoto] = [], for ref: SessionRef, after done: Attempt,
        incarnation: String? = nil,
        in store: FirstInputs = .shared, current: () -> Endpoint?
    ) async -> (id: String, kept: Bool)? {
        guard let pairing = done.pairing, pairing == current() else { return nil }
        let written = await store.startTracked(
            message, photos: photos, id: done.firstInput, pairing: pairing.pairing,
            incarnation: incarnation, planningReceipt: done.planningReceipt,
            requiresPlanning: done.prompt?.mode == .plan, for: ref
        )
        guard pairing == current() else {
            if written.created { await store.settle(written.id, at: ref, expectedIncarnation: incarnation) }
            return nil
        }
        return (written.id, written.kept)
    }
}

@MainActor
extension Attempt {
    /// The client a try of this attempt goes through: the machine's, while
    /// it is still the pairing the attempt was first sent on. A first try
    /// takes the machine's pairing now.
    func client(in model: SessionsModel) -> EvClient? {
        guard let client = model.client(for: machine) else { return nil }
        return pairing == nil || pairing == client.endpoint ? client : nil
    }
}

extension Started {
    /// The page this start lands on once `done` finished it, nil when its
    /// machine was paired again since the start was sent.
    func landing(after done: Attempt, current: Endpoint?) -> Started? {
        guard let pairing = done.pairing, pairing == current else { return nil }
        var started = self
        started.pairing = pairing
        return started
    }

    /// This start, opened now from the page it finished behind; nil when
    /// its machine was paired again since.
    func reopened(current: Endpoint?) -> Started? {
        pairing != nil && pairing == current ? self : nil
    }
}
