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

extension SessionInfo {
    /// This row is the session `id` an archive of `incarnation` closed: a
    /// row of another incarnation is a replacement made since (#1565). An
    /// archive or a row that does not say which incarnation matches any.
    func isArchived(_ id: String, _ incarnation: String?) -> Bool {
        self.id == id && ((incarnation ?? "").isEmpty || self.incarnation.isEmpty || self.incarnation == incarnation)
    }
}

extension Machine {
    /// Counts what of `rows`, its sessions, is at work or waits on the
    /// person, writing only what changed: each write redraws every view
    /// that lists machines.
    mutating func tally(_ rows: [SessionInfo]) {
        let (atWork, needing) = (rows.count(where: \.isAtWork), rows.count(where: \.needsAttention))
        if running != atWork {
            running = atWork
        }
        if waiting != needing {
            waiting = needing
        }
    }
}
