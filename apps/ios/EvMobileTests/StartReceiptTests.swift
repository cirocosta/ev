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

    private func photoAttempt() -> Attempt {
        var attempt = sent(on: old)
        attempt.settings = StartSettings(provider: "codex", model: "fixture", effort: "low")
        attempt.prompt = Draft(text: "fix the race", revision: 0)
        let photo = Composer.Photo(bytes: Data([1, 2, 3]), mime: "image/png")
        attempt.photos = [StartPhoto(photo: photo)]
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

    @Test func pairingChangeRollsBackOnlyTheNewInputAndKeepsThePendingStart() async throws {
        let starts = PendingStarts(directory: directory.appending(path: "starts"))
        let store = FirstInputs(directory: directory.appending(path: "firsts"), starts: starts)
        let attempt = photoAttempt()
        let pending = try #require(PendingStart(attempt))
        try await starts.save(pending)
        var answers = [old, new]
        let result = await StartPairing.keep(
            "fix the race", photos: attempt.photos.map(\.staged), for: ref,
            after: attempt, incarnation: "life", in: store
        ) { answers.removeFirst() }
        #expect(result == nil)
        #expect(await store.pending(ref, pairing: old.pairing) == nil)
        #expect(await starts.all() == [pending])
    }

    @Test func aCorruptInputCannotRetireTheIntactPendingStart() async throws {
        let starts = PendingStarts(directory: directory.appending(path: "starts"))
        let root = directory.appending(path: "firsts")
        let store = FirstInputs(directory: root, starts: starts)
        let attempt = photoAttempt()
        let pending = try #require(PendingStart(attempt))
        try await starts.save(pending)
        let result = try #require(await StartPairing.keep(
            "fix the race", photos: attempt.photos.map(\.staged), for: ref,
            after: attempt, incarnation: "life", in: store, current: { old }
        ))
        let ticket = try #require(result.ticket)
        let files = FirstInputFiles(directory: root)
        let record = try #require(files.read(ref))
        let set = try #require(record.photoSet)
        let payload = files.manifest(ref).deletingPathExtension().appendingPathExtension("photos")
            .appending(path: set.id.uuidString).appending(path: "0")
        try Data([9, 9, 9]).write(to: payload)
        #expect(await !StartPairing.canHandoff(ticket, at: ref, after: attempt, firsts: store, current: { old }))
        #expect(await starts.all() == [pending])
        #expect(await starts.all().first?.photos == attempt.photos.map(\.staged))
    }

    @Test func replacingARecordInvalidatesItsRecoveryTicket() async throws {
        let starts = PendingStarts(directory: directory.appending(path: "starts"))
        let firsts = FirstInputs(directory: directory.appending(path: "firsts"))
        var attempt = photoAttempt()
        attempt.uncertain = true
        let pending = try #require(PendingStart(attempt))
        try await starts.save(pending)
        let written = try #require(await StartPairing.keep(
            "fix the race", photos: attempt.photos.map(\.staged), for: ref,
            after: attempt, in: firsts, current: { old }
        ))
        let input = try #require(written.saved?.input)
        try await firsts.keep(input, for: ref, pairing: old.pairing)
        #expect(await !StartPairing.recoverUnbound(
            attempt, at: ref, written: written, firsts: firsts, starts: starts, current: { old }
        ))
        #expect(await starts.all() == [pending])
        #expect(await firsts.pending(ref, pairing: old.pairing)?.input == input)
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
