@testable import ev
import EvKit
import Foundation
import Testing

/// Stands in for each server's list route: records every request and
/// holds its response until the test answers or fails it.
@MainActor
final class Lists {
    private(set) var requests: [URL] = []
    private var waiting: [Int: CheckedContinuation<SessionsModel.Fetched, Error>] = [:]

    func fetch(_ client: EvClient, info _: Bool, known _: [String: String]?) async throws -> SessionsModel.Fetched {
        let n = requests.count
        requests.append(client.endpoint.baseURL)
        return try await withCheckedThrowingContinuation { waiting[n] = $0 }
    }

    /// Answers request `n` with one session titled `title`.
    func answer(_ n: Int, title: String) throws {
        let line = #"{"id":"42","title":"\#(title)","status":"idle","updated":"2026-11-21T20:00:00Z"}"#
        let s = try JSONDecoder().decode(SessionInfo.self, from: Data(line.utf8))
        waiting.removeValue(forKey: n)?.resume(returning: SessionsModel.Fetched(sessions: [s], projects: [:]))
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

/// Each machine shows its own newest answer: A updates while B is
/// offline, and an older answer from A arriving late does not undo it.
@MainActor
@Test
func eachMachineKeepsItsNewestRefresh() async throws {
    let a = try #require(URL(string: "http://a.test:7448"))
    let b = try #require(URL(string: "http://b.test:7448"))
    let lists = Lists()
    let model = SessionsModel(
        clients: [a, b].map { EvClient(endpoint: Endpoint(baseURL: $0, token: "")) },
        fetch: lists.fetch
    )
    let first = Task { await model.refresh() }
    await lists.settle(requests: 2)
    let second = Task { await model.refresh() }
    await lists.settle(requests: 4)
    let (a1, b1, a2, b2) = try (
        #require(lists.requests.firstIndex(of: a)),
        #require(lists.requests.firstIndex(of: b)),
        #require(lists.requests.lastIndex(of: a)),
        #require(lists.requests.lastIndex(of: b))
    )

    // b has not answered either request, and a's newer answer shows.
    try lists.answer(a2, title: "new")
    for _ in 0 ..< 1000 where model.sessions.isEmpty {
        await Task.yield()
    }
    #expect(model.sessions.map(\.displayTitle) == ["new"])
    #expect(model.sessions.first?.ref == SessionRef(server: a, id: "42"))

    // a's first request answers last, with what it saw before.
    try lists.answer(a1, title: "old")
    lists.fail(b1)
    lists.fail(b2)
    await first.value
    await second.value
    #expect(model.sessions.map(\.displayTitle) == ["new"])
    #expect(model.machines.first { $0.id == b }?.error != nil)
    #expect(model.machines.first { $0.id == a }?.error == nil)
}

/// A session opened while a poll was in flight: its answer is dropped,
/// not published under the session, and the lists catch up once when the
/// session leaves; the dropped request cannot undo that later.
@MainActor
@Test
func anAnswerUnderAnOpenSessionIsDropped() async throws {
    let a = try #require(URL(string: "http://a.test:7448"))
    let lists = Lists()
    let model = SessionsModel(clients: [EvClient(endpoint: Endpoint(baseURL: a, token: ""))], fetch: lists.fetch)
    let held = Task { await model.refresh() }
    await lists.settle(requests: 1)

    model.sessionOpened()
    try lists.answer(0, title: "under the session")
    await held.value
    #expect(model.sessions.isEmpty)

    model.sessionClosed()
    await lists.settle(requests: 2)
    try lists.answer(1, title: "fresh")
    for _ in 0 ..< 1000 where model.sessions.isEmpty {
        await Task.yield()
    }
    #expect(model.sessions.map(\.displayTitle) == ["fresh"])
}
