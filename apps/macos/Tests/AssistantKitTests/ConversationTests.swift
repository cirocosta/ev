@testable import AssistantKit
import EvKit
import Foundation
import Testing

struct SampleChapter {
    let domain = DaemonInfo.Owner(server: newID(), account: newID())
    let id = newID()
    let life = newID()
    let log = newID()
    let worker = newID()

    var identity: String {
        #""id":"\#(id)","incarnation":"\#(life)","assistant":{"chapter":3}"#
    }

    func chapter() throws -> Chapter {
        try JSONDecoder().decode(Chapter.self, from: Data("{\(identity),\"status\":\"idle\"}".utf8))
    }

    func journal() throws -> Journal {
        try Journal(domain: domain, chapter: chapter())
    }

    var start: String {
        #"{"seq":1,"type":"session","session":{\#(identity)}}"#
    }

    var live: String {
        #"{"type":"live","live":{"lineage":"\#(log)","text":""}}"#
    }

    func delegation(seq: Int, task: String) -> String {
        let start = #"{"action":"start","child":"\#(worker)","call":"c","machine":"","task":"\#(task)"}"#
        return #"{"seq":\#(seq),"type":"delegation","delegation":\#(start)}"#
    }

    func line(_ raw: String) -> Data {
        Data((raw + "\n").utf8)
    }
}

@Test func `replay waits for live even with one byte at a time`() throws {
    let sample = SampleChapter()
    var journal = try sample.journal()
    let input = #"{"seq":2,"type":"input","input":{"id":"i","mode":"queue","text":"café"}}"#
    let unknown = #"{"seq":3,"type":"future"}"#
    for byte in sample.line([sample.start, input, unknown].joined(separator: "\n")) {
        let result = try journal.receive(lineage: sample.log, bytes: Data([byte]))
        #expect(result == nil)
    }
    let received = try journal.receive(lineage: sample.log, bytes: sample.line(sample.live))
    let view = try #require(received)
    #expect(view.cursor == 3)
    #expect(view.waiting == 1)
    guard case let .user(row) = view.rows.first?.item.kind else {
        Issue.record("missing input")
        return
    }
    #expect(row.input.text == "café")
}

@Test func `reconnect keeps only applied records and resets transient text`() throws {
    let sample = SampleChapter()
    var journal = try sample.journal()
    let text = #"{"type":"text","text":{"turn":"a","offset":0,"delta":"hi"}}"#
    let partial = [sample.start, sample.live, text, #"{"seq":2"#].joined(separator: "\n")
    let first = try journal.receive(lineage: sample.log, bytes: Data(partial.utf8))
    #expect(first?.cursor == 1)
    #expect(first?.reply?.blocks == [.paragraph("hi")])
    #expect(journal.reconnect() == 1)
    let retry = sample.line([sample.start, sample.live].joined(separator: "\n"))
    let next = try journal.receive(lineage: sample.log, bytes: retry)
    #expect(next?.cursor == 1)
    #expect(next?.reply == nil)
    #expect(throws: StreamEnd.self) {
        _ = try journal.receive(lineage: sample.log, bytes: sample.line(sample.start))
    }
}

@Test func `a growing answer keeps settled paragraphs across redraws and resets on reconnect`() throws {
    let s = SampleChapter()
    var journal = try s.journal()
    let start = s.line([s.start, s.live].joined(separator: "\n"))
    _ = try journal.receive(lineage: s.log, bytes: start)
    let text = #"{"type":"text","text":{"turn":"a","offset":0,"delta":"Hi.\n\nTwo.\n\n~~~\na\n\n"}}"#
    let first = try #require(try journal.receive(lineage: s.log, bytes: s.line(text)))
    #expect(first.parts == 3)
    let more = #"{"type":"text","text":{"turn":"a","offset":18,"delta":"b\n~~~\n\nEnd."}}"#
    let later = try #require(try journal.receive(lineage: s.log, bytes: s.line(more)))
    #expect(later.unchangedRows(from: first) == 2)
    #expect(later.reply?.blocks == MarkdownBlock.parse("Hi.\n\nTwo.\n\n~~~\na\n\nb\n~~~\n\nEnd."))
    #expect(later.parts == 4)
    #expect(journal.reconnect() == 1)
    let live = #"{"type":"live","live":{"lineage":"\#(s.log)","text":"New.\n\nLine."}}"#
    let changed = try #require(try journal.receive(lineage: s.log, bytes: s.line(live)))
    #expect(changed.reply?.blocks == [.paragraph("New."), .paragraph("Line.")])
    #expect(changed.unchangedRows(from: later) == 0)
    let message = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"New.\n\nLine."}}"#
    let saved = try #require(try journal.receive(lineage: s.log, bytes: s.line(message)))
    #expect(saved.reply == nil)
    #expect(saved.rows.compactMap(\.block) == changed.reply?.blocks)
}

@Test func `reject a changed identity even on the same socket`() throws {
    let sample = SampleChapter()
    let other = newID()
    for wrong in [
        sample.start.replacingOccurrences(of: sample.id, with: other),
        sample.start.replacingOccurrences(of: sample.life, with: other),
        sample.start.replacingOccurrences(of: #""chapter":3"#, with: #""chapter":3,"owner":"\#(other)""#),
    ] {
        var journal = try sample.journal()
        #expect(throws: DaemonError.self) {
            _ = try journal.receive(lineage: sample.log, bytes: sample.line(wrong))
        }
        #expect(journal.cursor == 0)
    }
}

@Test func `a long answer has stable scroll targets for its paragraphs`() throws {
    let sample = SampleChapter()
    var journal = try sample.journal()
    let paragraphs = (1 ... 180).map { "Row \($0)." }
    let text = paragraphs.joined(separator: "\n\n")
    let data = try JSONEncoder().encode(text)
    let encoded = try #require(String(data: data, encoding: .utf8))
    let messages = sample.line([
        sample.start,
        #"{"seq":2,"type":"message","message":{"role":"assistant","text":\#(encoded)}}"#,
        sample.live,
    ].joined(separator: "\n"))
    let first = try #require(try journal.receive(lineage: sample.log, bytes: messages))
    #expect(first.rows.count == paragraphs.count)
    #expect(Set(first.rows.map(\.id)).count == paragraphs.count)
    #expect(first.rows.compactMap(\.block) == paragraphs.map(MarkdownBlock.paragraph))
    #expect(first.rows.filter(\.first).map(\.id) == first.rows.prefix(1).map(\.id))
    #expect(first.rows.filter(\.last).map(\.id) == first.rows.suffix(1).map(\.id))
    let next = sample.line(#"{"seq":3,"type":"message","message":{"role":"assistant","text":"Row 1."}}"#)
    let later = try #require(try journal.receive(lineage: sample.log, bytes: next))
    #expect(later.rows.dropLast().map(\.id) == first.rows.map(\.id))
    #expect(Set(later.rows.map(\.id)).count == paragraphs.count + 1)
    #expect(later.unchangedRows(from: first) == 180)
}

@Test func `a tool preamble folds its paragraphs with the call and keeps earlier replies`() throws {
    let s = SampleChapter()
    var journal = try s.journal()
    let messages = s.line([
        s.start,
        #"{"seq":2,"type":"message","message":{"role":"assistant","text":"Result."}}"#,
        #"{"seq":3,"type":"message","message":{"role":"assistant","phase":"commentary","text":"Plan.\n\nCheck."}}"#,
        s.live,
    ].joined(separator: "\n"))
    let before = try #require(try journal.receive(lineage: s.log, bytes: messages))
    #expect(before.rows.count == 3)
    let call = #""tool_calls":[{"id":"c","name":"shell","arguments":{"command":"ls"}}]"#
    let tool = s.line(#"{"seq":4,"type":"message","message":{"role":"assistant",\#(call)}}"#)
    let after = try #require(try journal.receive(lineage: s.log, bytes: tool))
    #expect(after.rows.count == 2)
    #expect(after.rows.first === before.rows.first)
    #expect(after.rows.first?.block == .paragraph("Result."))
    #expect(after.unchangedRows(from: before) == 1)
}

@Test func `delivery of a queued input keeps later paragraph identities`() throws {
    let s = SampleChapter()
    var journal = try s.journal()
    let events = s.line([
        s.start,
        #"{"seq":2,"type":"input","input":{"id":"i","text":"continue","mode":"queue"}}"#,
        #"{"seq":3,"type":"message","message":{"role":"assistant","text":"Ready.\n\nDone."}}"#,
        s.live,
    ].joined(separator: "\n"))
    let pending = try #require(try journal.receive(lineage: s.log, bytes: events))
    #expect(pending.waiting == 1)
    #expect(pending.rows.count == 3)
    let user = s.line(#"{"seq":4,"type":"message","message":{"role":"user","input":"i","text":"continue"}}"#)
    let delivered = try #require(try journal.receive(lineage: s.log, bytes: user))
    #expect(delivered.waiting == 0)
    #expect(delivered.rows.map(\.id) == pending.rows.map(\.id))
    #expect(delivered.rows.compactMap(\.block) == [.paragraph("Ready."), .paragraph("Done.")])
    #expect(delivered.unchangedRows(from: pending) == 0)
}

@Test func `a skipped frame can change an earlier bubble without changing its ID`() throws {
    let s = SampleChapter()
    var journal = try s.journal()
    let events = s.line([
        s.start,
        #"{"seq":2,"type":"message","message":{"role":"assistant","text":"Start."}}"#,
        #"{"seq":3,"type":"input","input":{"id":"i","text":"next","mode":"queue"}}"#,
        s.live,
    ].joined(separator: "\n"))
    let first = try #require(try journal.receive(lineage: s.log, bytes: events))
    let user = s.line(#"{"seq":4,"type":"message","message":{"role":"user","input":"i","text":"next"}}"#)
    let middle = try #require(try journal.receive(lineage: s.log, bytes: user))
    let delta = s.line(#"{"type":"text","text":{"turn":"b","offset":0,"delta":"working"}}"#)
    let latest = try #require(try journal.receive(lineage: s.log, bytes: delta))
    #expect(latest.rows.map(\.id) == first.rows.map(\.id))
    #expect(latest.unchangedRows(from: first) == 1)
    #expect(latest.unchangedRows(from: middle) == 2)

    var replay = try s.journal()
    let fresh = try #require(try replay.receive(lineage: s.log, bytes: events))
    #expect(fresh.unchangedRows(from: first) == 0)
}

@Test func `journal mismatch and gaps cannot be folded`() throws {
    let sample = SampleChapter()
    var journal = try sample.journal()
    _ = try journal.receive(lineage: sample.log, bytes: sample.line(sample.start))
    #expect(throws: StreamEnd.self) {
        _ = try journal.receive(lineage: newID(), bytes: sample.line(sample.live))
    }
    #expect(throws: StreamEnd.self) {
        _ = try journal.receive(lineage: sample.log, bytes: sample.line(#"{"seq":3,"type":"future"}"#))
    }
    #expect(throws: StreamEnd.self) {
        _ = try journal.receive(lineage: sample.log, bytes: sample.line(#"{"type":"live","live":{"lineage":"other"}}"#))
    }
    #expect(journal.cursor == 1)
}

@Test func `an earlier input and a worker change in one batch`() throws {
    let s = SampleChapter()
    var journal = try s.journal()
    let replay = s.line([
        s.start,
        #"{"seq":2,"type":"input","input":{"id":"i","text":"check this","mode":"queue"}}"#,
        #"{"seq":3,"type":"turn.start","turn_start":{"id":"i"}}"#,
        s.live,
    ].joined(separator: "\n"))
    let pending = try journal.receive(lineage: s.log, bytes: replay)
    #expect(pending?.waiting == 1)
    let messages = s.line([
        #"{"seq":4,"type":"message","message":{"role":"user","input":"i","text":"check this"}}"#,
        s.delegation(seq: 5, task: "test"),
        #"{"seq":6,"type":"message","message":{"role":"assistant","text":"**Done**"}}"#,
    ].joined(separator: "\n"))
    let received = try journal.receive(lineage: s.log, bytes: messages)
    let view = try #require(received)
    #expect(view.rows.count == 2)
    #expect(view.waiting == 0)
    #expect(view.children.map(\.id) == [s.worker])
    #expect(view.rows.last?.block == .paragraph("**Done**"))
    guard case let .user(item) = view.rows.first?.item.kind else {
        Issue.record("missing user")
        return
    }
    #expect(item.messageSeq == 4)
    let close = s.line(#"{"type":"close","seq":7}"#)
    #expect(try journal.receive(lineage: s.log, bytes: close)?.closed == true)
}

@Test func `a completed plan step and a delegated task finish independently`() throws {
    let s = SampleChapter()
    var journal = try s.journal()
    let plan = #"{"steps":[{"text":"Check","status":"in_progress"},{"text":"Write","status":"pending"}]}"#
    let call = #"{"id":"p","name":"plan","arguments":\#(plan)}"#
    let received = try journal.receive(lineage: s.log, bytes: s.line([
        s.start,
        #"{"seq":2,"type":"turn.start","turn_start":{"id":"t"}}"#,
        #"{"seq":3,"type":"message","message":{"role":"assistant","tool_calls":[\#(call)]}}"#,
        #"{"seq":4,"type":"message","message":{"role":"tool","tool_call_id":"p","text":"Recorded"}}"#,
        s.delegation(seq: 5, task: "Run"),
        s.live,
    ].joined(separator: "\n")))
    #expect(received?.checklist?.current?.text == "Check")
    let end = s.line(#"{"seq":6,"type":"turn.end","turn_end":{"id":"t","status":"done"}}"#)
    let ended = try journal.receive(lineage: s.log, bytes: end)
    #expect(ended?.checklist?.steps.map(\.status) == [.done, .pending])
    #expect(ended?.children.first?.finished == false)
    #expect(ended?.hasUnfinishedChildren == true)
    let update = s
        .line(#"{"seq":7,"type":"delegation","delegation":{"action":"update","child":"\#(s.worker)","status":"done"}}"#)
    let later = try journal.receive(lineage: s.log, bytes: update)
    #expect(later?.children.first?.finished == true)
    #expect(later?.hasUnfinishedChildren == false)
    #expect(later?.checklist == ended?.checklist)
}
