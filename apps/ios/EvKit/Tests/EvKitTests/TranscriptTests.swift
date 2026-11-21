@testable import EvKit
import Foundation
import Testing

/// The recorded session logs that the Rust protocol tests replay.
let fixtures = URL(fileURLWithPath: #filePath)
    .deletingLastPathComponent() // EvKitTests
    .deletingLastPathComponent() // Tests
    .deletingLastPathComponent() // EvKit
    .deletingLastPathComponent() // ios
    .deletingLastPathComponent() // apps
    .deletingLastPathComponent() // repo root
    .appendingPathComponent("crates/ev-protocol/tests/fixtures")

func events(_ name: String) throws -> [Event] {
    let text = try String(contentsOf: fixtures.appendingPathComponent(name), encoding: .utf8)
    return try text.split(separator: "\n").map { try JSONDecoder().decode(Event.self, from: Data($0.utf8)) }
}

func fold(_ name: String) throws -> Transcript {
    var t = Transcript()
    for e in try events(name) {
        t.apply(e)
    }
    return t
}

@Test func everyFixtureDecodes() throws {
    let names = try FileManager.default.contentsOfDirectory(atPath: fixtures.path).filter { $0.hasSuffix(".jsonl") }
    #expect(names.count > 10)
    for name in names {
        let all = try events(name)
        #expect(!all.isEmpty, "\(name)")
        #expect(all.allSatisfy { !$0.type.isEmpty }, "\(name)")
        _ = try fold(name)
    }
}

@Test func approvalIsDecidedAndToolGetsResult() throws {
    let t = try fold("approval.jsonl")
    #expect(t.pendingApproval == nil)
    #expect(!t.isRunning)
    let tools = t.items.compactMap {
        if case let .tool(x) = $0.kind {
            x
        } else {
            nil
        }
    }
    let approved = try #require(tools.first { $0.approval != nil })
    #expect(approved.approval?.tool == "subagent")
    #expect(approved.approved == true)
    #expect(approved.result != nil)
    #expect(approved.call.arguments["machine"]?.string == "xps")
}

@Test func questionsAreAnsweredOrWithdrawn() throws {
    let t = try fold("question.jsonl")
    let questions = t.items.compactMap {
        if case let .question(q) = $0.kind {
            q
        } else {
            nil
        }
    }
    #expect(questions.count == 2)
    #expect(questions[0].question.questions.first?.question == "Which framework?")
    #expect(questions[0].answer?.answers.map(\.options) == [[0], [0, 2]])
    #expect(questions[1].answer?.answers.isEmpty == true)
    #expect(questions[1].answer?.reason == "withdrawn")
    // the `ask` calls show as questions, not as tool rows.
    let tools = t.items.compactMap {
        if case let .tool(x) = $0.kind {
            x
        } else {
            nil
        }
    }
    #expect(!tools.contains { $0.call.name == "ask" })
    let ends = t.items.compactMap {
        if case let .turnEnd(summary) = $0.kind {
            summary.end.status
        } else {
            nil
        }
    }
    #expect(ends == ["done", "interrupted"])
}

@Test func replayedRecordsAreFoldedOnce() throws {
    var t = Transcript()
    let all = try events("multiturn.jsonl")
    for e in all {
        t.apply(e)
    }
    let count = t.items.count
    for e in all {
        t.apply(e)
    }
    #expect(t.items.count == count)
    #expect(t.cursor == all.last?.seq)
}

@Test func inputDuringTurnIsQueuedUntilDelivered() throws {
    func line(_ s: String) throws -> Event {
        try JSONDecoder().decode(Event.self, from: Data(s.utf8))
    }
    var t = Transcript()
    try t.apply(line(#"{"seq":1,"time":"2026-10-18T18:00:00Z","type":"turn.start","turn_start":{"id":"t1"}}"#))
    try t
        .apply(
            line(
                #"{"seq":2,"time":"2026-10-18T18:00:01Z","type":"input","#
                    + #""input":{"id":"i1","text":"next","mode":"queue"}}"#
            )
        )
    #expect(t.queued.map(\.id) == ["i1"])
    try t
        .apply(
            line(#"{"seq":3,"time":"2026-10-18T18:00:02Z","type":"turn.end","turn_end":{"id":"t1","status":"done"}}"#)
        )
    try t.apply(line(#"{"seq":4,"time":"2026-10-18T18:00:03Z","type":"turn.start","turn_start":{"id":"t2"}}"#))
    try t
        .apply(
            line(
                #"{"seq":5,"time":"2026-10-18T18:00:04Z","type":"message","#
                    + #""message":{"role":"user","text":"next","input":"i1"}}"#
            )
        )
    #expect(t.queued.isEmpty)
    #expect(t.isRunning)
}

@Test func streamedTextFollowsByteOffsets() {
    var s = Streamed()
    func extend(_ offset: Int, _ delta: String) -> Bool {
        s.extend(TextDelta(turn: "t", offset: offset, delta: delta))
    }
    #expect(extend(0, "héllo"))
    // "é" is two bytes, so "llo" starts at byte 3. an overlap that ends
    // where we already are adds nothing.
    #expect(!extend(3, "llo"))
    #expect(extend(3, "llo wörld"))
    #expect(s.text == "héllo wörld")
    // a frame past the end marks a gap and holds the text.
    #expect(!extend(100, "x"))
    #expect(s.gap)
    #expect(s.text == "héllo wörld")
}

@Test func liveFrameSetsTextAndController() throws {
    let e = try JSONDecoder().decode(
        Event.self,
        from: Data((
            #"{"time":"2026-10-18T18:00:00Z","type":"live","#
                + #""live":{"controller":"ev-1","status":{"activity":"responding"},"text":"partial"}}"#
        ).utf8)
    )
    var t = Transcript()
    t.apply(e)
    #expect(t.controller == "ev-1")
    #expect(t.activity == "responding")
    #expect(t.streamed.text == "partial")
}

@Test func serverTimesParse() {
    #expect(EvTime.parse("2026-10-18T17:54:45.17252+02:00") != nil)
    #expect(EvTime.parse("2026-10-18T18:00:00.000000+02:00") != nil)
    #expect(EvTime.parse("2026-10-18T18:00:00Z") != nil)
}

@Test func shellVerbsClaimOnlyWhatTheResultShows() throws {
    func tool(_ result: String?) throws -> ToolItem {
        let call = try JSONDecoder().decode(
            ToolCall.self,
            from: Data(#"{"id":"c","name":"shell","arguments":{"command":"sleep 120"}}"#.utf8)
        )
        var t = ToolItem(call: call)
        t.result = result
        return t
    }
    // recorded when a turn was interrupted while `sleep 120` ran.
    let started = try tool(#"{"exit_code":null,"id":"sh5","output":"","running":true}"#)
    #expect(started.isBackground)
    #expect(ToolPresentation(started).verb == "Started")
    #expect(try ToolPresentation(tool(#"{"exit_code":1,"id":"sh1","output":"x","running":false}"#)).verb == "Ran")
    #expect(try ToolPresentation(tool("done")).verb == "Requested command")
    #expect(try ToolPresentation(tool(nil)).verb == "Running")
}

@Test func toolOutcomeReadsAResultOnce() {
    let shell = ToolOutcome(#"{"exit_code":2,"id":"sh1","output":"boom","running":false}"#)
    #expect(shell.output == "boom")
    #expect(shell.exitCode == 2)
    #expect(!shell.isBackground)
    let background = ToolOutcome(#"{"exit_code":null,"id":"sh5","running":true}"#)
    #expect(background.output == "")
    #expect(background.exitCode == nil)
    #expect(background.isBackground)
    // json that is not a shell observation reads as written.
    let file = #"{"exit_code":0,"name":"x"}"#
    #expect(ToolOutcome(file).output == file)
    #expect(ToolOutcome(file).exitCode == 0)
    for text in ["{not json", "plain"] {
        #expect(ToolOutcome(text).output == text)
        #expect(ToolOutcome(text).exitCode == nil)
        #expect(!ToolOutcome(text).isBackground)
    }
    #expect(ToolOutcome(nil).output == nil)
}

@Test func toolRunsFoldIntoOneSummary() throws {
    let t = try fold("multiturn.jsonl")
    let groups = t.blocks.compactMap {
        if case let .tools(_, tools) = $0 {
            tools
        } else {
            nil
        }
    }
    #expect(!groups.isEmpty)
    // no tool row is left outside a group unless it waits for a decision.
    #expect(!t.blocks.contains {
        if case let .item(i) = $0, case .tool = i.kind {
            true
        } else {
            false
        }
    })
    let shells = groups.flatMap(\.self).filter { $0.call.name == "shell" }.count
    let summary = ToolSummary.describe(groups.flatMap(\.self))
    #expect(summary.hasPrefix(shells == 1 ? "Ran a command" : "Ran \(shells) commands"))
}

@Test func waitingCallStandsAlone() throws {
    var t = Transcript()
    for e in try events("approval.jsonl").prefix(6) {
        t.apply(e)
    }
    #expect(t.pendingApproval != nil)
    #expect(t.blocks.contains {
        if case let .item(i) = $0, case let .tool(tool) = i.kind {
            tool.awaitsDecision
        } else {
            false
        }
    })
}

@Test func inputsStayQueuedUntilDelivered() throws {
    // two inputs arrive while idle; the first turn delivers only in1.
    let all = try events("edge.jsonl")
    var t = Transcript()
    for e in all.prefix(4) {
        t.apply(e)
    }
    #expect(t.queued.map(\.id) == ["in1", "in2"])
    t.apply(all[4])
    #expect(t.queued.map(\.id) == ["in2"])
}

@Test func turnSummaryTimesTheTurnAndCountsEdits() throws {
    let t = try fold("multiturn.jsonl")
    let summaries = t.items.compactMap {
        if case let .turnEnd(s) = $0.kind {
            s
        } else {
            nil
        }
    }
    let first = try #require(summaries.first)
    #expect((first.seconds ?? 0) > 0)
    #expect(first.editedFiles == 0)
}

@Test func onlyConfirmedEditsCount() throws {
    func line(_ s: String) throws -> Event {
        try JSONDecoder().decode(Event.self, from: Data(s.utf8))
    }
    let call = { (id: String) in
        #"{"seq":0,"time":"2026-10-18T18:00:01Z","type":"message","message":{"role":"assistant","tool_calls":"#
            + #"[{"id":"\#(id)","name":"edit_file","arguments":{"path":"x"}}]}}"#
    }
    let result = { (id: String, extra: String) in
        #"{"seq":0,"time":"2026-10-18T18:00:02Z","type":"message","message":{"role":"tool","tool_call_id":"\#(id)","#
            + #""text":"ok"\#(extra)}}"#
    }
    var lines = [#"{"seq":1,"time":"2026-10-18T18:00:00Z","type":"turn.start","turn_start":{"id":"t"}}"#]
    lines += [call("denied"), result("denied", #","failed":true"#)]
    lines += [call("failed"), result("failed", #","failed":true,"facts":{"edit":{"path":"x"}}"#)]
    lines += [call("a"), result("a", #","facts":{"edit":{"path":"x"}}"#)]
    lines += [call("b"), result("b", #","facts":{"edit":{"path":"x"}}"#)]
    lines.append(#"{"seq":0,"time":"2026-10-18T18:00:09Z","type":"turn.end","turn_end":{"id":"t","status":"done"}}"#)
    var t = Transcript()
    for (i, text) in lines.enumerated() {
        var e = try line(text)
        e.seq = UInt64(i + 1)
        t.apply(e)
    }
    let summary = try #require(t.items.compactMap {
        if case let .turnEnd(s) = $0.kind {
            s
        } else {
            nil
        }
    }.first)
    // one denied, one failed, two successful edits of the same file.
    #expect(summary.editedFiles == 1)
}
