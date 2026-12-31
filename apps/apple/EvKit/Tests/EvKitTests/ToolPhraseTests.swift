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
/// its life: A to C settle and get a phrase, then D joins the run. The phrase of A to C is not one
/// of A to D: the row is back to its tally, in text and for VoiceOver,
/// which read the same value, until the new run has a phrase (#1313).
@Test func aPhraseIsOfTheRunItWasMadeFor() throws {
    let settled = try ["a", "b", "c"].map { try read($0) }
    let first = try #require(ToolDigest.key(of: settled, after: "", record: 0, scope: "s"))
    let kept = RunPhrase(key: first, text: "Read the first files")
    #expect(kept.text(of: first) == "Read the first files")

    // d runs: the row has no key, and no phrase.
    let running = try settled + [read("d", running: true)]
    #expect(ToolDigest.key(of: running, after: "", record: 0, scope: "s") == nil)
    #expect(kept.text(of: nil) == nil)
    // d settled and the agent's account follows: another run, same row.
    let grown = try settled + [read("d")]
    let second = try #require(ToolDigest.key(of: grown, after: "Found it.", record: 9, scope: "s"))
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
    let said = ToolDigest.key(of: run, after: "Found it.", record: 7, scope: "s")
    #expect(said == ToolDigest.key(of: run, after: "Found it.", record: 7, scope: "s"))
    #expect(said != ToolDigest.key(of: run, after: "Found it.", record: 12, scope: "s"))
    #expect(said != ToolDigest.key(of: run, after: "", record: 0, scope: "s"))
    #expect(ToolDigest.key(of: run, after: nil, record: 0, scope: "s") == nil)
    #expect(try #require(ToolDigest(run, after: "Found it.", record: 7, scope: "s")).key == said)
}

/// The phrases on disk say which revision of the prompt and of the check
/// made them. A file from before, flat or of an older revision, holds
/// nothing: its phrases would stand in for ones the model now makes from
/// more. A file of this revision is read whole, so nothing is asked again.
@Test func phrasesOnDiskAreOfThisRevision() throws {
    let phrases = ["s a-c-3": PhraseFile.Entry(text: "Read the first files", prompt: "1f")]
    // what the app wrote before phrases had a revision, and at revision 2.
    let flat = try JSONEncoder().encode(["a-c-3": "Read the first files"])
    #expect(PhraseFile.phrases(in: flat).isEmpty)
    let two = try JSONSerialization.data(withJSONObject: ["revision": 2, "phrases": ["a-c-3": "Read the files"]])
    #expect(PhraseFile.phrases(in: two).isEmpty)
    let old = try #require(PhraseFile.data(phrases, revision: PhraseFile.revision - 1))
    #expect(PhraseFile.phrases(in: old).isEmpty)
    let current = try #require(PhraseFile.data(phrases))
    #expect(PhraseFile.phrases(in: current) == phrases)
    #expect(PhraseFile.phrases(in: Data("not json".utf8)).isEmpty)
}

/// A fork copies call IDs, not the source session's phrase.
@Test func aForkDoesNotShareItsSourcesPhrase() throws {
    let run = try ["alpha", "beta", "gamma"].map { try read($0) }
    let origin = try #require(ToolDigest(run, after: "", scope: "http://a:7448/#s1"))
    let fork = try #require(ToolDigest(run, after: "", scope: "http://a:7448/#s2"))
    #expect(origin.key != fork.key)
    #expect(origin.fingerprint == fork.fingerprint)
    // A changed prompt on a reset may keep the key, but not the fingerprint.
    let reset = try #require(ToolDigest(run, after: "Found the files.", scope: "http://a:7448/#s1"))
    #expect(reset.key == origin.key)
    #expect(reset.fingerprint != origin.fingerprint)
    #expect(ToolDigest.fingerprint("") == "cbf29ce484222325")
    #expect(ToolDigest.fingerprint("a") == "af63dc4c8601ec8c")
}

struct ToolPhraseOutcomeTests {
    @Test(arguments: ["shell", "experiment"])
    func aFailedOrUnresolvedRunCannotReuseAFalseSuccess(name: String) throws {
        let extra = name == "experiment" ? #","hypothesis":"pair works","expected":"tests pass""# : ""
        let json = #"{"id":"check","name":"\#(name)","arguments":{"command":"cargo test pair"\#(extra)}}"#
        var check = try ToolItem(call: JSONDecoder().decode(ToolCall.self, from: Data(json.utf8)))
        check.result = "{}"
        check.recorded = ToolStatus(exitCode: 0, isBackground: false)
        let reads = try (0 ..< 12).map { try read("file\($0)") }
        // The command is in the middle: the digest's line cap drops it.
        func tools(_ check: ToolItem) -> [ToolItem] {
            Array(reads.prefix(6)) + [check] + Array(reads.suffix(6))
        }
        let good = try #require(ToolDigest(tools(check), after: "", scope: "s"))
        #expect(good.lines.count == ToolDigest.most)
        #expect(!good.lines.contains { $0.contains("cargo") })
        let stale = RunPhrase(key: good.key, text: "Fixed the failing pair tests")
        for status in [
            ToolStatus(exitCode: 101, isBackground: false),
            ToolStatus(exitCode: nil, isBackground: true),
            .unknown,
        ] {
            check.recorded = status
            let key = ToolDigest.key(of: tools(check), after: "", scope: "s")
            #expect(key == nil)
            #expect(stale.text(of: key) == nil)
            #expect(ToolDigest(tools(check), after: "", scope: "s") == nil)
        }
        check.recorded = ToolStatus(exitCode: 0, isBackground: false)
        check.failed = true
        #expect(ToolDigest.key(of: tools(check), after: "", scope: "s") == nil)
        check.failed = false
        check.interrupted = true
        #expect(ToolDigest.key(of: tools(check), after: "", scope: "s") == nil)
    }

    @Test func aDeniedOrSkippedCallKeepsTheTally() throws {
        var tools = try ["first", "second", "third"].map { try read($0) }
        tools[1].approval = "ap"
        #expect(ToolDigest.key(of: tools, after: "", scope: "s") == nil, "never decided")
        tools[1].approved = false
        #expect(ToolDigest.key(of: tools, after: "", scope: "s") == nil)
        tools[1].approved = true
        #expect(ToolDigest.key(of: tools, after: "", scope: "s") != nil)
        tools[1].skipped = true
        #expect(ToolDigest.key(of: tools, after: "", scope: "s") == nil)
    }
}

/// The phrase file on disk; the first write is held until the test lets
/// it go, as a slow disk or a busy device may hold it.
private final class Disk: @unchecked Sendable {
    let file = FileManager.default.temporaryDirectory.appending(path: "phrases-\(UUID().uuidString).json")
    private let lock = NSLock()
    private var calls = 0
    private var done = 0
    private var held: CheckedContinuation<Void, Never>?

    func write(_ phrases: [String: PhraseFile.Entry]) async {
        let first = lock.withLock {
            calls += 1
            return calls == 1
        }
        if first {
            await withCheckedContinuation { gate in lock.withLock { held = gate } }
        }
        try? PhraseFile.data(phrases)?.write(to: file, options: .atomic)
        lock.withLock { done += 1 }
    }

    var holding: Bool {
        lock.withLock { held != nil }
    }

    var idle: Bool {
        lock.withLock { done == calls }
    }

    func release() {
        lock.withLock { held }?.resume()
    }

    var kept: [String: PhraseFile.Entry] {
        (try? Data(contentsOf: file)).map { PhraseFile.phrases(in: $0) } ?? [:]
    }
}

/// Snapshot A is being written and held there; A and B is committed
/// meanwhile. Once A's write lets go, the file holds both: the newer
/// snapshot is never overwritten by the older one (#1422).
@MainActor
@Test func theNewestPhrasesAreTheLastWritten() async throws {
    let disk = Disk()
    defer { try? FileManager.default.removeItem(at: disk.file) }
    let writer = PhraseFile.Writer(write: disk.write)
    let a = ["a": PhraseFile.Entry(text: "Read the first files", prompt: "1")]
    let both = a.merging(["b": PhraseFile.Entry(text: "Fixed the pairing test", prompt: "2")]) { $1 }
    writer.commit(a)
    while !disk.holding {
        await Task.yield()
    }
    writer.commit(both)
    // time for a second writer, were there one, to finish first.
    try await Task.sleep(for: .milliseconds(50))
    disk.release()
    await writer.written()
    while !disk.idle {
        await Task.yield()
    }
    #expect(disk.kept == both)
}
