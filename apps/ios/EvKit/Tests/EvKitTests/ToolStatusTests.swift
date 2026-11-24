@testable import EvKit
import Foundation
import Testing

/// What a call's line says of its result is what the whole decode says.
private func agrees(_ result: String?) -> Bool {
    let (status, outcome) = (ToolStatus(result), ToolOutcome(result))
    return status.exitCode == outcome.exitCode && status.isBackground == outcome.isBackground
}

@Test func theStatusOfAResultIsWhatItsDecodeSays() {
    let results: [String?] = [
        nil, "", "plain", "{not json", "{", "{}", "[1,2]",
        // as the journal keeps a shell result, its keys sorted.
        #"{"exit_code":2,"id":"sh1","output":"boom","running":false}"#,
        #"{"exit_code":null,"id":"sh5","output":"","running":true}"#,
        #"{"exit_code":null,"id":"sh5","running":true}"#,
        // as the shell tool writes one.
        #"{"id":"sh1","running":false,"exit_code":0,"output":"ok","truncated":true}"#,
        #"{"id":"sh1","running":true,"exit_code":null,"output":"","background":"sleep"}"#,
        // output that reads like the fields around it.
        #"{"exit_code":1,"id":"sh1","output":"\"running\":true}","running":false}"#,
        #"{"exit_code":1,"id":"sh1","output":"a \\\" , \"exit_code\":7, \\","running":false}"#,
        #"{"id":"x","output":"{\"exit_code\":9,\"running\":true}"}"#,
        // nested values before the fields, and space between them.
        #"{"data":{"exit_code":9,"running":true,"list":["]","}"]},"exit_code":3,"running":true}"#,
        #"{ "exit_code" : 4 , "id" : "x" , "running" : true }"#,
        #"{"exit_code":0,"name":"x"}"#,
        #"{"exit_code":"1","running":"true"}"#,
        #"{"exit_code":-1,"running":false}"#,
        #"{"nested":{"running":true}}"#,
        #"{"text":"{\"running\":true}"}"#,
    ]
    for result in results {
        #expect(agrees(result), "\(result ?? "nil")")
    }
    #expect(ToolStatus(#"{"exit_code":2,"id":"sh1","output":"boom","running":false}"#).exitCode == 2)
    #expect(ToolStatus(#"{"exit_code":null,"id":"sh5","output":"","running":true}"#).isBackground)
}

/// Every result of the recorded sessions, as the feed's rows hold them.
@Test func theStatusOfEveryRecordedResultIsWhatItsDecodeSays() throws {
    let names = try FileManager.default.contentsOfDirectory(atPath: fixtures.path).filter { $0.hasSuffix(".jsonl") }
    var (seen, recorded) = (0, 0)
    for name in names {
        for item in try fold(name).items {
            guard case let .tool(tool) = item.kind, let result = tool.result else { continue }
            #expect(agrees(result), "\(name): \(result.prefix(200))")
            seen += 1
            // and what the server recorded of the call says the same,
            // where the result is the shell's observation: a fixture
            // written by hand has facts beside a result of plain words.
            guard let facts = tool.recorded, result.hasPrefix("{") else { continue }
            let outcome = ToolOutcome(result)
            #expect(facts.exitCode == outcome.exitCode, "\(name): \(result.prefix(200))")
            #expect(facts.isBackground == outcome.isBackground, "\(name): \(result.prefix(200))")
            recorded += 1
        }
    }
    #expect(seen > 10)
    #expect(recorded > 10)
}

private let large = String(repeating: #"line \"quoted\" \\ with {json: [true]}\n"#, count: 1700)

/// A line reads a bounded part of a result, whatever its shape: the shapes
/// the shell tool writes now put a field after `running`, which had every
/// line walk the whole output (99% of 3.8 MB for a hundred rows).
@Test func aLineReadsABoundedPartOfAnyResult() {
    #expect(large.utf8.count > 64 << 10)
    let (exited, went) = (ToolStatus(exitCode: 3, isBackground: false), ToolStatus(exitCode: nil, isBackground: true))
    let shapes: [(String, ToolStatus)] = [
        // no `running` at all.
        (#"{"exit_code":3,"id":"sh1","output":"\#(large)"}"#, exited),
        // the output first.
        (#"{"output":"\#(large)","exit_code":3,"id":"sh1","running":false}"#, exited),
        (#"{"output":"\#(large)","id":"sh1","running":true,"exit_code":null}"#, went),
        // as the shell tool writes one now: a field sorts after `running`.
        (
            #"{"exit_code":null,"id":"sh1","output":"\#(large)","running":true,"#
                + #""suggested":{"action":"poll","id":"sh1","yield_ms":10000}}"#,
            went
        ),
        (#"{"exit_code":3,"id":"sh1","output":"\#(large)","running":false,"truncated":true}"#, exited),
        (#"{"id":"sh1","running":false,"exit_code":3,"output":"\#(large)","truncated":true}"#, exited),
        // a field of an object inside is not the result's.
        (#"{"exit_code":3,"id":"sh1","output":"\#(large)","suggested":{"x":[1],"running":true}}"#, exited),
        // the output ends like a field, and is still output.
        (#"{"exit_code":3,"id":"sh1","output":"\#(large),\"running\":true}"}"#, exited),
        (#"{"exit_code":null,"id":"sh1","output":"\#(large)\\","running":true}"#, went),
    ]
    for (result, expected) in shapes {
        let (status, examined) = ToolStatus.skim(result)
        #expect(examined <= ToolStatus.limit, "\(examined) of \(result.utf8.count)")
        #expect(status == expected, "\(result.suffix(80))")
        #expect(agrees(result), "\(result.suffix(80))")
    }
    // a field out of reach of both ends is not looked for: the line says
    // less, and the row that opens decodes the whole.
    let buried = #"{"output":"\#(large)","exit_code":3,"running":true,"more":"\#(large)"}"#
    let (status, examined) = ToolStatus.skim(buried)
    #expect(examined <= ToolStatus.limit)
    #expect(status == ToolStatus(nil))
    #expect(ToolOutcome(buried).exitCode == 3)
}

/// In whatever order a result has its fields, and wherever its long
/// values are, a line reads a bounded part of it and says nothing the
/// whole decode does not: at most it says less.
@Test func aLineNeverSaysWhatTheResultDoesNot() {
    let filler = String(large.prefix(3000))
    let fields = [
        #""exit_code":7"#, #""running":true"#, #""output":"\#(filler)""#,
        #""suggested":{"running":false,"exit_code":1,"list":["}",{"a":"]"}]}"#, #""more":"\#(filler)\\""#,
    ]
    func orders(_ rest: [String]) -> [[String]] {
        rest.count < 2 ? [rest] : rest.indices.flatMap { i in
            orders(Array(rest[..<i] + rest[(i + 1)...])).map { [rest[i]] + $0 }
        }
    }
    var (whole, less) = (0, 0)
    for order in orders(fields) {
        let result = "{" + order.joined(separator: ",") + "}"
        let (status, examined) = ToolStatus.skim(result)
        #expect(examined <= ToolStatus.limit)
        #expect(status.exitCode == nil || status.exitCode == 7, "\(order.map { $0.prefix(12) })")
        whole += status == ToolStatus(exitCode: 7, isBackground: true) ? 1 : 0
        less += status == ToolStatus(nil) ? 1 : 0
    }
    // both kinds are met: fields at the ends, and fields between long values.
    #expect(whole > 0 && less > 0 && whole + less < 120)
}

/// What the server recorded of a shell call is the line's status, and
/// the result is not read for it at all.
@Test func aLineTakesItsStatusFromTheRecordedFacts() throws {
    func folded(_ facts: String, text: String) throws -> ToolItem {
        let lines = [
            #""type":"message","message":{"role":"assistant","tool_calls":["#
                + #"{"id":"c","name":"shell","arguments":{"command":"make"}}]}"#,
            #""type":"message","message":{"role":"tool","tool_call_id":"c","text":\#(text)\#(facts)}"#,
        ]
        var t = Transcript()
        for (i, line) in lines.enumerated() {
            let json = #"{"seq":\#(i + 1),"time":"2026-11-23T10:00:00Z",\#(line)}"#
            try t.apply(JSONDecoder().decode(Event.self, from: Data(json.utf8)))
        }
        guard case let .tool(tool)? = t.items.last?.kind else { throw CancellationError() }
        return tool
    }
    // a result that says otherwise shows the facts are what is read.
    let other = #""{\"exit_code\":0,\"id\":\"sh1\",\"output\":\"\",\"running\":false}""#
    let failed = try folded(#","facts":{"shell":{"id":"sh1","exit_code":101,"duration_ms":5}}"#, text: other)
    #expect(failed.recorded == ToolStatus(exitCode: 101, isBackground: false))
    #expect(ToolPresentation(failed).status.exitCode == 101)
    #expect(failed.status.exitCode == 101 && !failed.isBackground)

    let running = try folded(#","facts":{"shell":{"id":"sh1","background":true,"exit_code":null}}"#, text: other)
    #expect(ToolPresentation(running).verb == "Started")
    #expect(running.isBackground && running.status.exitCode == nil)

    // an older record has no facts: its result is read, within the bound.
    let old = try folded("", text: other)
    #expect(old.recorded == nil)
    #expect(ToolPresentation(old).status.exitCode == 0)
    // facts of another kind are not a shell's.
    let edit = try folded(#","facts":{"edit":{"path":"a.swift"}}"#, text: other)
    #expect(edit.recorded == nil)
}

/// A line reads a shell result's fields and passes its output by: 100
/// calls of 64 KiB each opened at once were 6 MiB to decode for a hundred
/// one-line rows. The output is decoded for the row that shows it.
@Test func aLineDoesNotReadAResultsOutput() throws {
    let output = large
    let journal = #"{"exit_code":3,"id":"sh1","output":"\#(output)","running":false}"#
    let written = #"{"id":"sh1","running":true,"exit_code":null,"output":"\#(output)"}"#
    for (result, exit, background) in [(journal, 3 as Int?, false), (written, nil, true)] {
        let (status, examined) = ToolStatus.skim(result)
        #expect(status.exitCode == exit)
        #expect(status.isBackground == background)
        #expect(examined <= ToolStatus.limit)
        #expect(agrees(result))
    }

    let call = try JSONDecoder().decode(
        ToolCall.self, from: Data(#"{"id":"c","name":"shell","arguments":{"command":"make"}}"#.utf8)
    )
    var tool = ToolItem(call: call)
    tool.result = journal
    let shown = ToolPresentation(tool)
    #expect(shown.verb == "Ran")
    #expect(shown.status.exitCode == 3)
    // the whole of it is there for the row that opens.
    #expect(ToolOutcome.plainOutput(journal) == nil)
    #expect(ToolOutcome.plainOutput("plain") == "plain")
    #expect(ToolOutcome(journal).output?.utf8.count == 1700 * 36)
}

/// A call's line names the first line of what it acted on, and reads no
/// further: a shell command can be a script of 35 KiB, and a run that
/// opens makes a line for each of its calls.
@Test func aHeadlineReadsOnlyItsFirstLine() throws {
    let script = "echo hello\n" + String(repeating: "printf '%s\\n' \"a line of the script\"\n", count: 900)
    let (line, examined) = ToolPresentation.firstLine(of: script)
    #expect(line == "echo hello")
    #expect(examined <= "echo hello\n".count, "\(examined) of \(script.count)")
    // leading line ends are skipped, and counted.
    let late = ToolPresentation.firstLine(of: "\n\n\nls -la\n" + script)
    #expect(late.line == "ls -la")
    #expect(late.examined <= 3 + "ls -la\n".count)
    // nothing but line ends, or nothing: no subject.
    for empty in ["", "\n", "\n\n\n"] {
        #expect(ToolPresentation.firstLine(of: empty).line.isEmpty)
    }
    // a line end of Windows is one character and not "\n", as `split` had it.
    #expect(ToolPresentation.firstLine(of: "a\r\nb\nc").line == "a\r\nb")

    let shell = { (command: String) throws -> ToolItem in
        let arguments = try #require(String(bytes: JSONEncoder().encode(["command": command]), encoding: .utf8))
        let json = #"{"id":"c1","name":"shell","arguments":"# + arguments + "}"
        return try ToolItem(call: JSONDecoder().decode(ToolCall.self, from: Data(json.utf8)))
    }
    var tool = try shell(script)
    tool.result = "ok"
    #expect(ToolPresentation.headline(tool) == "Ran echo hello")
    #expect(ToolPresentation(tool).subject == "echo hello")
    // all line ends: the verb alone.
    tool = try shell("\n\n")
    #expect(ToolPresentation.headline(tool) == "Running")
    #expect(ToolPresentation(tool).subject.isEmpty)
}
