@testable import ev
import EvKit
import Foundation
import Testing

/// Goal Details is the page's, so a reconnect, which hides the Goal bar
/// until the feed catches up, does not close it.
struct GoalDetailsTests {
    private let goal = { var g = Goal(plan: "Run tests"); g.status = .spent; return g }()

    @Test func aShortGoalKeepsItsFullSpokenTitle() {
        let objective = "# Run tests\nInclude the slow suite."
        #expect(GoalBar.accessibilityTitle(GoalBar.title(of: objective)) == "Run tests")
    }

    @Test func aLongGoalHasABoundedSpokenTitleWithoutSplittingCharacters() {
        let prefix = String(repeating: "👩🏽‍💻", count: 80)
        #expect(GoalBar.accessibilityTitle(prefix) == prefix)
        let objective = prefix + String(repeating: " check the build", count: 120)
        #expect(GoalBar.accessibilityTitle(GoalBar.title(of: objective)) == prefix + "…")
    }

    @Test func aReconnectKeepsTheSheetAndItsGoal() {
        var details = GoalDetails()
        details.open(goal)
        let opened = details.shown
        // the stream drops and replays: not caught up, then caught up again.
        details.settle(caughtUp: false, goal: goal)
        details.settle(caughtUp: false, goal: nil)
        details.settle(caughtUp: true, goal: Goal(plan: "Run tests"))
        #expect(details.shown == opened)
        #expect(details.shown?.goal == goal)
    }

    @Test func aClearedGoalClosesIt() {
        var details = GoalDetails()
        details.open(goal)
        details.settle(caughtUp: true, goal: nil)
        #expect(details.shown == nil)
    }

    @Test func closingIsThePersons() {
        var details = GoalDetails()
        details.open(goal)
        details.close()
        #expect(details.shown == nil)
        details.settle(caughtUp: false, goal: goal)
        #expect(details.shown == nil)
    }
}

private func goalEvent(_ id: String, objective: String, seq: Int) throws -> EvClient.StreamElement {
    let line = #"{"seq":\#(seq),"type":"goal","goal":{"id":"\#(id)","action":"set","objective":"\#(objective)"}}"#
    return try .event(JSONDecoder().decode(Event.self, from: Data(line.utf8)))
}

@MainActor @Test func goalCommandsStayWithTheDisplayedSession() async throws {
    let url = try #require(URL(string: "http://goal.test"))
    let client = EvClient(endpoint: Endpoint(baseURL: url, token: ""))
    var posted: [Command] = []
    let model = SessionModel(client: client, id: "s", info: fixtureInfo(), submit: { posted.append($0) })
    let absent = GoalExpectation(nil)
    model.supportsSessionInputs = false
    #expect(await !model.setGoal(id: "g", objective: "ship it", expectedIncarnation: "shown", expect: absent))
    #expect(model.error?.summary == SessionModel.upgradeMessage)

    fixtureReady(model, incarnation: "shown")
    #expect(await !model.setGoal(id: "g", objective: "ship it", expectedIncarnation: "fixture", expect: absent))
    #expect(posted.isEmpty)
    #expect(await model.setGoal(id: "g", objective: "ship it", expectedIncarnation: "shown", expect: absent))
    guard case let .setGoal(id, objective, incarnation, expectation, takeControl) = try #require(posted.first) else {
        Issue.record("expected goal.set")
        return
    }
    #expect(id == "g" && objective == "ship it" && incarnation == "shown" && expectation == absent && !takeControl)

    try model.receive(goalEvent("g", objective: "ship it", seq: 1))
    let shown = try #require(model.state.goal)
    let expect = GoalExpectation(shown)
    #expect(await model.goalAction(.resume, expectedIncarnation: "shown", expect: expect))
    guard case let .goalActionGuarded(action, life, expectation, takeControl) = try #require(posted.last) else {
        Issue.record("expected a guarded goal action")
        return
    }
    #expect(action == .resume && life == "shown" && expectation == expect && !takeControl)
}

@MainActor @Test func goalActionRefusesReplacementBeforeTaskRuns() async throws {
    let url = try #require(URL(string: "http://goal.test"))
    let client = EvClient(endpoint: Endpoint(baseURL: url, token: ""))
    var posted: [Command] = []
    let model = SessionModel(client: client, id: "s", info: fixtureInfo(), submit: { posted.append($0) })
    fixtureReady(model, incarnation: "shown")
    try model.receive(goalEvent("a", objective: "first", seq: 1))
    let shown = try #require(model.state.goal)
    model.requestGoalAction(.clear, for: shown, incarnation: "shown")
    try model.receive(goalEvent("b", objective: "second", seq: 2))
    for _ in 0 ..< 100 where model.error == nil {
        await Task.yield()
    }
    #expect(posted.isEmpty)
    #expect(model.error != nil)
}

@MainActor @Test func goalActionRefusesReplacedSession() async throws {
    let url = try #require(URL(string: "http://goal.test"))
    let client = EvClient(endpoint: Endpoint(baseURL: url, token: ""))
    var posted: [Command] = []
    let model = SessionModel(client: client, id: "s", info: fixtureInfo(), submit: { posted.append($0) })
    fixtureReady(model, incarnation: "shown")
    try model.receive(goalEvent("g", objective: "same", seq: 1))
    let shown = try #require(model.state.goal)
    model.requestGoalAction(.clear, for: shown, incarnation: "shown")
    model.receive(.reset)
    fixtureReady(model, incarnation: "new-life")
    try model.receive(goalEvent("g", objective: "same", seq: 1))
    for _ in 0 ..< 100 where model.error == nil {
        await Task.yield()
    }
    #expect(posted.isEmpty)
    #expect(model.error != nil)
}

@MainActor @Test func goalSetKeepsTheDisplayedEmptyState() async throws {
    let url = try #require(URL(string: "http://goal.test"))
    let client = EvClient(endpoint: Endpoint(baseURL: url, token: ""))
    var posted: [Command] = []
    let model = SessionModel(client: client, id: "s", info: fixtureInfo(), submit: { posted.append($0) })
    fixtureReady(model, incarnation: "shown")
    let expect = GoalExpectation(model.state.goal)
    try model.receive(goalEvent("other", objective: "new", seq: 1))
    #expect(await !model.setGoal(id: "mine", objective: "my draft", expectedIncarnation: "shown", expect: expect))
    #expect(posted.isEmpty)
    #expect(model.error != nil)
}
