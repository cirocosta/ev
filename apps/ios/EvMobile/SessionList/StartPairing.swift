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

    /// Keeps the start's first message on disk for the session at `ref`
    /// (see `FirstInputs`), while `done` still lands on its pairing:
    /// `current` is the machine's pairing as it is at each call. Nil when
    /// it does not: nothing is left for a later recovery under the new
    /// pairing to offer, and the draft stays.
    @MainActor static func keep(
        _ message: String, photos: [StagedPhoto] = [], for ref: SessionRef, after done: Attempt,
        in store: FirstInputs = .shared, current: () -> Endpoint?
    ) async -> (id: String, kept: Bool)? {
        guard let pairing = done.pairing, pairing == current() else { return nil }
        let written = await store.start(
            message, photos: photos, id: done.firstInput, pairing: pairing.pairing, for: ref
        )
        // paired again during the hop to the store: only this input goes.
        guard pairing == current() else {
            await store.settle(written.id, at: ref)
            return nil
        }
        return written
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
