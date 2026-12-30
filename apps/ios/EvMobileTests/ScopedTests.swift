@testable import ev
import EvKit
import Foundation
import Testing

private let app = SessionLabel(key: "area", value: "App")
private let docs = SessionLabel(key: "area", value: "Docs")

private func row(_ id: String, title: String, label: SessionLabel? = nil) throws -> SessionInfo {
    let line = #"{"id":"\#(id)","title":"\#(title)","status":"idle""#
        + #","cwd":"/work/\#(title)","updated":"2026-11-21T20:00:00Z"}"#
    var session = try JSONDecoder().decode(SessionInfo.self, from: Data(line.utf8))
    session.labels = label.map { [$0] } ?? []
    return session
}

/// What the list of `scope` shows in place of rows for `query`, with
/// matches from the list's own projection, as `SessionsView` makes it.
@MainActor
private func placeholder(_ model: SessionsModel, _ scope: Scope, _ query: String) -> Placeholder? {
    let shown = model.sessions.sections(in: scope, query: query)
    let searching = !query.trimmingCharacters(in: .whitespaces).isEmpty
    return model.placeholder(for: scope, searching: searching, hasMatches: !shown.isEmpty)
}

@Test func scopedSearchKeepsSectionMembershipAndOrder() throws {
    var rows = try [
        row("a", title: "Replay draft"),
        row("b", title: "Replay check"),
        row("c", title: "Replay notes"),
        row("d", title: "Replay test"),
        row("e", title: "Unrelated"),
        row("f", title: "Replay elsewhere"),
    ]
    for i in rows.indices {
        rows[i].labels = [i == 5 ? docs : app]
    }
    rows[0].status = "question"
    rows[1].status = "provisioning"
    rows[3].status = "question"

    let shown = rows.sections(in: .label(app), query: " REPLAY ")
    #expect(shown.needs.map(\.id) == ["a", "d"])
    #expect(shown.running.map(\.id) == ["b"])
    #expect(shown.rest.map(\.id) == ["c"])
    #expect(rows.sections(in: .all, query: "area=Docs").rest.map(\.id) == ["f"])
    #expect(rows.sections(in: .label(app), query: "area=Docs").isEmpty)
    #expect(rows.sections(in: .all, query: "area=docs").isEmpty)
}

@Test func searchingForALabelAlsoFindsLiteralTextInTitles() throws {
    let pair = SessionLabel(key: "area", value: "App UI=Mac")
    let rows = try [
        row("a", title: "Without a label: area=App UI=Mac"),
        row("b", title: "Release", label: pair),
        row("c", title: "Other", label: app),
    ]
    #expect(rows.sections(in: .all, query: "area=App UI=Mac").rest.map(\.id) == ["a", "b"])
    #expect(rows.sections(in: .all, query: "area=app UI=Mac").rest.map(\.id) == ["a"])
}

/// Two machines, a and b, and a refresh that answers each with `answer`'s
/// rows for it, or fails it for nil.
@MainActor
private struct Fleet {
    let a = URL(string: "http://a.test:7448")!
    let b = URL(string: "http://b.test:7448")!
    let lists = Lists()
    let model: SessionsModel

    init() {
        model = SessionsModel(
            clients: [a, b].map { EvClient(endpoint: Endpoint(baseURL: $0, token: "")) },
            fetch: lists.fetch
        )
    }

    func refresh(_ answer: (URL) -> [SessionInfo]?) async {
        let from = lists.requests.count
        let task = Task { await model.refresh() }
        await lists.settle(requests: from + 2)
        for n in from ..< from + 2 {
            if let rows = answer(lists.requests[n]) {
                lists.answer(n, with: SessionsModel.Fetched(sessions: rows, info: try? labelsInfo()))
            } else {
                lists.fail(n)
            }
        }
        await task.value
    }
}

/// A list says what its own scope holds (#1544): machine a has sessions
/// and b none, so b's list and the empty label say there is nothing
/// here, and a's list and the fleet's show rows. Counted from the counts
/// kept, not by a scan.
@MainActor
@Test
func anEmptyScopeIsNotTheFleet() async throws {
    let fleet = Fleet()
    let (model, a, b) = (fleet.model, fleet.a, fleet.b)
    #expect(placeholder(model, .machine(b), "") == .loading, "nothing has answered yet")
    let rows = try [row("1", title: "archive race", label: app), row("2", title: "flaky test", label: app)]
    await fleet.refresh { $0 == a ? rows : [] }
    #expect(model.count(in: .machine(a)) == 2)
    #expect(model.count(in: .machine(b)) == 0)
    #expect(placeholder(model, .all, "") == nil)
    #expect(placeholder(model, .machine(a), "") == nil)
    #expect(placeholder(model, .machine(b), "") == .empty(aside: nil))
    #expect(
        placeholder(model, .machine(b), "zzz") == .empty(aside: nil),
        "a query over nothing finds nothing to search"
    )
    #expect(placeholder(model, .label(app), "") == nil)
    #expect(placeholder(model, .label(docs), "") == .empty(aside: nil))
    #expect(placeholder(model, .unlabeled, "") == .empty(aside: nil))
}

/// Archiving the last session of b leaves b's list empty, said as that,
/// while a's still shows its own.
@MainActor
@Test
func archivingTheLastRowEmptiesOnlyThatScope() async throws {
    let fleet = Fleet()
    let (model, a, b) = (fleet.model, fleet.a, fleet.b)
    let (one, two) = try (row("1", title: "on a"), row("2", title: "on b"))
    await fleet.refresh { $0 == a ? [one] : [two] }
    #expect(placeholder(model, .machine(b), "") == nil)
    // under an open session, so the archive asks no machine again here.
    model.sessionOpened()
    model.archivedOnServer(SessionRef(server: b, id: "2"))
    #expect(model.count(in: .machine(b)) == 0)
    #expect(placeholder(model, .machine(b), "") == .empty(aside: nil))
    #expect(placeholder(model, .machine(a), "") == nil)
}

/// A machine that does not answer is said to be unreachable on its own
/// list, with nothing of another machine shown there; once it answers,
/// its rows show. One that stops answering keeps its last rows, and its
/// error belongs to its list alone.
@MainActor
@Test
func anUnreachableMachineIsSaidOnItsOwnList() async throws {
    let fleet = Fleet()
    let (model, a, b) = (fleet.model, fleet.a, fleet.b)
    let (one, two) = try (row("1", title: "on a"), row("2", title: "on b"))
    await fleet.refresh { $0 == a ? [one] : nil }
    guard case let .unreachable(machine, why)? = placeholder(model, .machine(b), "") else {
        Issue.record("b's list does not say b is unreachable")
        return
    }
    #expect(machine == b)
    #expect(!why.summary.isEmpty)
    #expect(placeholder(model, .machine(a), "") == nil)
    #expect(model.error(for: .machine(a)) == nil)

    await fleet.refresh { $0 == a ? [one] : [two] }
    #expect(placeholder(model, .machine(b), "") == nil, "recovered")
    #expect(model.error(for: .machine(b)) == nil)

    await fleet.refresh { $0 == a ? [one] : nil }
    #expect(placeholder(model, .machine(b), "") == nil, "its last rows still show")
    #expect(model.error(for: .machine(b)) != nil, "and say they are the last ones")
    #expect(model.subtitle(for: .machine(b)).hasPrefix("Not answering"), "not \"All quiet\"")
    #expect(model.subtitle(for: .machine(a)) == "All quiet", "a answered")
}

/// With no machine answering, the fleet's list says so rather than that
/// there are no sessions; with one answering, an empty fleet is empty and
/// names the other.
@MainActor
@Test
func noMachineAnsweringIsNotNoSessions() async {
    let fleet = Fleet()
    let model = fleet.model
    await fleet.refresh { _ in nil }
    guard case .unreachable(nil, _)? = placeholder(model, .all, "") else {
        Issue.record("the fleet's list does not say no machine answered")
        return
    }
    await fleet.refresh { $0 == fleet.a ? [] : nil }
    guard case let .empty(aside)? = placeholder(model, .all, "") else {
        Issue.record("an empty fleet with a machine answering is not empty")
        return
    }
    #expect(aside?.summary.contains("b.test") == true)
}

/// A search that finds nothing in the scope says no session matches, not
/// that the scope has none; one that finds a session of another scope
/// finds nothing here.
@MainActor
@Test
func aSearchWithoutMatchesIsNotAnEmptyScope() async throws {
    let fleet = Fleet()
    let (model, a, b) = (fleet.model, fleet.a, fleet.b)
    let (one, two) = try (row("1", title: "archive race"), row("2", title: "flaky test"))
    await fleet.refresh { $0 == a ? [one] : [two] }
    #expect(placeholder(model, .all, "archive") == nil)
    #expect(placeholder(model, .all, "  ") == nil)
    #expect(placeholder(model, .all, "zzz") == .noMatches)
    #expect(placeholder(model, .machine(b), "archive") == .noMatches)
    #expect(placeholder(model, .machine(b), "work/flaky") == nil, "the folder is searched too")
}
