@testable import EvKit
import Foundation
import Testing

private struct Log {
    var transcript = Transcript()
    var seq = 0

    mutating func apply(_ type: String, _ body: [String: Any]) throws {
        seq += 1
        let key = type.replacingOccurrences(of: ".", with: "_")
        let record: [String: Any] = ["seq": seq, "time": "2026-11-25T08:00:00Z", "type": type, key: body]
        try transcript.apply(JSONDecoder().decode(Event.self, from: JSONSerialization.data(withJSONObject: record)))
    }

    mutating func turn(_ id: String) throws {
        try apply("turn.start", ["id": id])
    }

    mutating func end(_ id: String) throws {
        try apply("turn.end", ["id": id, "status": "done"])
    }

    /// An assistant message: `phase` nil leaves the field out.
    mutating func say(
        _ text: String, phase: String? = nil, calls: [String] = [], tool: String = "shell",
        interrupted: Bool = false
    ) throws {
        var body: [String: Any] = ["role": "assistant", "text": text]
        body["phase"] = phase
        if interrupted {
            body["interrupted"] = true
        }
        body["tool_calls"] = calls.map { ["id": $0, "name": tool, "arguments": ["command": "ls"]] }
        try apply("message", body)
    }

    mutating func result(_ id: String, failed: Bool = false) throws {
        try apply("message", [
            "role": "tool", "tool_call_id": id, "text": "ok", "failed": failed,
            "facts": ["shell": ["exit_code": failed ? 1 : 0]],
        ])
    }

    mutating func think() throws {
        try apply("reasoning", ["turn": "t", "duration_ms": 2500, "text": "Look at the tests."])
    }

    var runs: [[ToolItem]] {
        transcript.blocks.compactMap {
            if case let .work(_, run) = $0 {
                run.tools
            } else {
                nil
            }
        }
    }

    /// The prose the feed shows as messages of their own.
    var prose: [String] {
        transcript.blocks.compactMap {
            if case let .item(item) = $0, case let .assistant(text) = item.kind, !item.isPreamble {
                text
            } else {
                nil
            }
        }
    }
}

/// A preamble is the model's own line about the calls it is about to make,
/// journaled as an assistant message whose phase is `commentary`
/// (docs/tools.md, "Tool-run labels"). It labels one run of calls.
struct PreambleTests {
    @Test func pendingReasoningDoesNotCrossAMessageBoundary() throws {
        var log = Log()
        var starts = [Int]()
        for n in 0 ..< 4 {
            try log.think()
            starts.append(log.transcript.items.count)
            try log.apply("input", ["id": "i\(n)", "text": "continue", "mode": "queue"])
            try log.say("Read the file.", phase: "commentary", calls: ["c\(n)"])
        }
        func rows(_ blocks: [FeedBlock]) -> [[String]] {
            blocks.map { block in
                switch block {
                case let .item(item): [item.id]
                case let .work(_, run): run.items.map(\.id)
                }
            }
        }
        let all = log.transcript.blocks
        for start in starts {
            let id = log.transcript.items[start].id
            let boundary = try #require(all.firstIndex { $0.id == id })
            #expect(rows(log.transcript.blocks(from: start)) == rows(Array(all[boundary...])))
        }
        #expect(log.transcript.blocks(from: log.transcript.items.count).isEmpty)
    }

    @Test func phaseIsDecodedLeniently() throws {
        func message(_ json: String) throws -> Message? {
            let line = #"{"seq":1,"time":"","type":"message","message":\#(json)}"#
            if case let .message(m) = try JSONDecoder().decode(Event.self, from: Data(line.utf8)).payload {
                return m
            }
            return nil
        }
        #expect(try message(#"{"role":"assistant","phase":"commentary","text":"x"}"#)?.phase == "commentary")
        #expect(try message(#"{"role":"assistant","text":"x"}"#)?.phase == "")
        #expect(try message(#"{"role":"assistant","phase":7,"text":"x"}"#)?.phase == "", "malformed reads as none")
    }

    @Test func aCommentaryMessageWithCallsLabelsItsOwnRun() throws {
        var log = Log()
        try log.turn("t1")
        try log.say("  Run the pairing tests.\n", phase: "commentary", calls: ["c1", "c2"])
        #expect(log.runs.map { $0.map(\.preamble) } == [["Run the pairing tests.", "Run the pairing tests."]])
        #expect(log.runs.map { $0.map(\.intent) } == [["Run the pairing tests.", nil]], "shown once, at its start")
        #expect(log.prose.isEmpty, "the label is not also a message")
    }

    @Test func aPreambleWithoutCallsLabelsTheNextCallsAcrossReasoning() throws {
        var log = Log()
        try log.turn("t1")
        try log.say("Check which files are present.", phase: "commentary")
        // until calls follow it is an ordinary message.
        #expect(log.prose == ["Check which files are present."])
        try log.think()
        try log.say("", calls: ["c1"])
        #expect(log.runs.map { $0.map(\.preamble) } == [["Check which files are present."]])
        #expect(log.runs.map { $0.map(\.intent) } == [["Check which files are present."]])
        #expect(log.prose.isEmpty)
        guard case let .work(_, run)? = log.transcript.blocks.last else {
            Issue.record("expected a work group")
            return
        }
        #expect(run.items.map(\.id) == ["msg-2", "reasoning-3", "call-c1"])
    }

    @Test func aPreambleIsNotCarriedIntoAnotherTurn() throws {
        var log = Log()
        try log.turn("t1")
        try log.say("Check a second directory.", phase: "commentary")
        try log.end("t1")
        try log.turn("t2")
        try log.say("", calls: ["c1"])
        #expect(log.runs.map { $0.map(\.preamble) } == [[nil]])
        #expect(log.prose == ["Check a second directory."], "an unused preamble stays a message")
    }

    @Test func groupingDoesNotCarryAPreambleIntoAnotherRequest() throws {
        var log = Log()
        try log.turn("t1")
        try log.say("List the files.", phase: "commentary", calls: ["c1"])
        try log.result("c1")
        // calls of the next message, with no preamble of their own.
        try log.say("", calls: ["c2"])
        try log.result("c2")
        #expect(log.runs.map { $0.map(\.call.id) } == [["c1", "c2"]])
        #expect(log.runs.map { $0.map(\.preamble) } == [["List the files.", nil]])

        // a preamble used by one message is not left for the next.
        try log.say("Read the config.", phase: "commentary")
        try log.say("", calls: ["c3"])
        try log.say("", calls: ["c4"])
        #expect(log.runs.last?.last?.preamble == nil)
        #expect(log.runs.map { $0.map(\.call.id) } == [["c1", "c2", "c3", "c4"]])
    }

    @Test func goalHandoffKeepsOneDisclosureAcrossToolRequests() throws {
        var log = Log()
        try log.turn("t1")
        try log.say("", calls: ["get-before"], tool: "get_goal")
        try log.result("get-before")
        let firstID = log.transcript.blocks.last?.id
        try log.say("", calls: ["read"], tool: "read_file")
        try log.result("read")
        try log.say(
            "The live draft matches the accepted plan.", phase: "commentary", calls: ["update"], tool: "update_goal"
        )
        try log.result("update")
        try log.say("", calls: ["get-after"], tool: "get_goal")
        try log.result("get-after")
        try log.say("The Goal is done.", phase: "final_answer")
        try log.end("t1")

        let runs = log.transcript.blocks.compactMap { block -> WorkRun? in
            if case let .work(_, run) = block {
                return run
            }
            return nil
        }
        #expect(runs.count == 1)
        #expect(log.transcript.blocks.first?.id == firstID)
        let run = try #require(runs.first)
        #expect(run.items.map(\.id) == ["call-get-before", "call-read", "msg-6", "call-update", "call-get-after"])
        #expect(ToolSummary.describe(run.tools) == "Checked the goal 2 times, read a file, updated the goal")
        #expect(ToolDigest.key(of: run.tools, after: "The Goal is done.", scope: "s") == nil)
        #expect(log.prose == ["The Goal is done."])
    }

    @Test func queuedInputKeepsTheProgressNoteItSeparates() throws {
        var log = Log()
        try log.turn("t1")
        try log.say("", calls: ["first"])
        try log.say("Check another file.", phase: "commentary")
        try log.apply("input", ["id": "next", "text": "Next turn", "mode": "queue"])
        try log.say("", calls: ["second"])
        #expect(log.prose == ["Check another file."])
        #expect(log.runs.map { $0.map(\.call.id) } == [["first"], ["second"]])
        #expect(log.runs.last?.first?.preamble == "Check another file.")
    }

    /// An `ask` is a call too, shown as its question: the preamble that
    /// comes with it is about that question, not the calls after the answer.
    @Test func aPreambleWithAQuestionIsNotCarriedPastIt() throws {
        var log = Log()
        try log.turn("t1")
        try log.say("Ask which branch to use.", phase: "commentary", calls: ["q1"], tool: "ask")
        try log.result("q1")
        try log.say("", calls: ["c1"])
        #expect(log.runs.map { $0.map(\.preamble) } == [[nil]])
        #expect(log.prose == ["Ask which branch to use."])
    }

    @Test func aNewerPreambleOrAnyOtherMessageDropsAnUnusedOne() throws {
        var log = Log()
        try log.turn("t1")
        try log.say("First thought.", phase: "commentary")
        try log.say("A plain remark.")
        try log.say("", calls: ["c1"])
        #expect(log.runs.map { $0.map(\.preamble) } == [[nil]])
        #expect(log.prose == ["First thought.", "A plain remark."])
    }

    @Test func anInterruptedPreambleIsNotALabel() throws {
        var log = Log()
        try log.turn("t1")
        try log.say("Run the te", phase: "commentary", calls: ["c1"], interrupted: true)
        try log.say("Run the tests.", phase: "commentary", interrupted: true)
        try log.say("", calls: ["c2"])
        #expect(log.runs.flatMap { $0.map(\.preamble) } == [nil, nil])
        #expect(log.prose == ["Run the te", "Run the tests."])
    }

    @Test func anUnphasedOrBlankMessageGivesNoLabel() throws {
        var log = Log()
        try log.turn("t1")
        try log.say("I'll look around.", calls: ["c1"])
        try log.say("  \n", phase: "commentary")
        try log.say("", calls: ["c2"])
        try log.say("Done.", phase: "final_answer", calls: ["c3"])
        #expect(log.runs.flatMap { $0.map(\.preamble) } == [nil, nil, nil])
        #expect(log.prose == ["I'll look around.", "Done."])
        // without a label the runs keep their key, and so may get a phrase.
        let run = log.runs.flatMap(\.self).map { tool -> ToolItem in
            var tool = tool
            tool.result = "ok"
            tool.recorded = ToolStatus(exitCode: 0, isBackground: false)
            return tool
        }
        #expect(ToolDigest.key(of: run, after: "", scope: "s") != nil)
    }

    /// The on-device model is never asked about a run the model labelled:
    /// the run has no key, and a row with no key asks nothing.
    @Test func aLabelledRunIsNotPutIntoWords() throws {
        var log = Log()
        try log.turn("t1")
        try log.say("Run the pairing tests.", phase: "commentary", calls: ["c1", "c2", "c3"])
        for id in ["c1", "c2", "c3"] {
            try log.result(id)
        }
        let run = try #require(log.runs.first)
        #expect(run.count >= ToolDigest.least)
        #expect(ToolDigest.key(of: run, after: "Passed.", record: 9, scope: "s") == nil)
        #expect(ToolDigest(run, after: "Passed.", record: 9, scope: "s") == nil)
    }

    /// The #1936 fixture for #1430: the same three calls with the model's
    /// commentary, without it, and with it and a failed call. The label
    /// is the commentary or nothing, never put into the arguments; the
    /// arguments and the tally are the same in all three; a failure stays
    /// a failure under a label of intent; and the on-device phrase is
    /// asked for only where there is no label, so a label adds no call.
    @Test func commentaryPresentAbsentAndFailedCompare() throws {
        func run(commentary: Bool, failing: Bool) throws -> [ToolItem] {
            var log = Log()
            try log.turn("t1")
            try log.say(
                commentary ? "Run the pairing tests." : "",
                phase: commentary ? "commentary" : nil,
                calls: ["c1", "c2", "c3"]
            )
            for id in ["c1", "c2", "c3"] {
                try log.result(id, failed: failing && id == "c2")
            }
            return try #require(log.runs.first)
        }
        let labeled = try run(commentary: true, failing: false)
        let bare = try run(commentary: false, failing: false)
        let failed = try run(commentary: true, failing: true)

        #expect(labeled.first?.intent == "Run the pairing tests.")
        #expect(bare.allSatisfy { $0.preamble == nil && $0.intent == nil })
        #expect(failed.first?.intent == "Run the pairing tests.")
        for tools in [labeled, bare, failed] {
            #expect(tools.map(\.call.arguments) == bare.map(\.call.arguments))
            #expect(tools.allSatisfy { $0.call.arguments["summary"] == nil })
            #expect(ToolSummary.describe(tools) == "Ran 3 commands")
        }
        #expect(failed.map(\.failed) == [false, true, false])
        #expect(ToolDigest(labeled, after: "Done.", record: 9, scope: "s") == nil)
        #expect(ToolDigest(failed, after: "Done.", record: 9, scope: "s") == nil)
        #expect(ToolDigest(bare, after: "Done.", record: 9, scope: "s") != nil)
    }

    @Test func aLabelKeepsTheRealOutcomes() throws {
        var log = Log()
        try log.turn("t1")
        try log.say("Run the pairing tests.", phase: "commentary", calls: ["c1", "c2"])
        try log.result("c1", failed: true)
        try log.result("c2")
        let run = try #require(log.runs.first)
        #expect(run.map(\.failed) == [true, false])
        #expect(run.map(\.result) == ["ok", "ok"])
        #expect(ToolSummary.describe(run) == "Ran 2 commands", "the tally is the calls, whatever the label")
    }

    /// The turn's answer, and an input's reply, are what it said at the
    /// end, not the line it wrote before its calls.
    @Test func aLabelIsNotTheTurnsAnswer() throws {
        var log = Log()
        try log.turn("t1")
        try log.say("Run the tests.", phase: "commentary")
        try log.say("", calls: ["c1"])
        try log.result("c1")
        try log.end("t1")
        guard case let .turnEnd(summary)? = log.transcript.items.last?.kind else {
            Issue.record("no turn end")
            return
        }
        #expect(summary.answer == nil)
    }

    @Test func sharedWorkGroupingKeepsPollsAndPlanWithTheirNotes() throws {
        let url = fixtures.appendingPathComponent("grouping/work-group-parity.jsonl")
        let text = try String(contentsOf: url, encoding: .utf8)
        var transcript = Transcript()
        for line in text.split(separator: "\n") {
            try transcript.apply(JSONDecoder().decode(Event.self, from: Data(line.utf8)))
        }
        let runs = transcript.blocks.compactMap { block -> WorkRun? in
            if case let .work(_, run) = block {
                return run
            }
            return nil
        }
        let run = try #require(runs.first)
        #expect(runs.count == 1)
        #expect(run.tools.map(\.call.id) == ["start", "poll", "plan", "read"])
        #expect(run.tools.map(\.intent) == [
            "I’ll start the build.",
            "I’ll check the result.",
            "I’ll mark the check complete.",
            "I’ll inspect the build log.",
        ])
        #expect(run.items.map(\.id) == [
            "msg-5",
            "call-start",
            "msg-7",
            "call-poll",
            "msg-10",
            "call-plan",
            "msg-12",
            "call-read",
        ])
        #expect(transcript.blocks.contains { block in
            if case let .item(item) = block,
               case let .assistant(text) = item.kind
            {
                return text == "The build passed."
            }
            return false
        })
    }

    /// The fixture of the server's replay test: the first preamble labels
    /// the calls after it, the second has no calls before the turn ends
    /// and labels nothing in the next turn.
    @Test func theServersFixtureLabelsAsTheServerTestDoes() throws {
        let url = fixtures.deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("ev-server/src/stream/tests/tool-preambles.jsonl")
        let text = try String(contentsOf: url, encoding: .utf8)
        var t = Transcript()
        for line in text.split(separator: "\n") {
            try t.apply(JSONDecoder().decode(Event.self, from: Data(line.utf8)))
        }
        let labels = t.blocks.flatMap { block -> [String?] in
            if case let .work(_, run) = block {
                run.tools.map(\.preamble)
            } else {
                []
            }
        }
        #expect(labels == ["Check which files are present in the directory.", nil])
    }
}
