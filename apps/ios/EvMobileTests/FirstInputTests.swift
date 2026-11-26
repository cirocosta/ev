@testable import ev
import EvKit
import Foundation
import Testing

/// A start's first message outlives the app (#1566): on disk once the
/// start returns, found after a relaunch, offered to the person rather
/// than sent on its own, sent under its original id when they choose,
/// and forgotten once the server has it, by its receipt or its journal
/// record, or once they discard it. Other sends touch nothing.
@MainActor
@Suite struct FirstInputTests {
    let directory = FileManager.default.temporaryDirectory.appending(path: "first-inputs-\(UUID().uuidString)")
    let ref = SessionRef(server: URL(string: "http://127.0.0.1:9")!, id: "s")

    func store() -> FirstInputs {
        FirstInputs(directory: directory)
    }

    func model(
        _ first: FirstInput?, _ receipts: Receipts, _ firsts: FirstInputs, recovers: Bool = false
    ) -> SessionModel {
        let client = EvClient(endpoint: Endpoint(baseURL: ref.server, token: ""))
        return SessionModel(
            client: client, id: ref.id, info: nil, first: first?.text, firstID: first?.id,
            recovers: recovers, firsts: firsts, submit: receipts.submit
        )
    }

    /// The replay of the journal: `recorded` inputs, then the frame that
    /// says the replay is in.
    func replay(_ model: SessionModel, recorded: [String] = []) throws {
        for (n, id) in recorded.enumerated() {
            try model.receive(recordedInput(id, seq: UInt64(n + 2)))
        }
        model.receive(liveFrame())
    }

    /// Follows until the first message was posted, then stops following.
    func post(_ model: SessionModel, _ receipts: Receipts) async {
        let following = Task { await model.follow() }
        await until { !receipts.posted.isEmpty }
        following.cancel()
    }

    /// Waits until `done`, a bounded number of times: a broken send fails
    /// the test rather than hanging it.
    func until(_ done: () async -> Bool) async {
        for _ in 0 ..< 1000 where await !done() {
            try? await Task.sleep(for: .milliseconds(1))
        }
    }

    /// The app ended before the session page sent it. Opened from the
    /// list, the session offers it, sends nothing on its own, offers it
    /// again if left and opened anew, and sends it under its kept id once
    /// the person says so.
    @Test func anUnsentFirstMessageIsOfferedAfterARelaunch() async throws {
        let (id, kept) = await store().start("fix the flaky test", for: ref)
        #expect(kept)
        let files = try FileManager.default.contentsOfDirectory(atPath: directory.path)
        #expect(files == ["3e2562b540856de83cb1fbb1770ad87c9b9e6607b96adfdbba7d21f68dc5d1ed.json"])
        let receipts = Receipts()
        let opened = model(nil, receipts, store(), recovers: true)
        try replay(opened)
        await until { opened.recovered != nil }
        #expect(opened.recovered == FirstInput(id: id, text: "fix the flaky test"))
        #expect(receipts.posted.isEmpty, "nothing sent on its own")

        // left without a choice, and opened again: still offered.
        let again = model(nil, receipts, store(), recovers: true)
        try replay(again)
        await until { again.recovered != nil }
        #expect(again.recovered?.id == id)

        again.sendRecovered()
        await until { !receipts.posted.isEmpty }
        #expect(receipts.posted == [id], "the original id, which the server knows if it has it")
        #expect(await store().pending(ref) != nil, "kept while the receipt is out")
        receipts.deliver(id)
        await until { await store().pending(ref) == nil }
        #expect(await store().pending(ref) == nil)
    }

    /// The server took it before the app ended: the journal shows it, so
    /// nothing is offered, and the kept copy goes.
    @Test func aFirstMessageTheJournalHoldsIsNotOffered() async throws {
        let (id, _) = await store().start("already there", for: ref)
        let receipts = Receipts()
        let opened = model(nil, receipts, store(), recovers: true)
        try replay(opened, recorded: [id])
        await until { await store().pending(ref) == nil }
        #expect(opened.recovered == nil)
        #expect(receipts.posted.isEmpty)
    }

    @Test func aDiscardedFirstMessageIsForgotten() async throws {
        _ = await store().start("never mind", for: ref)
        let opened = model(nil, Receipts(), store(), recovers: true)
        try replay(opened)
        await until { opened.recovered != nil }
        await opened.discardRecovered()
        #expect(opened.recovered == nil)
        #expect(await store().pending(ref) == nil)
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
        #expect(await firsts.pending(ref)?.input == lost, "delivery unknown: opening again sends it again")

        let again = Receipts()
        await post(model(lost, again, firsts), again)
        again.reject("i1")
        await until { await firsts.pending(ref) == nil }
        #expect(await firsts.pending(ref) == nil, "refused: never sent again")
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
        await until { await firsts.pending(ref) == nil }
        #expect(await firsts.pending(ref) == nil)
    }

    /// A late settlement of an older start leaves a newer one's record.
    @Test func settlingAnOlderStartKeepsANewerOne() async throws {
        let firsts = store()
        try await firsts.keep(FirstInput(id: "old", text: "a"), for: ref)
        try await firsts.keep(FirstInput(id: "new", text: "b"), for: ref)
        await firsts.settle("old", at: ref)
        #expect(await firsts.pending(ref)?.input.id == "new")
    }

    @Test func aStartWithNoMessageKeepsNothing() async {
        let (_, kept) = await store().start("", for: ref)
        #expect(kept)
        #expect(await store().pending(ref) == nil)
        #expect(!FileManager.default.fileExists(atPath: directory.path()))
    }

    /// An offer the person has not answered goes once the journal shows
    /// the message arrived after all, as a late delivery would.
    @Test func anOfferGoesWhenItsInputArrives() async throws {
        let (id, _) = await store().start("late but there", for: ref)
        let opened = model(nil, Receipts(), store(), recovers: true)
        try replay(opened)
        await until { opened.recovered != nil }
        try opened.receive(recordedInput(id, seq: 9))
        await until { await store().pending(ref) == nil }
        #expect(opened.recovered == nil)
        #expect(await store().pending(ref) == nil)
    }
}
