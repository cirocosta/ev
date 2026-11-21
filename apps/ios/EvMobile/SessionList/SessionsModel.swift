import EvKit
import Foundation
import Observation

@MainActor @Observable
final class SessionsModel {
    let client: EvClient
    private(set) var sessions: [SessionInfo] = []
    private(set) var loaded = false
    var error: String?
    private var projectNames: [String: String] = [:]

    init(client: EvClient) {
        self.client = client
    }

    func refresh() async {
        do {
            if projectNames.isEmpty, let projects = try? await client.projects() {
                projectNames = Dictionary(projects.map { ($0.id, $0.name) }, uniquingKeysWith: { a, _ in a })
            }
            let all = try await client.sessions().map { s in
                var s = s
                s.projectName = projectNames[s.projectID] ?? ""
                return s
            }
            let next = arrange(all.filter { !$0.archived && $0.parent == nil && $0.status != "closed" })
            // an unchanged poll leaves the list alone, so nothing redraws.
            if next != sessions {
                sessions = next
            }
            error = nil
        } catch {
            if !(error is CancellationError) {
                self.error = error.localizedDescription
            }
        }
        loaded = true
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
        let place = Dictionary(uniqueKeysWithValues: sessions.enumerated().map { ($1.id, $0) })
        let known = newest.filter { place[$0.id] != nil }.sorted { place[$0.id]! < place[$1.id]! }
        return newest.filter { place[$0.id] == nil } + known
    }

    var summary: String {
        let (needs, runs) = (attention.count, running.count)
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
        return sessions.filter { !$0.general && !$0.cwd.isEmpty && seen.insert($0.cwd).inserted }
            .prefix(8).map { Directory(path: $0.cwd, name: $0.place) }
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
        do {
            try await client.commandClaiming(s.id, command)
            await refresh()
        } catch {
            self.error = error.localizedDescription
        }
    }

    func interrupt(_ s: SessionInfo) async {
        do {
            try await client.commandClaiming(s.id, .interrupt(turn: s.turn))
            await refresh()
        } catch {
            self.error = error.localizedDescription
        }
    }

    func archive(_ s: SessionInfo) async {
        sessions.removeAll { $0.id == s.id }
        do { try await client.archive(s.id) } catch { self.error = error.localizedDescription }
        await refresh()
    }
}
