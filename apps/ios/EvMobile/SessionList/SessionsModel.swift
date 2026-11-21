import EvKit
import Foundation
import Observation

/// One server the list follows, with what it last said about itself.
struct Machine: Identifiable {
    let client: EvClient
    var info: ServerInfo?
    var error: String?
    var lastSeen: Date?
    var running = 0
    var waiting = 0

    var id: URL {
        client.endpoint.baseURL
    }

    /// The tailnet name, else the address.
    var name: String {
        if let info, !info.name.isEmpty {
            return info.name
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

@MainActor @Observable
final class SessionsModel {
    private(set) var machines: [Machine]
    private(set) var sessions: [SessionInfo] = []
    private(set) var loaded = false
    var error: String?
    private var projectNames: [URL: [String: String]] = [:]
    private var polls = 0

    init(clients: [EvClient]) {
        machines = clients.map { Machine(client: $0) }
    }

    /// The client of exactly this server: an id means nothing on another.
    func client(for server: URL?) -> EvClient? {
        machines.first { $0.id == server }?.client
    }

    func session(_ ref: SessionRef) -> SessionInfo? {
        sessions.first { $0.ref == ref }
    }

    /// Polls every server at once and merges their sessions; a server
    /// that does not answer keeps its error and its last sessions.
    func refresh() async {
        let results = await fetchAll(info: polls % 10 == 0)
        polls += 1
        merge(results)
        loaded = true
    }

    private func fetchAll(info: Bool) async -> [(Int, Result<Fetched, Error>)] {
        let jobs = machines.enumerated().map { i, machine in (i, machine.client, projectNames[machine.id]) }
        return await withTaskGroup(of: (Int, Result<Fetched, Error>).self) { group in
            for (i, client, known) in jobs {
                group.addTask { await (i, Result { try await Self.fetch(client, info: info, projects: known) }) }
            }
            var results: [(Int, Result<Fetched, Error>)] = []
            for await result in group {
                results.append(result)
            }
            return results
        }
    }

    private func merge(_ results: [(Int, Result<Fetched, Error>)]) {
        var failed = Set<URL>()
        var fresh: [SessionInfo] = []
        for (i, result) in results {
            switch result {
            case let .success(fetched):
                fresh += adopt(fetched, at: i)
            case let .failure(error):
                failed.insert(machines[i].id)
                if !(error is CancellationError) {
                    machines[i].error = error.localizedDescription
                }
            }
        }
        // a server that did not answer keeps its last sessions on the board.
        let kept = sessions.filter { $0.server.map(failed.contains) ?? false }
        let next = arrange((kept + fresh).filter { !$0.archived && $0.parent == nil && $0.status != "closed" })
        // an unchanged poll leaves the list alone, so nothing redraws.
        if next != sessions {
            sessions = next
        }
        let failing = machines.filter { $0.error != nil }
        error = failing.isEmpty ? nil : failing.map { "\($0.name): \($0.error ?? "")" }.joined(separator: "\n")
    }

    /// Machine `i`'s name, with its port when another machine shares it.
    func label(_ i: Int) -> String {
        let name = machines[i].name
        let shared = machines.indices.contains { $0 != i && machines[$0].name == name }
        guard shared, let port = machines[i].id.port else { return name }
        return "\(name):\(port)"
    }

    /// Records what server `i` said and labels its sessions with it.
    private func adopt(_ fetched: Fetched, at i: Int) -> [SessionInfo] {
        if let info = fetched.info {
            machines[i].info = info
        }
        if let names = fetched.projects {
            projectNames[machines[i].id] = names
        }
        machines[i].error = nil
        machines[i].lastSeen = .now
        let names = projectNames[machines[i].id] ?? [:]
        let mine = fetched.sessions.map { s in
            var s = s
            s.server = machines[i].id
            s.machine = label(i)
            s.projectName = names[s.projectID] ?? ""
            return s
        }
        machines[i].running = mine.count { $0.status == "running" }
        machines[i].waiting = mine.count(where: \.needsAttention)
        return mine
    }

    private struct Fetched: Sendable {
        var sessions: [SessionInfo]
        var info: ServerInfo?
        var projects: [String: String]?
    }

    private nonisolated static func fetch(
        _ client: EvClient,
        info: Bool,
        projects known: [String: String]?
    ) async throws -> Fetched {
        async let sessions = client.sessions()
        let info = info ? try? await client.info() : nil
        var projects: [String: String]?
        if known == nil, let list = try? await client.projects() {
            projects = Dictionary(list.map { ($0.id, $0.name) }, uniquingKeysWith: { a, _ in a })
        }
        return try await Fetched(sessions: sessions, info: info, projects: projects)
    }

    /// While a finger is on the list, rows keep their places and only
    /// their contents change, so nothing jumps out from under a tap.
    var holdingOrder = false {
        didSet {
            if !holdingOrder, oldValue {
                sessions = arrange(sessions)
            }
        }
    }

    /// Newest first; while the order is held, known rows keep their
    /// places and new ones go on top.
    private func arrange(_ list: [SessionInfo]) -> [SessionInfo] {
        let newest = list.sorted { ($0.updatedDate ?? .distantPast) > ($1.updatedDate ?? .distantPast) }
        guard holdingOrder else { return newest }
        let place = Dictionary(sessions.enumerated().map { ($1.ref, $0) }, uniquingKeysWith: { a, _ in a })
        let known = newest.filter { place[$0.ref] != nil }.sorted { place[$0.ref]! < place[$1.ref]! }
        return newest.filter { place[$0.ref] == nil } + known
    }

    /// "1 needs you · 4 running", or "All quiet", over one machine or all.
    func summary(for scope: URL? = nil) -> String {
        let mine = { (list: [SessionInfo]) in scope.map { s in list.filter { $0.server == s } } ?? list }
        let (needs, runs) = (mine(attention).count, mine(running).count)
        switch (needs, runs) {
        case (0, 0): return "All quiet"
        case (0, _): return "\(runs) running"
        case (_, 0): return "\(needs) need\(needs == 1 ? "s" : "") you"
        default: return "\(needs) need\(needs == 1 ? "s" : "") you · \(runs) running"
        }
    }

    /// Polls while the list shows; the list route is cheap and has no stream.
    func poll() async {
        while !Task.isCancelled {
            await refresh()
            try? await Task.sleep(for: .seconds(3))
        }
    }

    var attention: [SessionInfo] {
        sessions.filter(\.needsAttention)
    }

    var running: [SessionInfo] {
        sessions.filter { $0.status == "running" || $0.status == "provisioning" }
    }

    var rest: [SessionInfo] {
        sessions.filter { !$0.needsAttention && $0.status != "running" && $0.status != "provisioning" }
    }

    /// Recently used working directories, for a new session.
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

    /// Decides the approval the row shows; the server refuses a stale one.
    func decide(_ s: SessionInfo, approved: Bool) async {
        guard let approval = s.approval else { return }
        await run(s, .decide(approval: approval.id, approved: approved))
    }

    /// Answers a one-query question with one of its options.
    func answer(_ s: SessionInfo, option: Int) async {
        guard let question = s.question else { return }
        await run(s, .answer(question: question.id, answers: [Reply(options: [option])]))
    }

    private func run(_ s: SessionInfo, _ command: Command) async {
        guard let client = client(for: s.server) else { return }
        do {
            try await client.commandClaiming(s.id, command)
            await refresh()
        } catch {
            self.error = error.localizedDescription
        }
    }

    func interrupt(_ s: SessionInfo) async {
        await run(s, .interrupt(turn: s.turn))
    }

    func archive(_ s: SessionInfo) async {
        guard let client = client(for: s.server) else { return }
        sessions.removeAll { $0.ref == s.ref }
        do { try await client.archive(s.id) } catch { self.error = error.localizedDescription }
        await refresh()
    }
}
