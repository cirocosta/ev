@testable import EvKit
import Foundation
import Testing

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
    t = try folded([set, goal(#""action":"limit","origin":"server","reason":"Used its 20000-token budget""#)])
    #expect(t.goal?.status == .spent)
    // each turn of goal work uses one of its turns.
    let worked = #""type":"turn.end","turn_end":{"id":"t1","status":"done","goal":"g1"}"#
    let other = #""type":"turn.end","turn_end":{"id":"t2","status":"done"}"#
    t = try folded([set, worked, other, worked])
    #expect(t.goal?.used == 2)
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
    #expect(try json(.extendGoal(goalID: "g1", revision: 4, additionalTurns: 4, operationID: "key")) ==
        #"{"additional_turns":4,"goal_id":"g1","operation_id":"key","revision":4,"type":"goal.extend"}"#)
}

@Test func goalExtensionWireAndTranscript() throws {
    let decoder = JSONDecoder()
    let ready = #"{"goal_id":"g1","revision":9,"objective":"ship it","turn_limit":8,"turns_used":8,"min_additional_turns":1,"max_additional_turns":92}"#
    let offer = try decoder.decode(GoalExtensionPreview.self, from: Data(ready.utf8))
    #expect(offer.goalID == "g1" && offer.revision == 9 && offer.additionalTurns == (1 ... 92))
    let unknown = #"{"reason":"future_reason","min_additional_turns":1,"max_additional_turns":92}"#
    #expect(try decoder.decode(GoalExtensionPreview.self, from: Data(unknown.utf8)).additionalTurns == nil)
    let response = #"{"seq":10,"goal_extension":{"operation_id":"key","goal_id":"g1","turn_limit":12}}"#
    let receipt = try decoder.decode(EvClient.CommandReceipt.self, from: Data(response.utf8))
    #expect(receipt.seq == 10 && receipt.goalExtension?.operationID == "key" && receipt.goalExtension?.turnLimit == 12)

    let set = goal(#""action":"set","objective":"ship it""#)
    let worked = #""type":"turn.end","turn_end":{"id":"t1","status":"done","goal":"g1"}"#
    let limit = goal(#""action":"limit","limit":"turns""#)
    let input = #""type":"input","input":{"id":"key","mode":"queue","from":"goal","text":"Continue","goal_extension":{"goal_id":"g1","revision":9,"additional_turns":4,"turn_limit":12}}"#
    let spent = [set] + Array(repeating: worked, count: 8) + [limit, input]
    var t = try folded(spent)
    #expect(t.goal?.status == .working && t.goal?.budget == 12 && t.goal?.used == 8)
    t = try folded(spent + [goal(#""action":"milestone","reason":"verified a batch""#)])
    #expect(t.goal?.budget == 12 && t.goal?.used == 0 && t.goal?.milestones == 1)
}

// MARK: plan mode

private let planOn = #""type":"planning","planning":{"enabled":true}"#
private let begun = #""type":"session","session":{"id":"s1","cwd":"/w"}"#

private func presents(_ call: String) -> String {
    let calls = #"[{"id":"\#(call)","name":"present_plan","arguments":{}}]"#
    return #""type":"message","message":{"role":"assistant","text":"","tool_calls":\#(calls)}"#
}

private func presented(_ call: String, _ version: String, failed: Bool = false) -> String {
    let facts = failed ? "" : #","facts":{"proposal":{"version":"\#(version)"}}"#
    let result = #""role":"tool","tool_call_id":"\#(call)","text":"x","failed":\#(failed)\#(facts)"#
    return #""type":"message","message":{\#(result)}"#
}

@Test func aPlanIsPresentedByItsToolInPlanMode() throws {
    var t = try folded([begun, planOn, presents("c1"), presented("c1", "v1")])
    #expect(t.plan.enabled && t.plan.proposal == "v1")
    // a call that failed presents nothing.
    t = try folded([begun, planOn, presents("c1"), presented("c1", "", failed: true)])
    #expect(t.plan.proposal == nil)
    // nor one made with the mode off.
    t = try folded([begun, presents("c1"), presented("c1", "v1")])
    #expect(t.plan.proposal == nil)
}

@Test func whatWasPresentedIsTakenBackAsTheServerTakesIt() throws {
    let ready = [begun, planOn, presents("c1"), presented("c1", "v1")]
    let message = #""type":"input","input":{"id":"i1","text":"one more thing","mode":"queue"}"#
    let cases: [(String, String)] = [
        ("a new message", message),
        ("the mode switched", #""type":"planning","planning":{"enabled":false}"#),
        (
            "the draft saved by hand",
            #""type":"file.edit","file_edit":{"client":"c","edit":{"path":".ev.local/plans/s1.md"}}"#
        ),
        ("a turn that was stopped", #""type":"turn.end","turn_end":{"id":"t","status":"interrupted"}"#),
    ]
    for (what, record) in cases {
        #expect(try folded(ready + [record]).plan.proposal == nil, "\(what)")
    }
    // a turn that ends well, another file saved, and a compaction leave it.
    let kept = [
        #""type":"turn.end","turn_end":{"id":"t","status":"done"}"#,
        #""type":"file.edit","file_edit":{"client":"c","edit":{"path":"src/main.rs"}}"#,
        #""type":"input","input":{"id":"i2","text":"","mode":"queue","compact":true}"#,
    ]
    #expect(try folded(ready + kept).plan.proposal == "v1")
}

@Test func anAcceptedPlanBecomesTheGoal() throws {
    let accept = #""type":"input","input":{"id":"i9","text":"Implement the saved plan.","mode":"steer","#
        + ##""implementation":{"version":"v1","content":"# Plan\nAdd the flag.","goal":true}}"##
    let t = try folded([begun, planOn, presents("c1"), presented("c1", "v1"), accept])
    #expect(!t.plan.enabled && t.plan.proposal == nil)
    #expect(t.goal?.objective == "# Plan\nAdd the flag." && t.goal?.status == .working)
}

/// Any accepted plan leaves Plan mode; only a handoff that says `goal`
/// makes one, as the server's fold has it. A plain handoff leaves the goal
/// the session had, or none.
@Test func onlyAGoalHandoffMakesTheAcceptedPlanTheGoal() throws {
    func accept(_ flag: String) -> String {
        #""type":"input","input":{"id":"i9","text":"Implement the saved plan.","mode":"steer","#
            + ##""implementation":{"version":"v1","content":"# Plan\nAdd the flag."\##(flag)}}"##
    }
    let ready = [begun, planOn, presents("c1"), presented("c1", "v1")]
    let paused = [goal(#""action":"set","objective":"ship it""#), goal(#""action":"pause","reason":"You paused it""#)]
    for (what, flag) in [("false", #","goal":false"#), ("omitted", "")] {
        var t = try folded(ready + [accept(flag)])
        #expect(!t.plan.enabled && t.plan.proposal == nil, "\(what)")
        #expect(t.goal == nil, "\(what): a plain handoff makes no goal")
        t = try folded(paused + ready + [accept(flag)])
        #expect(!t.plan.enabled, "\(what)")
        #expect(t.goal?.objective == "ship it" && t.goal?.status == .paused, "\(what): the paused goal stays")
        #expect(t.goal?.reason == "You paused it", "\(what)")
    }
    // a goal handoff replaces the paused goal with the plan.
    var t = try folded(paused + ready + [accept(#","goal":true"#)])
    #expect(!t.plan.enabled && t.goal?.objective == "# Plan\nAdd the flag." && t.goal?.status == .working)
    // outside Plan mode it makes none: the server's fold sets a goal only
    // while the mode is on.
    t = try folded(paused + [begun, accept(#","goal":true"#)])
    #expect(!t.plan.enabled && t.goal?.objective == "ship it" && t.goal?.status == .paused)
}

/// A plan that becomes the goal starts it without the steps and
/// milestones of the goal before, as a goal that is set does; a plain
/// handoff leaves them. The milestone stays in the feed, where it
/// happened.
@Test func aGoalFromAnAcceptedPlanStartsWithoutTheLastOnesSteps() throws {
    func accept(_ flag: String) -> String {
        #""type":"input","input":{"id":"i9","text":"Implement the saved plan.","mode":"steer","#
            + ##""implementation":{"version":"v1","content":"# Plan\nAdd the flag."\##(flag)}}"##
    }
    let step = #"[{"id":"p1","name":"plan","arguments":{"steps":[{"text":"Step of A","status":"done"}]}}]"#
    let reached = [
        begun,
        goal(#""action":"set","objective":"goal A""#),
        #""type":"message","message":{"role":"assistant","text":"","tool_calls":\#(step)}"#,
        goal(#""action":"milestone","reason":"Milestone of A""#),
        goal(#""action":"complete","reason":"done""#),
        planOn, presents("c1"), presented("c1", "v1"),
    ]
    let a = try folded(reached)
    #expect(a.checklist?.steps.map(\.text) == ["Step of A"] && a.milestones.map(\.text) == ["Milestone of A"])

    let b = try folded(reached + [accept(#","goal":true"#)])
    #expect(b.goal?.objective == "# Plan\nAdd the flag." && b.goal?.status == .working)
    #expect(b.checklist == nil, "goal B shows no step of goal A")
    #expect(b.milestones.isEmpty && b.goal?.milestones == 0, "nor its milestone")
    let rows = b.items.compactMap { item -> String? in
        if case let .milestone(text) = item.kind {
            text
        } else {
            nil
        }
    }
    #expect(rows == ["Milestone of A"], "the feed keeps it where it happened")

    for (what, flag) in [("false", #","goal":false"#), ("omitted", "")] {
        let kept = try folded(reached + [accept(flag)])
        #expect(kept.goal?.objective == "goal A" && kept.goal?.status == .done, "\(what)")
        #expect(kept.checklist == a.checklist && kept.milestones == a.milestones, "\(what)")
    }
}

@Test func acceptingAPlanIsTheExactInputTheServerTakes() throws {
    let data = try JSONEncoder().encode(Command.implementPlan(id: "abc", version: "v1", content: "# Plan"))
    let object = try #require(JSONSerialization.jsonObject(with: data) as? [String: Any])
    #expect(object["type"] as? String == "input.submit" && object["mode"] as? String == "steer")
    #expect(object["text"] as? String == "Implement the saved plan." && object["id"] as? String == "abc")
    let plan = try #require(object["implementation"] as? [String: Any])
    #expect(plan["version"] as? String == "v1" && plan["content"] as? String == "# Plan" && plan["goal"] as? Bool ==
        true)
    #expect(object.count == 5 && plan.count == 3)
    #expect(PlanState.draft(of: "s1") == ".ev.local/plans/s1.md")
}

/// A milestone is progress: the goal keeps working, counts it, keeps its
/// words, starts its turns again, and the feed shows it where it happened.
@Test func aMilestoneKeepsTheGoalWorkingAndShowsInTheFeed() throws {
    func event(_ s: String) throws -> Event {
        try JSONDecoder().decode(Event.self, from: Data(s.utf8))
    }
    var t = Transcript()
    try t.apply(event(
        #"{"seq":1,"time":"2026-11-23T10:00:00Z","type":"goal","#
            + #""goal":{"id":"g","action":"set","objective":"Triage until none is left","budget":4}}"#
    ))
    try t.apply(event(#"{"seq":2,"time":"2026-11-23T10:00:01Z","type":"turn.start","turn_start":{"id":"t1"}}"#))
    try t.apply(event(
        #"{"seq":3,"time":"2026-11-23T10:05:00Z","type":"turn.end","turn_end":{"id":"t1","status":"done","goal":"g"}}"#
    ))
    #expect(t.goal?.used == 1)
    let rows = t.items.count
    let change = try t.apply(event(
        #"{"seq":4,"time":"2026-11-23T10:06:00Z","type":"goal","#
            + #""goal":{"id":"g","action":"milestone","origin":"model","reason":"Triaged 12 issues"}}"#
    ))
    // the row it adds is said, or the feed would show it only with the
    // next record that changes one.
    #expect(t.items.count == rows + 1)
    #expect(change.contains(.rows))
    #expect(t.touched == rows)
    // any other change of the goal adds none, and says so.
    let paused = try t.apply(event(
        #"{"seq":5,"time":"2026-11-23T10:07:00Z","type":"goal","goal":{"id":"g","action":"pause"}}"#
    ))
    #expect(!paused.contains(.rows) && t.items.count == rows + 1)
    try t.apply(event(
        #"{"seq":6,"time":"2026-11-23T10:08:00Z","type":"goal","goal":{"id":"g","action":"resume"}}"#
    ))
    let goal = try #require(t.goal)
    #expect(goal.status == .working && goal.milestones == 1 && goal.milestone == "Triaged 12 issues")
    #expect(goal.used == 0, "its turns are counted anew")
    #expect(t.milestones.map(\.text) == ["Triaged 12 issues"])
    guard case let .milestone(text)? = t.items.last?.kind else {
        Issue.record("the feed has no milestone row")
        return
    }
    #expect(text == "Triaged 12 issues")
    // a new goal starts with none.
    try t.apply(event(
        #"{"seq":7,"time":"2026-11-23T11:00:00Z","type":"goal","goal":{"id":"h","action":"set","objective":"Next"}}"#
    ))
    #expect(t.milestones.isEmpty && t.goal?.milestones == 0)
}

@Test func aPlanCallBecomesTheSessionsSteps() throws {
    let call = #"{"title":"Zoom","steps":[{"text":"Read the review","status":"done"},"#
        + #"{"text":"Remove the minimap","status":"in_progress"},{"text":"Run the suite","status":"pending"}]}"#
    let list = try #require(Checklist(JSONDecoder().decode(JSONValue.self, from: Data(call.utf8))))
    #expect(list.steps.map(\.status) == [.done, .working, .pending])
    #expect(list.current?.text == "Remove the minimap")
    #expect(Checklist(.object(["steps": .array([])])) == nil)
}
