@testable import ev
import EvKit
import Foundation
import Testing

/// A start's first message is kept on disk by session address and id
/// alone (#1691). A start whose machine was paired again before or while
/// that write happens leaves no record behind: a later recovery under the
/// new pairing must not offer the old prompt, and the draft stays. The
/// same pairing throughout keeps it, for recovery as before.
@MainActor
struct StartReceiptTests {
    private let a = URL(string: "http://a.test:7448")!
    private let directory = FileManager.default.temporaryDirectory.appending(path: "receipts-\(UUID().uuidString)")

    private var old: Endpoint {
        Endpoint(baseURL: a, token: "old")
    }

    private var new: Endpoint {
        Endpoint(baseURL: a, token: "new")
    }

    private var ref: SessionRef {
        SessionRef(server: a, id: "s1")
    }

    private func sent(on pairing: Endpoint) -> Attempt {
        var attempt = Attempt(machine: a, id: "s1", place: .ownFolder)
        attempt.pairing = pairing
        return attempt
    }

    /// `pairings` answers each call for the machine's pairing in turn: the
    /// check before the write, then the one after its hop to the store.
    @Test(arguments: [[1, 1], [0, 1]])
    func aReplacedPairingLeavesNoRecoverablePrompt(at pairings: [Int]) async {
        let store = FirstInputs(directory: directory)
        var answers = pairings.map { $0 == 0 ? old : new }
        let kept = await StartPairing.keep("fix the race", for: ref, after: sent(on: old), in: store) {
            answers.isEmpty ? new : answers.removeFirst()
        }
        #expect(kept == nil, "the start kept its prompt under the new pairing, so the draft would go")
        #expect(await store.pending(ref) == nil, "a record of the old prompt is left for recovery to offer")
    }

    @Test func pairingChangeDoesNotDeleteAnAlreadyKeptUncertainInput() async throws {
        let store = FirstInputs(directory: directory)
        let attempt = sent(on: old)
        let original = FirstInput(id: attempt.firstInput, text: "uncertain")
        try await store.keep(original, for: ref, pairing: old.pairing)
        var answers = [old, new]
        let result = await StartPairing.keep("uncertain", for: ref, after: attempt, in: store) {
            answers.removeFirst()
        }
        #expect(result == nil)
        #expect(await store.pending(ref, pairing: old.pairing)?.input == original)
    }

    @Test func theSamePairingKeepsItForRecovery() async throws {
        let store = FirstInputs(directory: directory)
        let kept = try #require(await StartPairing.keep("fix the race", for: ref, after: sent(on: old), in: store) {
            old
        })
        #expect(kept.kept)
        #expect(await store.pending(ref)?.input == FirstInput(id: kept.id, text: "fix the race"))
    }
}
