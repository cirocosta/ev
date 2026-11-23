@testable import EvKit
import Foundation
import Testing

private func folded(_ lines: [String]) throws -> Transcript {
    var t = Transcript()
    for (i, line) in lines.enumerated() {
        let json = #"{"seq":\#(i + 1),"time":"2026-11-22T10:00:0\#(i % 10)Z",\#(line)}"#
        try t.apply(JSONDecoder().decode(Event.self, from: Data(json.utf8)))
    }
    return t
}

private func goal(_ fields: String) -> String {
    #""type":"goal","goal":{"id":"g1",\#(fields)}"#
}

private func audit(_ verdict: String, _ reason: String) -> String {
    goal(#""action":"audit","verdict":{"verdict":"\#(verdict)","reason":"\#(reason)"}"#)
}

@Test func aGoalIsFoldedAsTheServerFoldsIt() throws {
    let set = goal(#""action":"set","objective":"ship the flag","budget":3"#)
    var t = try folded([set])
    #expect(t.goal?.objective == "ship the flag" && t.goal?.status == .working && t.goal?.budget == 3)
    // a check that finds more to do uses a turn and keeps it working.
    t = try folded([set, audit("not_done", "tests fail")])
    #expect(t.goal?.status == .working && t.goal?.used == 1 && t.goal?.reason == "tests fail")
    // out of turns, it pauses and says so.
    t = try folded([set, audit("not_done", "a"), audit("not_done", "b"), audit("not_done", "still failing")])
    #expect(t.goal?.status == .paused && t.goal?.reason == "Used its 3 turns. still failing")
    t = try folded([set, audit("verified", "all green")])
    #expect(t.goal?.status == .done)
    // a check that could not tell pauses it.
    t = try folded([set, audit("uncertain", "needs your choice")])
    #expect(t.goal?.status == .paused && t.goal?.reason == "needs your choice")
}

@Test func aGoalIsPausedResumedEditedAndCleared() throws {
    let set = goal(#""action":"set","objective":"one""#)
    var t = try folded([set, goal(#""action":"pause","reason":"You paused it""#)])
    #expect(t.goal?.status == .paused && t.goal?.budget == Goal.turns)
    t = try folded([set, goal(#""action":"pause","reason":"x""#), goal(#""action":"resume""#)])
    #expect(t.goal?.status == .working && t.goal?.reason == "")
    t = try folded([set, goal(#""action":"edit","objective":"two""#)])
    #expect(t.goal?.objective == "two")
    t = try folded([set, goal(#""action":"clear""#)])
    #expect(t.goal == nil)
}

@Test func theWorkingModelCanSayAGoalIsDoneOrBlocked() throws {
    // what a server without a judge records.
    let set = goal(#""action":"set","objective":"one""#)
    var t = try folded([set, goal(#""action":"complete","reason":"verified by the suite""#)])
    #expect(t.goal?.status == .done)
    t = try folded([set, goal(#""action":"block","reason":"needs a token""#)])
    #expect(t.goal?.status == .blocked && t.goal?.reason == "needs a token")
    // an action from a later server leaves the goal as it is.
    t = try folded([set, goal(#""action":"mystery""#)])
    #expect(t.goal?.status == .working)
}

@Test func planModeIsFolded() throws {
    let t = try folded([#""type":"planning","planning":{"enabled":true}"#])
    #expect(t.planning)
}

@Test func goalCommandsAreWhatTheServerTakes() throws {
    func json(_ command: Command) throws -> String {
        let data = try JSONEncoder().encode(command)
        let object = try JSONSerialization.jsonObject(with: data)
        let sorted = try JSONSerialization.data(withJSONObject: object, options: .sortedKeys)
        return String(bytes: sorted, encoding: .utf8) ?? ""
    }
    #expect(try json(.setGoal(id: "abc", objective: "ship it")) ==
        #"{"id":"abc","objective":"ship it","type":"goal.set"}"#)
    #expect(try json(.pauseGoal) == #"{"type":"goal.pause"}"#)
    #expect(try json(.resumeGoal) == #"{"type":"goal.resume"}"#)
    #expect(try json(.clearGoal) == #"{"type":"goal.clear"}"#)
}
