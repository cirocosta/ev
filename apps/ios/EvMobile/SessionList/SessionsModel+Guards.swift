import EvKit
import Foundation

extension SessionsModel {
    /// Whether the machine at `server` checks an archive's turn: nil while
    /// its info is not known, so the check is asked for, not assumed away.
    func guards(for server: URL) -> Bool? {
        guard let info = machines.first(where: { $0.id == server })?.info else { return nil }
        return info.capabilities.contains(EvClient.archiveTurnGuard)
    }

    /// Whether the machine at `server` archives only the life of a session
    /// named (#1564): nil while its info is not known, so it is asked.
    func guardsLife(for server: URL) -> Bool? {
        guard let info = machines.first(where: { $0.id == server })?.info else { return nil }
        return info.capabilities.contains(EvClient.archiveIncarnationGuard)
    }

    /// Both guards of the machine at `server`, as an archive sends them.
    func archiveGuards(_ server: URL?) -> (Bool?, Bool?) {
        (server.flatMap(guards(for:)), server.flatMap(guardsLife(for:)))
    }
}

extension SessionInfo {
    /// This row is the session `id` an archive of `incarnation` closed: a
    /// row of another incarnation is a replacement made since (#1565). An
    /// archive that does not say which incarnation, as from a page whose
    /// details had not arrived, takes out only rows that do not say either;
    /// the refresh after it settles the rest. A row that does not say
    /// matches any archive.
    func isArchived(_ id: String, _ incarnation: String?) -> Bool {
        guard self.id == id else { return false }
        guard let incarnation, !incarnation.isEmpty else { return self.incarnation.isEmpty }
        return self.incarnation.isEmpty || self.incarnation == incarnation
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
