@testable import AssistantKit
import EvKit
import Foundation
import Testing

@Test func `model settings follow the journal without rebuilding messages`() throws {
    let sample = SampleChapter()
    var journal = try sample.journal()
    let initial = #"{"model":"first","effort":"low"}"#
    let replay = sample.line([
        #"{"seq":1,"type":"session","session":{\#(sample.identity),"settings":\#(initial)}}"#,
        #"{"seq":2,"type":"input","input":{"id":"i","mode":"queue","text":"Hello"}}"#,
        #"{"seq":3,"type":"settings","settings":{"effort":"high"}}"#,
        sample.live,
    ].joined(separator: "\n"))
    let loaded = try journal.receive(lineage: sample.log, bytes: replay)
    let first = try #require(loaded)
    #expect(first.settings.choice == ModelChoice(provider: "codex", model: "first"))
    #expect(first.settings.effort == "high")
    let move = sample.line(#"{"seq":4,"type":"settings","settings":{"provider":"second","model":"new","effort":""}}"#)
    let changed = try journal.receive(lineage: sample.log, bytes: move)
    let next = try #require(changed)
    #expect(next.settings.choice == ModelChoice(provider: "second", model: "new"))
    #expect(next.settings.effort == "high")
    #expect(next.rows.count == 1)
    #expect(next.unchangedRows(from: first) == 1)
    #expect(journal.reconnect() == 4)
    let resume = sample.line([
        #"{"seq":5,"type":"settings","settings":{"model":"newer"}}"#,
        sample.live,
    ].joined(separator: "\n"))
    let resumed = try journal.receive(lineage: sample.log, bytes: resume)
    let latest = try #require(resumed)
    #expect(latest.settings.choice == ModelChoice(provider: "second", model: "newer"))
    #expect(latest.settings.effort == "high")
}
