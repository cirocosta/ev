@testable import EvKit
import Foundation
import Testing

/// What the server recorded of every call of the recorded sessions says
/// what the whole decode of its result does.
@Test func theStatusOfEveryRecordedResultIsWhatItsDecodeSays() throws {
    let names = try FileManager.default.contentsOfDirectory(atPath: fixtures.path).filter { $0.hasSuffix(".jsonl") }
    var (seen, recorded) = (0, 0)
    for name in names {
        for item in try fold(name).items {
            guard case let .tool(tool) = item.kind, let result = tool.result else { continue }
            seen += 1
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

    // a record without facts says nothing of how it went.
    let bare = try folded("", text: other)
    #expect(bare.recorded == nil)
    #expect(ToolPresentation(bare).status == .unknown)
    // facts of another kind are not a shell's.
    let edit = try folded(#","facts":{"edit":{"path":"a.swift"}}"#, text: other)
    #expect(edit.recorded == nil)
}

/// A line does not read a shell result: 100 calls of 64 KiB each opened
/// at once were 6 MiB to decode for a hundred one-line rows. The output
/// is decoded for the row that shows it.
@Test func aLineDoesNotReadAResultsOutput() throws {
    let journal = #"{"exit_code":3,"id":"sh1","output":"\#(large)","running":false}"#
    let call = try JSONDecoder().decode(
        ToolCall.self, from: Data(#"{"id":"c","name":"shell","arguments":{"command":"make"}}"#.utf8)
    )
    var tool = ToolItem(call: call)
    tool.result = journal
    let shown = ToolPresentation(tool)
    #expect(shown.verb == "Requested command", "the status is the recorded facts, not the result")
    #expect(shown.status == .unknown)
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
