import EvKit
import Foundation

extension SessionsModel {
    /// Whether the machine at `server` checks an archive's turn: nil while
    /// its info is not known, so the check is asked for, not assumed away.
    func guards(for server: URL) -> Bool? {
        guard let info = machines.first(where: { $0.id == server })?.info else { return nil }
        return info.capabilities.contains(EvClient.archiveTurnGuard)
    }
}
