@testable import AssistantKit
import Foundation
import Testing

private extension SampleChapter {
    func update(_ seq: Int, status: String, text: String, child: String? = nil) -> String {
        let change = #"{"action":"update","child":"\#(child ?? worker)","status":"\#(status)","text":\#(text)}"#
        return #"{"seq":\#(seq),"type":"delegation","delegation":\#(change)}"#
    }
}

@Test func `show only the report accepted for this worker during replay`() throws {
    let s = SampleChapter()
    var journal = try s.journal()
    let orphan = newID()
    let records = [
        s.start,
        s.update(2, status: "done", text: #""orphan""#, child: orphan),
        s.delegation(seq: 3, task: "Run tests"),
        s.update(4, status: "unreachable", text: #""Connection failed""#),
        s.update(5, status: "done", text: #""All tests passed.\nNext: lint.""#),
        s.update(6, status: "error", text: #""late error""#),
        s.live,
    ]
    let replay = try journal.receive(lineage: s.log, bytes: s.line(records.joined(separator: "\n")))
    let view = try #require(replay)
    #expect(view.children.first?.revision == 5)
    #expect(view.reports == [s.worker: "All tests passed.\nNext: lint."])
    #expect(view.rows.isEmpty)
    #expect(journal.reconnect() == 6)
    let tail = [s.update(6, status: "done", text: #""duplicate""#), s.live]
    let next = try journal.receive(lineage: s.log, bytes: s.line(tail.joined(separator: "\n")))
    #expect(next?.reports == view.reports)
    var fresh = try s.journal()
    let lineage = newID()
    let clean = [s.start, s.delegation(seq: 2, task: "Other"), s.live.replacingOccurrences(of: s.log, with: lineage)]
    let reset = try fresh.receive(lineage: lineage, bytes: s.line(clean.joined(separator: "\n")))
    #expect(reset?.reports.isEmpty == true)
}

@Test(arguments: [#""""#, "null", "42"])
func `an update without usable text clears a previous connection error`(_ text: String) throws {
    let s = SampleChapter()
    var journal = try s.journal()
    let records = [
        s.start, s.delegation(seq: 2, task: "Build"),
        s.update(3, status: "unreachable", text: #""Transport failed""#), s.live,
    ]
    let before = try journal.receive(lineage: s.log, bytes: s.line(records.joined(separator: "\n")))
    #expect(before?.reports[s.worker] == "Transport failed")
    let bytes = s.line(s.update(4, status: "running", text: text))
    let result = try journal.receive(lineage: s.log, bytes: bytes)
    let after = try #require(result)
    #expect(after.children.first?.status == "running")
    #expect(after.reports[s.worker] == nil)
}
