@testable import ev
import EvKit
import Foundation
import Testing

/// A history built record by record, with the feed's lines kept across
/// records beside the lines made anew: the two must always agree.
private struct Told {
    var transcript = Transcript()
    var kept = FeedProjection()
    var seq = 0
    var checked = 0

    static func show(_ lines: [FeedLine]) -> [String] {
        lines.map { line in
            // what the line shows, not only which line it is: a kept line
            // with stale content has the right id.
            let content = switch line.content {
            case let .work(run, after, record):
                "work \(run.items.map(\.id)) \(run.tools.map { "\($0.call.id):\($0.result ?? "-")" })"
                    + " after=\(after ?? "nil")@\(record)"
            case let .item(item): "item \(item.kind)"
            case let .prose(block): "prose \(block)"
            case let .imageText(parts): "images \(parts)"
            case let .text(text): "text \(String(text.characters))"
            }
            let marks = "\(line.stamp ?? "-")|\(line.endsTurn ?? "-")|\(line.answer?.id ?? "-")"
            return "\(line.id)|\(line.gap)|\(marks)|\(content)"
        }
    }

    mutating func apply(_ body: String) throws {
        seq += 1
        let time = String(format: "2026-11-22T%02d:%02d:%02dZ", seq / 3600 % 24, seq / 60 % 60, seq % 60)
        let line = #"{"seq":\#(seq),"time":"\#(time)",\#(body)}"#
        let change = try transcript.apply(JSONDecoder().decode(Event.self, from: Data(line.utf8)))
        guard change.contains(.rows) else { return }
        kept.update(transcript, touched: transcript.touched)
        let (a, b) = (Self.show(kept.lines), Self.show(FeedLine.lines(of: transcript.blocks)))
        if a != b {
            let at = zip(a, b).enumerated().first { $0.element.0 != $0.element.1 }?.offset ?? min(a.count, b.count)
            let (was, should) = (at < a.count ? a[at] : "(none)", at < b.count ? b[at] : "(none)")
            Issue.record("record \(seq): \(a.count) kept, \(b.count) anew; at \(at): \(was) vs \(should)")
        }
        checked += 1
    }

    mutating func input(_ n: Int) throws {
        try apply(#""type":"input","input":{"id":"i\#(n)","text":"message \#(n)","mode":"queue"}"#)
    }

    mutating func call(_ id: String) throws {
        let c = #"{"id":"\#(id)","name":"read_file","arguments":{"path":"/a/\#(id).swift"}}"#
        try apply(#""type":"message","message":{"role":"assistant","text":"","tool_calls":[\#(c)]}"#)
    }

    mutating func result(_ id: String) throws {
        try apply(#""type":"message","message":{"role":"tool","tool_call_id":"\#(id)","text":"ok"}"#)
    }

    mutating func say(_ text: String) throws {
        try apply(#""type":"message","message":{"role":"assistant","text":"\#(text)"}"#)
    }

    /// A `commentary` message, with the calls `ids` or none.
    mutating func preamble(_ text: String, calls ids: [String] = []) throws {
        let calls = ids.map { #"{"id":"\#($0)","name":"read_file","arguments":{"path":"/a/\#($0).swift"}}"# }
        let list = calls.joined(separator: ",")
        let body = #""role":"assistant","phase":"commentary","text":"\#(text)","tool_calls":[\#(list)]"#
        try apply(#""type":"message","message":{\#(body)}"#)
    }
}

/// The lines kept from event to event are the lines made anew, after
/// every event of a history with all that reaches back: tool results
/// that edit a row, messages queued while a turn runs, a turn's end that
/// marks output before those messages, turns with no output at all.
@Test
func keptLinesAreTheLinesMadeAnew() throws {
    var told = Told()
    for turn in 0 ..< 12 {
        try told.input(turn * 10)
        try told.apply(#""type":"turn.start","turn_start":{"id":"t\#(turn)"}"#)
        if turn % 4 != 3 {
            // calls whose results arrive later and out of order.
            try told.call("c\(turn)a")
            try told.call("c\(turn)b")
            try told.call("c\(turn)c")
            try told.result("c\(turn)b")
            try told.result("c\(turn)a")
            try told.say("Answer \(turn) with **words**.\\n\\n- one\\n- two")
            try told.result("c\(turn)c")
        }
        // messages queued while the turn still runs, then its end.
        if turn % 2 == 0 {
            try told.input(turn * 10 + 1)
            try told.input(turn * 10 + 2)
        }
        let status = turn % 5 == 4 ? "interrupted" : "done"
        try told.apply(#""type":"turn.end","turn_end":{"id":"t\#(turn)","status":"\#(status)"}"#)
    }
    #expect(told.checked > 80)
    // and from nothing, as after a replay.
    var fresh = FeedProjection()
    fresh.update(told.transcript, touched: nil)
    #expect(Told.show(fresh.lines) == Told.show(FeedLine.lines(of: told.transcript.blocks)))
}

/// A result can change a run before several kept boundaries. Removing
/// the last item can put the first change just past the new end.
@Test
func regroupingStartsBeforeTheEarliestChangedItem() throws {
    var told = Told()
    for n in 0 ..< 8 {
        try told.input(n)
        try told.call("c\(n)")
        try told.say("Answer \(n)")
    }
    try told.result("c4")
    try told.result("c0")
    try told.preamble("One more file.")
    try told.apply(#""type":"reasoning","reasoning":{"turn":"t","duration_ms":5000}"#)
    try told.input(8)
    try told.call("late")
    try told.apply(#""type":"voice","voice":{"action":"start"}"#)
    try told.apply(#""type":"voice","voice":{"action":"end"}"#)
    #expect(told.transcript.touched == told.transcript.items.count)
    try told.apply(#""type":"voice","voice":{"action":"utterance","role":"user","text":"run it"}"#)
    try told.apply(#""type":"input","input":{"id":"v","mode":"steer","voice":{"human":"run it"}}"#)
    #expect(told.kept.lines.last?.isMessage == true)
}

/// Every part of a table is laid out as the whole table is: three short
/// rows are not a grid above a fourth, long one's records, and the
/// columns of a later part are as wide as the first's.
@Test
func thePartsOfATableShareOnePlan() throws {
    let plans = { (rows: [String]) throws -> [TablePlan] in
        var told = Told()
        try told.say((["| Name | Port |", "|---|---|"] + rows).joined(separator: "\\n"))
        return FeedLine.lines(of: told.transcript.blocks).compactMap { line in
            guard case let .prose(.table(_, _, _, plan)) = line.content else { return nil }
            return plan
        }
    }
    let short = ["| xps | 7448 |", "| studio | 7449 |", "| mini | 7450 |"]
    let mixed = try plans(short + ["| air | \(String(repeating: "x", count: 60)) |"])
    #expect(mixed.count == 2)
    #expect(mixed.allSatisfy { !$0.isGrid })
    let grid = try plans(short + ["| a much longer name | 1 |"])
    #expect(grid.count == 2)
    #expect(grid.allSatisfy { $0.isGrid && $0.weights == [20, 6] })
}

/// A preamble that labels its run after the fact, once calls follow it,
/// leaves the kept lines as the lines made anew: hiding it is a change of
/// the current turn, which the remake reaches.
@Test
func keptLinesFollowPreamblesThatBecomeLabels() throws {
    var told = Told()
    for turn in 0 ..< 6 {
        try told.input(turn)
        try told.apply(#""type":"turn.start","turn_start":{"id":"t\#(turn)"}"#)
        try told.preamble("Read the first file \(turn).")
        try told.apply(#""type":"reasoning","reasoning":{"turn":"t\#(turn)","duration_ms":5000}"#)
        try told.call("c\(turn)a")
        try told.result("c\(turn)a")
        try told.preamble("Read two more \(turn).", calls: ["c\(turn)b", "c\(turn)c"])
        try told.result("c\(turn)b")
        try told.result("c\(turn)c")
        // a preamble no call follows: it stays a message.
        if turn % 2 == 0 {
            try told.preamble("Nothing more to read \(turn).")
        }
        try told.apply(#""type":"turn.end","turn_end":{"id":"t\#(turn)","status":"done"}"#)
    }
    #expect(told.checked > 50)
    let lines = FeedLine.lines(of: told.transcript.blocks)
    let runs = lines.compactMap { line -> [String?]? in
        if case let .work(run, _, _) = line.content {
            run.tools.map(\.preamble)
        } else {
            nil
        }
    }
    #expect(runs.count == 6)
    #expect(runs.allSatisfy { $0.allSatisfy { $0 != nil } })
}

@Test
func keptActivitySurvivesCommentaryAndAnOldApproval() throws {
    var told = Told()
    try told.input(1)
    try told.apply(#""type":"turn.start","turn_start":{"id":"t"}"#)
    try told.call("first")
    let group = try #require(told.kept.lines.last?.id)
    try told.result("first")
    try told.preamble("Read the next file.")
    try told.apply(#""type":"reasoning","reasoning":{"turn":"t","duration_ms":5000}"#)
    try told.call("second")
    try told.apply(#""type":"approval","approval":{"id":"ap","call_id":"second","tool":"read_file","effect":"Read"}"#)
    #expect(told.kept.lines.contains { $0.id == group })
    #expect(told.kept.lines.last?.id == group, "the call stays in its run")
    try told.apply(#""type":"decision","decision":{"approval":"ap","approved":true}"#)
    try told.result("second")
    try told.call("third")
    try told.result("third")
    try told.say("Done.")

    let lines = told.kept.lines.filter {
        if case .work = $0.content {
            return true
        }
        return false
    }
    #expect(lines.map(\.id) == [group])
    guard case let .work(run, _, _)? = lines.first?.content else {
        Issue.record("expected one work group")
        return
    }
    #expect(run.items.map(\.id) == ["call-first", "msg-5", "reasoning-6", "call-second", "call-third"])
}
