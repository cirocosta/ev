@testable import EvKit
import Foundation
import Testing

private func read(_ id: String, running: Bool = false) throws -> ToolItem {
    let json = #"{"id":"\#(id)","name":"read_file","arguments":{"path":"/w/\#(id).swift"}}"#
    var tool = try ToolItem(call: JSONDecoder().decode(ToolCall.self, from: Data(json.utf8)))
    tool.result = running ? nil : "ok"
    return tool
}

/// One row, keyed by its first call, shows runs of different keys over
/// its life: A to C settle and get a phrase, D waits for approval in a
/// block of its own, then joins the run. The phrase of A to C is not one
/// of A to D: the row is back to its tally, in text and for VoiceOver,
/// which read the same value, until the new run has a phrase (#1313).
@Test func aPhraseIsOfTheRunItWasMadeFor() throws {
    let settled = try ["a", "b", "c"].map { try read($0) }
    let first = try #require(ToolDigest.key(of: settled, after: "", record: 0))
    let kept = RunPhrase(key: first, text: "Read the first files")
    #expect(kept.text(of: first) == "Read the first files")

    // d runs: the row has no key, and no phrase.
    let running = try settled + [read("d", running: true)]
    #expect(ToolDigest.key(of: running, after: "", record: 0) == nil)
    #expect(kept.text(of: nil) == nil)
    // d settled and the agent's account follows: another run, same row.
    let grown = try settled + [read("d")]
    let second = try #require(ToolDigest.key(of: grown, after: "Found it.", record: 9))
    #expect(second != first)
    #expect(kept.text(of: second) == nil)
    #expect(RunPhrase(key: second, text: "Found the page").text(of: second) == "Found the page")
}

/// The words that follow a run are part of what its phrase is made from:
/// a run followed by another record of the journal, as after a reset or
/// a resume, is another run to the cache. The record's number stands for
/// its words; they are never hashed.
@Test func theKeyNamesTheRecordThatFollowsTheRun() throws {
    let run = try ["a", "b", "c"].map { try read($0) }
    let said = ToolDigest.key(of: run, after: "Found it.", record: 7)
    #expect(said == ToolDigest.key(of: run, after: "Found it.", record: 7))
    #expect(said != ToolDigest.key(of: run, after: "Found it.", record: 12))
    #expect(said != ToolDigest.key(of: run, after: "", record: 0))
    #expect(ToolDigest.key(of: run, after: nil, record: 0) == nil)
    #expect(try #require(ToolDigest(run, after: "Found it.", record: 7)).key == said)
}

/// The phrases on disk say which revision of the prompt and of the check
/// made them. A file from before, flat or of an older revision, holds
/// nothing: its phrases would stand in for ones the model now makes from
/// more. A file of this revision is read whole, so nothing is asked again.
@Test func phrasesOnDiskAreOfThisRevision() throws {
    let phrases = ["a-c-3": "Read the first files"]
    // what the app wrote before phrases had a revision.
    let flat = try JSONEncoder().encode(phrases)
    #expect(PhraseFile.phrases(in: flat).isEmpty)
    let old = try #require(PhraseFile.data(phrases, revision: PhraseFile.revision - 1))
    #expect(PhraseFile.phrases(in: old).isEmpty)
    let current = try #require(PhraseFile.data(phrases))
    #expect(PhraseFile.phrases(in: current) == phrases)
    #expect(PhraseFile.phrases(in: Data("not json".utf8)).isEmpty)
}
