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
    let set = goal(#""action":"set","objective":"ship the flag""#)
    var t = try folded([set])
    #expect(t.goal?.objective == "ship the flag" && t.goal?.status == .working)
    // an audit that finds more work does not spend a turn allowance.
    t = try folded([set] + Array(repeating: audit("not_done", "tests fail"), count: 12))
    #expect(t.goal?.status == .working)
    t = try folded([set, audit("verified", "all green")])
    #expect(t.goal?.status == .done)
    // a check that could not tell pauses it.
    t = try folded([set, audit("uncertain", "needs your choice")])
    #expect(t.goal?.status == .paused && t.goal?.reason == "needs your choice")
}

@Test func aGoalIsPausedResumedEditedAndCleared() throws {
    let set = goal(#""action":"set","objective":"one""#)
    var t = try folded([set, goal(#""action":"pause","reason":"You paused it""#)])
    #expect(t.goal?.status == .paused)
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
    #expect(t.goal?.status == .spent && t.goal?.reason == "Used its 20000-token budget")
    // an action from a later server leaves the goal as it is.
    t = try folded([set, goal(#""action":"mystery""#)])
    #expect(t.goal?.status == .working)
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

// MARK: plan mode

private let planOn = #""type":"planning","planning":{"enabled":true}"#
private let planOff = #""type":"planning","planning":{"enabled":false}"#
private let begun = #""type":"session","session":{"id":"s1","cwd":"/w"}"#
private let turnStarted = #""type":"turn.start","turn_start":{"id":"t"}"#
private let turnDone = #""type":"turn.end","turn_end":{"id":"t","status":"done"}"#

private func presents(_ call: String) -> String {
    let calls = #"[{"id":"\#(call)","name":"present_plan","arguments":{}}]"#
    return #""type":"message","message":{"role":"assistant","text":"","tool_calls":\#(calls)}"#
}

private func presented(_ call: String, _ version: String, failed: Bool = false) -> String {
    let facts = failed ? "" : #","facts":{"proposal":{"version":"\#(version)"}}"#
    let result = #""role":"tool","tool_call_id":"\#(call)","text":"x","failed":\#(failed)\#(facts)"#
    return #""type":"message","message":{\#(result)}"#
}

@Test(arguments: [true, false])
func planSelectionWaitsForTheRunningTurnToEnd(enabled: Bool) throws {
    let events = [begun] + (enabled ? [] : [planOn]) + [turnStarted, enabled ? planOn : planOff]
    let running = try folded(events)
    #expect(running.planning != enabled)
    #expect(running.planningPending == enabled)
    #expect(running.planningSelected == enabled)
    let ended = try folded(events + [turnDone])
    #expect(ended.planning == enabled)
    #expect(ended.planningPending == nil)
    #expect(ended.planningSelected == enabled)
}

@Test func cancellingAPendingPlanExitKeepsThePresentedRevision() throws {
    let ready = [begun, planOn, turnStarted, presents("c1"), presented("c1", "v1")]
    let leaving = try folded(ready + [planOff])
    #expect(leaving.planning && leaving.plan.proposal == "v1")
    let cancelled = try folded(ready + [planOff, planOn])
    #expect(cancelled.planningPending == nil && cancelled.planningSelected)
    #expect(cancelled.planning && cancelled.plan.proposal == "v1")
    #expect(try folded(ready + [planOff, planOn, turnDone, planOn]).plan.proposal == "v1")
    let left = try folded(ready + [planOff, turnDone])
    #expect(!left.planning && left.plan.proposal == nil)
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
        ("the mode switched", planOff),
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
        turnDone,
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
        #""type":"message","message":{"role":"tool","tool_call_id":"p1","text":"Plan recorded"}"#,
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

@Test func aDoneTurnFinishesOnlyItsOwnWorkingChecklistStep() throws {
    let start = #""type":"turn.start","turn_start":{"id":"t1"}"#
    let call = #""type":"message","message":{"role":"assistant","tool_calls":["#
        + #"{"id":"p1","name":"plan","arguments":{"steps":["#
        + #"{"text":"land","status":"in_progress"},{"text":"later","status":"pending"}]}}]}"#
    let result = #""type":"message","message":{"role":"tool","tool_call_id":"p1","text":"Plan recorded"}"#
    for status in ["done", "interrupted"] {
        let end = #""type":"turn.end","turn_end":{"id":"t1","status":"\#(status)"}"#
        let transcript = try folded([begun, start, call, result, end])
        let expected: [Checklist.Step.Status] = [status == "done" ? .done : .working, .pending]
        #expect(transcript.checklist?.steps.map(\.status) == expected)
        let row = transcript.items.compactMap { item -> ToolItem? in
            if case let .tool(tool) = item.kind, tool.call.id == "p1" {
                return tool
            }
            return nil
        }.first
        #expect(row?.checklist?.steps.map(\.status) == expected)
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
/// words, and the feed shows it where it happened.
@Test func aMilestoneKeepsTheGoalWorkingAndShowsInTheFeed() throws {
    func event(_ s: String) throws -> Event {
        try JSONDecoder().decode(Event.self, from: Data(s.utf8))
    }
    var t = Transcript()
    try t.apply(event(
        #"{"seq":1,"time":"2026-11-23T10:00:00Z","type":"goal","#
            + #""goal":{"id":"g","action":"set","objective":"Triage until none is left"}}"#
    ))
    try t.apply(event(#"{"seq":2,"time":"2026-11-23T10:00:01Z","type":"turn.start","turn_start":{"id":"t1"}}"#))
    try t.apply(event(
        #"{"seq":3,"time":"2026-11-23T10:05:00Z","type":"turn.end","turn_end":{"id":"t1","status":"done","goal":"g"}}"#
    ))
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
