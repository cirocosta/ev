import EvKit
import Foundation

/// One server the list follows, with what it last said about itself.
struct Machine: Identifiable {
    let client: EvClient
    var info: ServerInfo?
    var error: ErrorText?
    /// The last answer before the machine stopped answering.
    var lastSeen: Date?
    /// Its sessions at work (`SessionInfo.isAtWork`), provisioning ones too.
    var running = 0
    var waiting = 0

    var id: URL {
        client.endpoint.baseURL
    }

    /// A restored pairing identifies the endpoint even before this check.
    var isCompatible: Bool {
        info?.api == evAPIVersion
    }

    /// The tailnet name, else a name the address carries in its fragment
    /// (`http://127.0.0.1:17448#toronto-ev-7c9m`, as `fleet tunnel` writes
    /// for machines behind a tunnel), else the host.
    var name: String {
        if let info, !info.name.isEmpty {
            return info.name
        }
        if let label = client.endpoint.baseURL.fragment(), !label.isEmpty {
            return label
        }
        return client.endpoint.baseURL.host() ?? client.endpoint.baseURL.absoluteString
    }
}

/// A session and the server that runs it: ids belong to a server.
struct SessionRef: Hashable {
    let server: URL
    let id: String
}

extension SessionInfo {
    /// Who the session is across machines; nil until a list labels it
    /// with its server.
    var ref: SessionRef? {
        server.map { SessionRef(server: $0, id: id) }
    }
}

extension SessionsModel {
    var verifiedMachines: [Machine] {
        machines.filter(\.isCompatible)
    }

    /// Keep an explicit choice. For automatic placement, prefer a machine
    /// that answered over one whose load is still unknown.
    func startTarget(_ selected: URL?) -> Machine? {
        if let selected, let chosen = machines.first(where: { $0.id == selected }) {
            return chosen
        }
        return machines.filter { $0.error == nil }.min { a, b in
            if a.isCompatible != b.isCompatible {
                return a.isCompatible
            }
            let (x, y) = (a.running + a.waiting, b.running + b.waiting)
            return x != y ? x < y : (a.info?.host?.cpuPressure ?? 1) < (b.info?.host?.cpuPressure ?? 1)
        }
    }

    /// `server` while it is one of the machines; nil once it is not, as
    /// a choice of a machine that was removed.
    func present(_ server: URL?) -> URL? {
        machines.contains { $0.id == server } ? server : nil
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
