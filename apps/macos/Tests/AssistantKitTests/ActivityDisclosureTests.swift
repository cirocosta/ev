import AppKit
@testable import AssistantKit
@testable import EvAssistant
import Testing

private let records = [
    #"{"seq":2,"type":"thinking","thinking":{"text":"PRIVATE_STEP"}}"#,
    #"{"seq":3,"type":"reasoning","reasoning":{"text":"Public summary","content":"PRIVATE_CONTENT"}}"#,
    #"{"seq":4,"type":"reasoning","reasoning":{"duration_ms":4000,"raw":"PRIVATE_RAW"}}"#,
    #"{"seq":5,"type":"message","message":{"role":"assistant","phase":"commentary","text":"Public intent"}}"#,
    #"{"seq":6,"type":"message","message":{"role":"assistant","tool_calls":["# +
        #"{"id":"a","name":"shell","arguments":{"command":"echo PRIVATE_COMMAND"}},"# +
        #"{"id":"b","name":"PRIVATE_NAME","arguments":{"key":"PRIVATE_ARGUMENT"}},"# +
        #"{"id":"c","name":"browser","arguments":{"url":"https://example.org/PRIVATE_URL"}},"# +
        #"{"id":"d","name":"Read","arguments":{"file_path":"/PRIVATE_PATH/PRIVATE_FILE.md"}},"# +
        #"{"id":"e","name":"Bash","arguments":{"command":"git status PRIVATE_TOKEN"}}],"# +
        #""replay":{"items":[{"text":"PRIVATE_REPLAY"}]}}}"#,
    #"{"seq":7,"type":"message","message":{"role":"tool","tool_call_id":"a","text":"PRIVATE_RESULT"}}"#,
    // An old approval without a matching call stores a free-form effect.
    #"{"seq":8,"type":"approval","approval":{"id":"ap","call_id":"f","tool":"shell","effect":"PRIVATE_EFFECT"}}"#,
    #"{"seq":9,"type":"decision","decision":{"approval":"ap","approved":false,"reason":"PRIVATE_REASON"}}"#,
    #"{"seq":10,"type":"message","message":{"role":"tool","tool_call_id":"f","failed":true,"# +
        #""text":"PRIVATE_REFUSAL","facts":{"shell":{"id":"PRIVATE_FACT","exit_code":42}}}}"#,
]

@Test func `activity labels contain only public intent and summary or fixed tool descriptions`() throws {
    let s = SampleChapter()
    var journal = try s.journal()
    let data = s.line(([s.start] + records + [s.live]).joined(separator: "\n"))
    let view = try #require(try journal.receive(lineage: s.log, bytes: data))
    let run = try #require(view.rows.first?.run)
    #expect(run.lines.map(\.title).contains("Public summary"))
    #expect(run.lines.map(\.title).contains("Public intent"))
    #expect(run.lines.last?.note == "Denied")
    #expect(!run.title.contains("PRIVATE"))
    for line in run.lines {
        #expect(![line.title, line.subject, line.note, line.symbol].joined().contains("PRIVATE"))
    }
    #expect(run.lines.dropLast().suffix(2).map(\.symbol) == ["doc.text", "terminal"])
}

@MainActor @Test func `expanded activity and Copy keep private fields out of labels`() throws {
    let s = SampleChapter()
    var journal = try s.journal()
    let data = s.line(([s.start] + records + [s.live]).joined(separator: "\n"))
    let view = try #require(try journal.receive(lineage: s.log, bytes: data))
    let row = try #require(view.rows.first)
    let run = try #require(row.run)
    var outline = ActivityOutline()
    #expect(outline.toggle(row.id, section: nil, rows: view.rows) == 0)
    #expect(outline.position(1) == run.lines.count + 1)
    let board = NSPasteboard.withUniqueName()
    defer { board.releaseGlobally() }
    var visible: [String] = []
    for i in 1 ..< outline.position(1) {
        let line = try #require(outline.locate(i).line)
        line.copy(to: board)
        let words = try #require(board.string(forType: .string))
        #expect(words == line.words)
        visible += [words, line.note]
    }
    #expect(visible.contains("Public summary"))
    #expect(visible.contains("Public intent"))
    #expect(visible.contains("Denied"))
    #expect(!visible.contains { $0.contains("PRIVATE") })
}
