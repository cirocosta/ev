import Foundation

/// The first message of a session started here, kept on disk by
/// `FirstInputs` until the server has it (#1566). Only that message
/// touches the store: its receipt, a refusal, or its journal record
/// settles it, and no other send does any storage work.
extension SessionModel {
    /// A session opened from the list, whose start the app may have ended
    /// before it sent its message. The kept message goes out only to the
    /// journal it was made for: once the replay names its incarnation and
    /// it matches. A session made since under the same id gets nothing
    /// sent; the message is handed to the composer for the person instead.
    func recoverFirst() async {
        let ref = SessionRef(server: client.endpoint.baseURL, id: id)
        guard tracked == nil, let kept = await firsts.pending(ref) else { return }
        for _ in 0 ..< 400 where !replayed {
            try? await Task.sleep(for: .milliseconds(50))
        }
        guard replayed, tracked == nil else { return }
        if kept.incarnation.isEmpty || kept.incarnation == transcript.incarnation {
            adopt(kept.input)
        } else {
            recovered = kept.input.text
            await firsts.settle(kept.input.id, at: ref)
        }
    }

    func settleFirst(_ id: String) async {
        guard id == tracked else { return }
        tracked = nil
        await firsts.settle(id, at: SessionRef(server: client.endpoint.baseURL, id: self.id))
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
