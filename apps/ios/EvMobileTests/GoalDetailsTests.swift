@testable import ev
import EvKit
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
