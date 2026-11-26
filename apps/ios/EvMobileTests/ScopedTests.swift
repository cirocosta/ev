@testable import ev
import EvKit
import Foundation
import Testing

private func row(_ id: String, title: String, project: String = "p") throws -> SessionInfo {
    let line = #"{"id":"\#(id)","title":"\#(title)","status":"idle","project_id":"\#(project)""#
        + #","cwd":"/work/\#(title)","updated":"2026-11-21T20:00:00Z"}"#
    return try JSONDecoder().decode(SessionInfo.self, from: Data(line.utf8))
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
                lists.answer(n, with: SessionsModel.Fetched(sessions: rows, projects: ["p": "App", "d": "Docs"]))
            } else {
                lists.fail(n)
            }
        }
        await task.value
    }
}

/// A list says what its own scope holds (#1544): machine a has sessions
/// and b none, so b's list and the empty project say there is nothing
/// here, and a's list and the fleet's show rows. Counted from the counts
/// kept, not by a scan.
@MainActor
@Test
func anEmptyScopeIsNotTheFleet() async throws {
    let fleet = Fleet()
    let (model, a, b) = (fleet.model, fleet.a, fleet.b)
    #expect(model.placeholder(for: .machine(b), query: "") == .loading, "nothing has answered yet")
    let rows = try [row("1", title: "archive race"), row("2", title: "flaky test")]
    await fleet.refresh { $0 == a ? rows : [] }
    #expect(model.count(in: .machine(a)) == 2)
    #expect(model.count(in: .machine(b)) == 0)
    #expect(model.placeholder(for: .all, query: "") == nil)
    #expect(model.placeholder(for: .machine(a), query: "") == nil)
    #expect(model.placeholder(for: .machine(b), query: "") == .empty(aside: nil))
    #expect(model.placeholder(for: .project("App"), query: "") == nil)
    #expect(model.placeholder(for: .project("Docs"), query: "") == .empty(aside: nil))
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
    #expect(model.placeholder(for: .machine(b), query: "") == nil)
    // under an open session, so the archive asks no machine again here.
    model.sessionOpened()
    model.archivedOnServer(SessionRef(server: b, id: "2"))
    #expect(model.count(in: .machine(b)) == 0)
    #expect(model.placeholder(for: .machine(b), query: "") == .empty(aside: nil))
    #expect(model.placeholder(for: .machine(a), query: "") == nil)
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
    guard case let .unreachable(machine, why)? = model.placeholder(for: .machine(b), query: "") else {
        Issue.record("b's list does not say b is unreachable")
        return
    }
    #expect(machine == b)
    #expect(!why.isEmpty)
    #expect(model.placeholder(for: .machine(a), query: "") == nil)
    #expect(model.error(for: .machine(a)) == nil)

    await fleet.refresh { $0 == a ? [one] : [two] }
    #expect(model.placeholder(for: .machine(b), query: "") == nil, "recovered")
    #expect(model.error(for: .machine(b)) == nil)

    await fleet.refresh { $0 == a ? [one] : nil }
    #expect(model.placeholder(for: .machine(b), query: "") == nil, "its last rows still show")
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
    guard case .unreachable(nil, _)? = model.placeholder(for: .all, query: "") else {
        Issue.record("the fleet's list does not say no machine answered")
        return
    }
    await fleet.refresh { $0 == fleet.a ? [] : nil }
    guard case let .empty(aside)? = model.placeholder(for: .all, query: "") else {
        Issue.record("an empty fleet with a machine answering is not empty")
        return
    }
    #expect(aside?.contains("b.test") == true)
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
    #expect(model.placeholder(for: .all, query: "archive") == nil)
    #expect(model.placeholder(for: .all, query: "  ") == nil)
    #expect(model.placeholder(for: .all, query: "zzz") == .noMatches)
    #expect(model.placeholder(for: .machine(b), query: "archive") == .noMatches)
    #expect(model.placeholder(for: .machine(b), query: "work/flaky") == nil, "the folder is searched too")
}
