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
    var seen = 0
    for name in names {
        for item in try fold(name).items {
            guard case let .tool(tool) = item.kind, let result = tool.result else { continue }
            #expect(agrees(result), "\(name): \(result.prefix(200))")
            seen += 1
        }
    }
    #expect(seen > 10)
}

/// A line reads a shell result's fields and passes its output by: 100
/// calls of 64 KiB each opened at once were 6 MiB to decode for a hundred
/// one-line rows. The output is decoded for the row that shows it.
@Test func aLineDoesNotReadAResultsOutput() throws {
    let output = String(repeating: #"line \"quoted\" \\ with {json: [true]}\n"#, count: 1700)
    #expect(output.utf8.count > 64 << 10)
    let journal = #"{"exit_code":3,"id":"sh1","output":"\#(output)","running":false}"#
    let written = #"{"id":"sh1","running":true,"exit_code":null,"output":"\#(output)"}"#
    for (result, exit, background) in [(journal, 3 as Int?, false), (written, nil, true)] {
        let (status, examined) = ToolStatus.skim(result)
        #expect(status.exitCode == exit)
        #expect(status.isBackground == background)
        #expect(examined < 128)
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
