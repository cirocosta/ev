@testable import ev
import EvKit
import Foundation
import Testing

/// An engine that answers at once, and counts what it was asked.
private actor Counting: PhraseEngine {
    nonisolated let ready = true
    private(set) var asked = 0

    func phrase(for _: ToolDigest) async -> String? {
        asked += 1
        return "Read last.swift again"
    }
}

private let run = ToolDigest(key: "a", lines: ["Read first.swift", "Read last.swift", "Read files.swift"])

private func scratch() -> URL {
    FileManager.default.temporaryDirectory.appending(path: "phrases-\(UUID().uuidString).json")
}

/// A file written before phrases had a revision does not answer for a
/// run: the model is asked, under the prompt of now (#1313).
@Test @MainActor
func phrasesOfAnOlderPromptAreMadeAgain() async throws {
    let file = scratch()
    defer { try? FileManager.default.removeItem(at: file) }
    try JSONEncoder().encode(["a": "Read the first files"]).write(to: file)
    let engine = Counting()
    let phrases = ToolSummaries(engine: engine, file: file)
    #expect(await phrases.phrase(for: run) == "Read last.swift again")
    #expect(await engine.asked == 1)
}

/// A file of this revision answers, and the model is asked nothing. A
/// row's body sees the phrase only once the run's prompt was checked.
@Test @MainActor
func phrasesOfThisPromptAreNotMadeAgain() async throws {
    let file = scratch()
    defer { try? FileManager.default.removeItem(at: file) }
    let kept = PhraseFile.Entry(text: "Read the first files", prompt: run.fingerprint)
    try #require(PhraseFile.data(["a": kept])).write(to: file)
    let engine = Counting()
    let phrases = ToolSummaries(engine: engine, file: file)
    await phrases.loaded()
    #expect(phrases.holds("a") && phrases.phrase(of: "a") == nil)
    #expect(await phrases.phrase(for: run) == "Read the first files")
    #expect(phrases.phrase(of: "a") == "Read the first files")
    #expect(await engine.asked == 0)
}

/// A fork's run has its source's call ids, and other results: the two
/// keys differ by session, so neither shows the other's phrase, whichever
/// is opened first. A log that started over under the same session can
/// hold the same key for another prompt: the kept phrase is not of it,
/// goes, and the model is asked for this run's (#1422).
@Test @MainActor
func aPhraseAnswersOnlyForItsSessionAndPrompt() async {
    let lines = ["Read first.swift", "Read last.swift", "Read files.swift"]
    let failed = lines.map { $0 + " (failed)" }
    for forkFirst in [false, true] {
        let engine = Counting()
        let phrases = ToolSummaries(engine: engine)
        let origin = ToolDigest(key: "http://a#s1 alpha-gamma-3", lines: lines)
        let fork = ToolDigest(key: "http://a#s2 alpha-gamma-3", lines: failed)
        for digest in forkFirst ? [fork, origin] : [origin, fork] {
            #expect(await phrases.phrase(for: digest) != nil)
        }
        #expect(await engine.asked == 2, "fork first: \(forkFirst)")
        #expect(phrases.phrase(of: origin.key) != nil && phrases.phrase(of: fork.key) != nil)

        // s1's log starts over: its key now names a failed run.
        phrases.startedOver("http://a#s1")
        #expect(phrases.phrase(of: origin.key) == nil && phrases.phrase(of: fork.key) != nil)
        let replaced = ToolDigest(key: origin.key, lines: failed)
        #expect(phrases.kept(replaced) == nil && !phrases.holds(origin.key))
        #expect(await phrases.phrase(for: replaced) != nil)
        #expect(await engine.asked == 3)
    }
}
