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

/// A file of this revision answers, and the model is asked nothing.
@Test @MainActor
func phrasesOfThisPromptAreNotMadeAgain() async throws {
    let file = scratch()
    defer { try? FileManager.default.removeItem(at: file) }
    try #require(PhraseFile.data(["a": "Read the first files"])).write(to: file)
    let engine = Counting()
    let phrases = ToolSummaries(engine: engine, file: file)
    #expect(await phrases.phrase(for: run) == "Read the first files")
    #expect(await engine.asked == 0)
}
