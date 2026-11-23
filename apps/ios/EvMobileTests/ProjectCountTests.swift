@testable import ev
import EvKit
import Foundation
import Observation
import os
import Testing

private func row(
    _ id: String, project: String, title: String = "t", status: String = "idle", _ more: String = ""
) throws -> SessionInfo {
    let line = #"{"id":"\#(id)","title":"\#(title)","status":"\#(status)","project_id":"\#(project)""#
        + #","updated":"2026-11-21T20:00:00Z"\#(more)}"#
    return try JSONDecoder().decode(SessionInfo.self, from: Data(line.utf8))
}

/// Whether `change` publishes the model's counts anew.
@MainActor
private func publishes(_ model: SessionsModel, _ change: () async -> Void) async -> Bool {
    let published = OSAllocatedUnfairLock(initialState: false)
    withObservationTracking { _ = model.projectCounts } onChange: { published.withLock { $0 = true } }
    await change()
    return published.withLock { $0 }
}

/// One refresh of two machines, each answered with what `answer` gives
/// for it, or failed.
@MainActor
private func refresh(_ model: SessionsModel, _ lists: Lists, _ answer: (URL) -> SessionsModel.Fetched?) async {
    let from = lists.requests.count
    let task = Task { await model.refresh() }
    await lists.settle(requests: from + 2)
    for n in from ..< from + 2 {
        if let fetched = answer(lists.requests[n]) {
            lists.answer(n, with: fetched)
        } else {
            lists.fail(n)
        }
    }
    await task.value
}

/// The library's number beside each project comes from one count of the
/// sessions shown, made when they change: the same name on two machines
/// is one project, a project of the catalog alone has none, and sessions
/// the lists leave out are not counted. The counts are published only
/// when one differs: not by a poll that brings the same, a failed one, a
/// new title, or a new order. A session that moves to another project
/// changes two counts though the total stays (#1322).
@MainActor
@Test
func projectsAreCountedOnceForEachChangeOfTheSessions() async throws {
    let a = try #require(URL(string: "http://a.test:7448"))
    let b = try #require(URL(string: "http://b.test:7448"))
    let lists = Lists()
    let model = SessionsModel(
        clients: [a, b].map { EvClient(endpoint: Endpoint(baseURL: $0, token: "")) },
        fetch: lists.fetch
    )
    // on a: one session shown, and three the lists leave out.
    let onA = try SessionsModel.Fetched(
        sessions: [
            row("1", project: "p"),
            row("2", project: "p", status: "closed"),
            row("3", project: "p", #","archive":{"reason":"done"}"#),
            row("4", project: "p", #","parent":{"id":"1"}"#),
        ],
        projects: ["p": "App", "d": "Docs"]
    )
    // A refresh where a answers as ever and b with `sessions`, or fails.
    func poll(a answers: Bool = true, b sessions: [SessionInfo]) async -> Bool {
        await publishes(model) {
            await refresh(model, lists) { url in
                url == a
                    ? (answers ? onA : nil)
                    : SessionsModel.Fetched(sessions: sessions, projects: ["q": "App", "r": "Lib"])
            }
        }
    }
    let first = try [row("5", project: "q"), row("6", project: "r")]
    #expect(await poll(b: first))
    #expect(model.projectCounts == ["App": 2, "Lib": 1])
    #expect(model.projectNamesAcross == ["App", "Docs", "Lib"])
    #expect(model.projectCounts["Docs", default: 0] == 0)
    let arranged = model.arranges

    // the same again, then a machine that fails: nothing is counted.
    #expect(await !poll(b: first))
    #expect(await !poll(a: false, b: first))
    #expect(model.arranges == arranged && model.projectCounts == ["App": 2, "Lib": 1])

    // a new title is a change of the sessions and of no count.
    #expect(try await !poll(b: [row("5", project: "q", title: "renamed"), row("6", project: "r")]))
    #expect(model.arranges == arranged + 1)

    // as many sessions as before, one of them in another project.
    #expect(try await poll(b: [row("5", project: "r", title: "renamed"), row("6", project: "r")]))
    #expect(model.sessions.count == 3)
    #expect(model.projectCounts == ["App": 1, "Lib": 2])

    // a new order alone publishes nothing.
    let reordered = await publishes(model) {
        model.holdingOrder = true
        model.holdingOrder = false
    }
    #expect(!reordered && model.projectCounts == ["App": 1, "Lib": 2])
}

/// A session archived from its own page leaves the rows and its
/// project's count at once, as one archived from the list does, while
/// the machines' answers are still out. The lists ask again once, when
/// the session leaves the screen, and not also from the archive.
@MainActor
@Test
func aSessionArchivedFromItsPageLeavesTheCountsAtOnce() async throws {
    let a = try #require(URL(string: "http://a.test:7448"))
    let b = try #require(URL(string: "http://b.test:7448"))
    let lists = Lists()
    let model = SessionsModel(
        clients: [a, b].map { EvClient(endpoint: Endpoint(baseURL: $0, token: "")) },
        fetch: lists.fetch
    )
    let only = try row("1", project: "p")
    await refresh(model, lists) { url in
        SessionsModel.Fetched(sessions: url == a ? [only] : [], projects: ["p": "App"])
    }
    #expect(model.projectCounts == ["App": 1])

    model.sessionOpened()
    model.archived(SessionRef(server: a, id: "1"), problem: nil)
    #expect(model.sessions.isEmpty && model.projectCounts.isEmpty)
    for _ in 0 ..< 100 {
        await Task.yield()
    }
    #expect(lists.requests.count == 2, "nothing is asked while the session is on screen")

    model.sessionClosed()
    await lists.settle(requests: 4)
    for _ in 0 ..< 100 {
        await Task.yield()
    }
    #expect(lists.requests.count == 4 && Set(lists.requests[2...]) == [a, b], "one request for each machine")
    // the machines' answers, held until now, agree.
    lists.answerEmpty(2)
    lists.answerEmpty(3)
    for _ in 0 ..< 100 {
        await Task.yield()
    }
    #expect(model.sessions.isEmpty && model.projectCounts.isEmpty)
}
