import Foundation

/// The first message of a session started here, kept on disk by
/// `FirstInputs` until the server has it (#1566). Only that message
/// touches the store: its receipt, a refusal, or its journal record
/// settles it, and no other send does any storage work.
extension SessionModel {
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
