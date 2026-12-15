@testable import ev
import EvKit
import Foundation
import Testing

/// Goal Details is the page's, so a reconnect, which hides the Goal bar
/// until the feed catches up, does not close it.
struct GoalDetailsTests {
    private let goal = { var g = Goal(plan: "Run tests"); g.status = .spent; return g }()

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

@MainActor @Test func goalCommandsStayWithTheDisplayedSession() async throws {
    let url = try #require(URL(string: "http://goal.test"))
    let client = EvClient(endpoint: Endpoint(baseURL: url, token: ""))
    var posted: [Command] = []
    let model = SessionModel(client: client, id: "s", info: fixtureInfo(), submit: { posted.append($0) })
    let goal = Command.setGoal(id: "g", objective: "ship it")
    model.supportsSessionInputs = false
    #expect(await model.goal(goal) == false)
    #expect(model.error?.summary == SessionModel.upgradeMessage)

    fixtureLife(model, incarnation: "shown")
    let stale = Command.setGoal(id: "g", objective: "ship it", expectedIncarnation: "fixture")
    #expect(await model.goal(stale) == false)
    #expect(await model.goal(.goalActionGuarded(.clear, expectedIncarnation: "fixture")) == false)
    #expect(posted.isEmpty)
    #expect(await model.goal(goal))
    guard case let .setGoal(id, objective, incarnation) = try #require(posted.first) else {
        Issue.record("expected goal.set")
        return
    }
    #expect(id == "g" && objective == "ship it" && incarnation == "shown")
    #expect(await model.goal(.resumeGoal))
    guard case .goalActionGuarded(.resume, "shown") = try #require(posted.last) else {
        Issue.record("the goal must resume only in its displayed session")
        return
    }
}
