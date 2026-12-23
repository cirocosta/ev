@testable import ev
import EvKit
import Foundation
import Observation
import os
import Testing

private let app = SessionLabel(named: "App")
private let lib = SessionLabel(named: "Lib")

private func row(
    _ id: String, _ labels: [SessionLabel], title: String = "t", status: String = "idle", _ more: String = ""
) throws -> SessionInfo {
    let line = #"{"id":"\#(id)","title":"\#(title)","status":"\#(status)""#
        + #","updated":"2026-11-21T20:00:00Z"\#(more)}"#
    var session = try JSONDecoder().decode(SessionInfo.self, from: Data(line.utf8))
    session.labels = labels
    return session
}

/// Whether `change` publishes the model's counts anew.
@MainActor
private func publishes(_ model: SessionsModel, _ change: () async -> Void) async -> Bool {
    let published = OSAllocatedUnfairLock(initialState: false)
    withObservationTracking {
        _ = (model.labelCounts, model.unlabeledCount)
    } onChange: {
        published.withLock { $0 = true }
    }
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

/// The library's number beside each label comes from one count of the
/// sessions shown, made when they change: one label on two machines is
/// one, a session with two labels counts for both, and sessions the lists
/// leave out are not counted. The counts are published only when one
/// differs: not by a poll that brings the same, a failed one, a new
/// title, or a new order. A session that takes another label changes two
/// counts though the total stays (#1322, #2112).
@MainActor
@Test
func labelsAreCountedOnceForEachChangeOfTheSessions() async throws {
    let a = try #require(URL(string: "http://a.test:7448"))
    let b = try #require(URL(string: "http://b.test:7448"))
    let lists = Lists()
    let model = SessionsModel(
        clients: [a, b].map { EvClient(endpoint: Endpoint(baseURL: $0, token: "")) },
        fetch: lists.fetch
    )
    let info = try labelsInfo()
    // on a: two sessions shown, and three the lists leave out.
    let onA = try SessionsModel.Fetched(
        sessions: [
            row("1", [app]),
            row("2", [app], status: "closed"),
            row("3", [app], #","archive":{"reason":"done"}"#),
            row("4", [app], #","parent":{"id":"1"}"#),
            row("7", []),
        ],
        info: info
    )
    let counts = { model.labelCounts.map { "\($0.label.name) \($0.sessions)" } }
    // A refresh where a answers as ever and b with `sessions`, or fails.
    func poll(a answers: Bool = true, b sessions: [SessionInfo]) async -> Bool {
        await publishes(model) {
            await refresh(model, lists) { url in
                url == a ? (answers ? onA : nil) : SessionsModel.Fetched(sessions: sessions, info: info)
            }
        }
    }
    let first = try [row("5", [app, lib]), row("6", [lib])]
    #expect(await poll(b: first))
    #expect(counts() == ["App 2", "Lib 2"] && model.unlabeledCount == 1)
    #expect(model.count(in: .label(app)) == 2 && model.count(in: .unlabeled) == 1)
    let arranged = model.arranges

    // the same again, then a machine that fails: nothing is counted.
    #expect(await !poll(b: first))
    #expect(await !poll(a: false, b: first))
    #expect(model.arranges == arranged && counts() == ["App 2", "Lib 2"])

    // a new title is a change of the sessions and of no count.
    #expect(try await !poll(b: [row("5", [app, lib], title: "renamed"), row("6", [lib])]))
    #expect(model.arranges == arranged + 1)

    // as many sessions as before, one of them with another label.
    #expect(try await poll(b: [row("5", [lib], title: "renamed"), row("6", [lib])]))
    #expect(model.sessions.count == 4)
    #expect(counts() == ["App 1", "Lib 2"])

    // a new order alone publishes nothing.
    let reordered = await publishes(model) {
        model.holdingOrder = true
        model.holdingOrder = false
    }
    #expect(!reordered && counts() == ["App 1", "Lib 2"])
}

/// A label is its id. Two that share a name, as one old project on two
/// machines does, are listed apart, each with its machine, and each one's
/// list has its own sessions only. A name of one label needs no machine.
@Test func labelsThatShareANameAreToldApart() throws {
    let ids = ["a", "b"].map { "project:" + String(repeating: $0, count: 32) }
    var rows = try [
        row("1", [SessionLabel(id: ids[0], name: "ev"), app]), row("2", [SessionLabel(id: ids[1], name: "ev")]),
        row("3", []),
    ]
    (rows[0].machine, rows[1].machine) = ("mini", "xps")
    let counts = rows.labelCounts
    #expect(counts.map(\.id) == [app.id] + ids)
    #expect(counts.map(\.machine) == [nil, "mini", "xps"])
    #expect(rows.sections(in: .label(counts[2].label), query: "").rest.map(\.id) == ["2"])
    #expect(rows.sections(in: .unlabeled, query: "").rest.map(\.id) == ["3"])
    // by id, whatever the label was called when its list was opened.
    let renamed = SessionLabel(id: app.id, name: "Application")
    #expect(rows.sections(in: .label(renamed), query: "").rest.map(\.id) == ["1"])
}

/// A row says where a session belongs by its labels, else as it did
/// before there were any.
@Test func aRowShowsItsLabelsInPlaceOfItsRepository() throws {
    var session = try row("1", [], #","repo":"cirocosta/ev""#)
    #expect(session.place == "ev")
    session.labels = [app, lib]
    #expect(session.place == "App, Lib")
}

/// A session archived from its own page leaves the rows and its
/// label's count at once, as one archived from the list does, while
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
    let info = try labelsInfo()
    let only = try row("1", [app])
    await refresh(model, lists) { url in
        SessionsModel.Fetched(sessions: url == a ? [only] : [], info: info)
    }
    #expect(model.labelCounts.map(\.sessions) == [1])

    model.sessionOpened()
    model.archived(SessionRef(server: a, id: "1"), problem: nil)
    #expect(model.sessions.isEmpty && model.labelCounts.isEmpty)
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
    #expect(model.sessions.isEmpty && model.labelCounts.isEmpty)
}
