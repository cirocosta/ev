@testable import ev
import EvKit
import Foundation

/// What a server that keeps labels says of itself.
func labelsInfo(_ name: String = "") throws -> ServerInfo {
    let line = #"{"api":10,"name":"\#(name)","capabilities":["session-labels-v1"]}"#
    return try JSONDecoder().decode(ServerInfo.self, from: Data(line.utf8))
}

/// Stands in for each server's list route: records every request and
/// holds its response until the test answers or fails it.
@MainActor
final class Lists {
    private(set) var requests: [URL] = []
    /// The tag each request was asked with.
    private(set) var tags: [String?] = []
    private var waiting: [Int: CheckedContinuation<SessionsModel.Fetched, Error>] = [:]

    func fetch(
        _ client: EvClient, info _: Bool, tag: String?
    ) async throws -> SessionsModel.Fetched {
        let n = requests.count
        requests.append(client.endpoint.baseURL)
        tags.append(tag)
        return try await withCheckedThrowingContinuation { waiting[n] = $0 }
    }

    /// Answers request `n` with one session titled `title`, as a server
    /// that names this state of its list `tag`.
    func answer(_ n: Int, title: String, tag: String? = nil, info: ServerInfo? = nil) throws {
        let line = #"{"id":"42","title":"\#(title)","status":"idle","updated":"2026-11-21T20:00:00Z"}"#
        let s = try JSONDecoder().decode(SessionInfo.self, from: Data(line.utf8))
        let fetched = SessionsModel.Fetched(sessions: [s], info: info, tag: tag)
        waiting.removeValue(forKey: n)?.resume(returning: fetched)
    }

    /// Answers request `n` as a server whose list is as it was at the tag
    /// the request carried: with no sessions.
    func answerUnchanged(_ n: Int, info: ServerInfo? = nil) {
        let fetched = SessionsModel.Fetched(sessions: nil, info: info, tag: tags[n])
        waiting.removeValue(forKey: n)?.resume(returning: fetched)
    }

    /// Answers request `n` with whatever a test made.
    func answer(_ n: Int, with fetched: SessionsModel.Fetched) {
        waiting.removeValue(forKey: n)?.resume(returning: fetched)
    }

    /// Answers request `n` with no session at all.
    func answerEmpty(_ n: Int) {
        waiting.removeValue(forKey: n)?.resume(returning: SessionsModel.Fetched(sessions: []))
    }

    func fail(_ n: Int) {
        waiting.removeValue(forKey: n)?.resume(throwing: URLError(.cannotConnectToHost))
    }

    /// Lets the model's refresh tasks run until `count` requests arrived.
    func settle(requests count: Int) async {
        while requests.count < count {
            await Task.yield()
        }
    }
}
