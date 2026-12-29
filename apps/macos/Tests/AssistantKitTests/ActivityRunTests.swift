@testable import AssistantKit
import Foundation
import Testing

struct ActivityRunTests {
    let s = SampleChapter()
    let turn = #"{"seq":2,"type":"turn.start","turn_start":{"id":"t"}}"#
    let note = #"{"seq":3,"type":"message","message":{"role":"assistant","phase":"commentary","text":"Check."}}"#
    let wait = #"{"seq":4,"type":"reasoning","reasoning":{"text":"Look at tests.","duration_ms":3800}}"#
    let calls = #"{"id":"a","name":"read_file","arguments":{"path":"main.swift"}},{"id":"b","name":"shell"}"#
    var tools: String {
        #"{"seq":5,"type":"message","message":{"role":"assistant","tool_calls":[\#(calls)]}}"#
    }

    private func fold(_ lines: String..., in journal: inout Journal) throws -> Conversation {
        let data = s.line(lines.joined(separator: "\n"))
        return try #require(try journal.receive(lineage: s.log, bytes: data))
    }

    @Test func `a late preamble keeps the thinking disclosure key and each call appears once`() throws {
        var journal = try s.journal()
        let before = try fold(s.start, turn, note, wait, s.live, in: &journal)
        #expect(before.rows.count == 2)
        let linked = try fold(tools, in: &journal)
        #expect(linked.rows.count == 1)
        #expect(linked.rows.first?.id == before.rows.last?.id)
        let group = try #require(linked.rows.first?.run)
        #expect(group.title == "2 calls, reasoning")
        #expect(group.lines.map(\.title) == ["Check.", "Look at tests.", "Reading", "Running"])
        #expect(group.lines.map(\.parent) == [nil, "msg-3", "msg-3", "msg-3"])
        #expect(group.lines[0].calls == 2)
        #expect(group.lines[1].note == "First output in 4s")
        #expect(group.lines[2].subject == "a Swift file")
        #expect(group.lines[3].subject == "a command")
        let result = #"{"seq":6,"type":"message","message":{"role":"tool","tool_call_id":"a","text":"private"}}"#
        let shell = #""role":"tool","tool_call_id":"b","text":"ok","facts":{"shell":{"exit_code":1}}"#
        let exit = #"{"seq":7,"type":"message","message":{\#(shell)}}"#
        let next = try fold(result, exit, in: &journal)
        let updated = try #require(next.rows.first?.run)
        #expect(updated.title == "Read a file, 1 other call, reasoning")
        #expect(updated.lines.map(\.id) == group.lines.map(\.id))
        #expect(updated.failures == 1)
        #expect(updated.lines[0].failed)
        #expect(updated.lines.last?.note == "Exit 1")
        #expect(updated.lines[2].title == "Read")
        #expect(!updated.unfinished)
    }

    @Test func `queued input divides runs and abandoned calls stop running when the turn ends`() throws {
        var journal = try s.journal()
        let input = #"{"seq":6,"type":"input","input":{"id":"i","mode":"queue","text":"continue"}}"#
        let call = #""role":"assistant","tool_calls":[{"id":"c","name":"edit_file"}]"#
        let next = #"{"seq":7,"type":"message","message":{\#(call)}}"#
        let first = try fold(s.start, turn, note, wait, tools, input, next, s.live, in: &journal)
        #expect(first.rows.count == 3)
        #expect(first.rows.compactMap(\.run).map(\.unfinished) == [true, true])
        let skip = #""role":"tool","tool_call_id":"c","text":"no","skipped":true"#
        let result = #"{"seq":8,"type":"message","message":{\#(skip)}}"#
        let second = try fold(result, in: &journal)
        #expect(second.unchangedRows(from: first) == 2)
        #expect(second.rows.last?.run?.lines.first?.note == "Skipped")
        let end = #"{"seq":9,"type":"turn.end","turn_end":{"id":"t","status":"done"}}"#
        let ended = try fold(end, in: &journal)
        #expect(ended.rows.map(\.id) == first.rows.map(\.id))
        #expect(ended.rows.first?.run?.lines.last?.note == "No result")
        #expect(ended.rows.compactMap(\.run).allSatisfy { !$0.unfinished })
        var replay = try s.journal()
        let same = try fold(s.start, turn, note, wait, tools, input, next, result, end, s.live, in: &replay)
        #expect(same.rows.compactMap(\.run).map(\.lines) == ended.rows.compactMap(\.run).map(\.lines))
    }

    @Test func `a public summary and timing survive but a short heading is filtered`() throws {
        var journal = try s.journal()
        let heading = #"{"seq":3,"type":"reasoning","reasoning":{"text":"**One**","duration_ms":500}}"#
        let delay = #"{"seq":5,"type":"reasoning","reasoning":{"duration_ms":5000}}"#
        let view = try fold(s.start, turn, heading, wait, delay, s.live, in: &journal)
        #expect(view.rows.count == 1)
        let group = try #require(view.rows.first?.run)
        #expect(group.lines.map(\.title) == ["Look at tests.", "Reasoning"])
        #expect(group.lines.last?.note == "First output in 5s")
    }
}
