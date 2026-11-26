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
    /// `server` while it is one of the machines; nil once it is not, as
    /// a choice of a machine that was removed.
    func present(_ server: URL?) -> URL? {
        machines.contains { $0.id == server } ? server : nil
    }

    /// Recently used checkouts, for a new session. A general chat's
    /// directory belongs to that chat, so it is left out.
    var recentDirectories: [Directory] {
        var seen = Set<String>()
        return sessions
            .filter {
                !$0.general && !$0.cwd.isEmpty && seen.insert("\($0.server?.absoluteString ?? "") \($0.cwd)").inserted
            }
            .prefix(24).map { Directory(path: $0.cwd, name: $0.place, server: $0.server) }
    }
}

/// A recent working directory on one machine.
struct Directory: Hashable {
    var path: String
    var name: String
    var server: URL?
}
