@testable import ev
import EvKit
import Foundation
import Testing

/// A start's first message outlives the app (#1566): on disk once the
/// start returns, found by a store made after a relaunch, sent under its
/// original id, and forgotten once the server has it, by its receipt or
/// its journal record. Other sends touch nothing.
@MainActor
@Suite struct FirstInputTests {
    let directory = FileManager.default.temporaryDirectory.appending(path: "first-inputs-\(UUID().uuidString)")
    let ref = SessionRef(server: URL(string: "http://127.0.0.1:9")!, id: "s")

    func store() -> FirstInputs {
        FirstInputs(directory: directory)
    }

    func model(_ first: FirstInput?, _ receipts: Receipts, _ firsts: FirstInputs) -> SessionModel {
        let client = EvClient(endpoint: Endpoint(baseURL: ref.server, token: ""))
        return SessionModel(
            client: client, id: ref.id, info: nil, first: first?.text, firstID: first?.id,
            firsts: firsts, submit: receipts.submit
        )
    }

    /// Follows until the first message was posted, then stops following.
    func post(_ model: SessionModel, _ receipts: Receipts) async {
        let following = Task { await model.follow() }
        await until { !receipts.posted.isEmpty }
        following.cancel()
    }

    /// Yields until `done`, a bounded number of times: a broken send fails
    /// the test rather than hanging it.
    func until(_ done: () -> Bool) async {
        for _ in 0 ..< 1000 where !done() {
            await Task.yield()
            try? await Task.sleep(for: .milliseconds(1))
        }
    }

    @Test func theFirstMessageIsSentAgainAfterARelaunch() async {
        let (id, kept) = await store().start("fix the flaky test", for: ref)
        #expect(kept)
        // the app ended before the session page sent it.
        let relaunched = store()
        let found = relaunched.pending(ref)
        #expect(found == FirstInput(id: id, text: "fix the flaky test"))
        let receipts = Receipts()
        await post(model(found, receipts, relaunched), receipts)
        #expect(receipts.posted == [id], "the original id, which the server knows if it has it")
        #expect(relaunched.pending(ref) != nil, "kept while the receipt is out")
        receipts.deliver(id)
        await until { relaunched.pending(ref) == nil }
        #expect(store().pending(ref) == nil)
    }

    @Test func aLostReceiptKeepsItAndARefusalForgetsIt() async throws {
        let firsts = store()
        let lost = FirstInput(id: "i1", text: "one")
        try await firsts.keep(lost, for: ref)
        let receipts = Receipts()
        await post(model(lost, receipts, firsts), receipts)
        receipts.lose("i1")
        for _ in 0 ..< 50 {
            await Task.yield()
        }
        #expect(firsts.pending(ref) == lost, "delivery unknown: opening again sends it again")

        let again = Receipts()
        await post(model(lost, again, firsts), again)
        again.reject("i1")
        await until { firsts.pending(ref) == nil }
        #expect(firsts.pending(ref) == nil, "refused: never sent again")
    }

    /// The receipt is lost, but the journal records the input: that
    /// settles it as surely as a receipt.
    @Test func itsJournalRecordSettlesIt() async throws {
        let firsts = store()
        let input = FirstInput(id: String(format: "%032x", 7), text: "same text")
        try await firsts.keep(input, for: ref)
        let receipts = Receipts()
        let opened = model(input, receipts, firsts)
        opened.receive(liveFrame())
        await post(opened, receipts)
        receipts.lose(input.id)
        try opened.receive(recordedInput(input.id, seq: 2))
        await until { firsts.pending(ref) == nil }
        #expect(firsts.pending(ref) == nil)
    }

    @Test func aStartWithNoMessageKeepsNothing() async {
        let (_, kept) = await store().start("", for: ref)
        #expect(kept)
        #expect(store().pending(ref) == nil)
        #expect(!FileManager.default.fileExists(atPath: directory.path()))
    }

    @Test func aDayOldStartIsNotSent() async throws {
        let firsts = store()
        let then = Date(timeIntervalSince1970: 1_000_000)
        try await firsts.keep(FirstInput(id: "i1", text: "late"), for: ref, now: then)
        #expect(firsts.pending(ref, now: then.addingTimeInterval(60)) != nil)
        #expect(firsts.pending(SessionRef(server: ref.server, id: "other"), now: then) == nil)
        #expect(firsts.pending(ref, now: then.addingTimeInterval(FirstInputs.lifetime)) == nil)
    }
}
