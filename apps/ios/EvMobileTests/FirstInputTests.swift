@testable import ev
import EvKit
import Foundation
import Testing

/// A start's first message outlives the app (#1566): on disk once the
/// start returns, found after a relaunch, sent under its original id only
/// to the journal it was made for, and forgotten once the server has it,
/// by its receipt or its journal record. Other sends touch nothing.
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

    /// The journal's first record, naming `incarnation`, then the frame
    /// that says the replay is in.
    func replay(_ model: SessionModel, incarnation: String) throws {
        let line = #"{"seq":1,"time":"2026-11-21T20:00:00Z","type":"session","#
            + #""session":{"id":"s","cwd":"/tmp","incarnation":"\#(incarnation)"}}"#
        model.receive(try .event(JSONDecoder().decode(Event.self, from: Data(line.utf8))))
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

    @Test func theFirstMessageIsSentAgainAfterARelaunch() async throws {
        let (id, kept) = await store().start("fix the flaky test", for: ref, incarnation: "A")
        #expect(kept)
        // the app ended before the session page sent it; opened from the
        // list, the session looks for it and its journal is the same.
        let relaunched = store()
        let receipts = Receipts()
        let opened = model(nil, receipts, relaunched, recovers: true)
        try replay(opened, incarnation: "A")
        await post(opened, receipts)
        #expect(receipts.posted == [id], "the original id, which the server knows if it has it")
        #expect(await relaunched.pending(ref) != nil, "kept while the receipt is out")
        receipts.deliver(id)
        await until { await relaunched.pending(ref) == nil }
        #expect(await store().pending(ref) == nil)
    }

    /// Another client archived the session and made a new one under the
    /// same id: the kept message is not sent there, but handed back.
    @Test func aReplacementJournalGetsNothingSent() async throws {
        _ = await store().start("only for A", for: ref, incarnation: "A")
        let receipts = Receipts()
        let opened = model(nil, receipts, store(), recovers: true)
        try replay(opened, incarnation: "B")
        let following = Task { await opened.follow() }
        await until { opened.recovered != nil }
        following.cancel()
        #expect(receipts.posted.isEmpty, "nothing sent to B")
        #expect(opened.recovered == "only for A", "the person has it back")
        #expect(await store().pending(ref) == nil)
    }

    @Test func aLostReceiptKeepsItAndARefusalForgetsIt() async throws {
        let firsts = store()
        let lost = FirstInput(id: "i1", text: "one")
        try await firsts.keep(lost, for: ref, incarnation: "A")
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
        try await firsts.keep(input, for: ref, incarnation: "A")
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
        try await firsts.keep(FirstInput(id: "old", text: "a"), for: ref, incarnation: "A")
        try await firsts.keep(FirstInput(id: "new", text: "b"), for: ref, incarnation: "A")
        await firsts.settle("old", at: ref)
        #expect(await firsts.pending(ref)?.input.id == "new")
    }

    @Test func aStartWithNoMessageKeepsNothing() async {
        let (_, kept) = await store().start("", for: ref, incarnation: "A")
        #expect(kept)
        #expect(await store().pending(ref) == nil)
        #expect(!FileManager.default.fileExists(atPath: directory.path()))
    }

    @Test func aDayOldStartIsNotSent() async throws {
        let firsts = store()
        let then = Date(timeIntervalSince1970: 1_000_000)
        try await firsts.keep(FirstInput(id: "i1", text: "late"), for: ref, incarnation: "A", now: then)
        #expect(await firsts.pending(ref, now: then.addingTimeInterval(60)) != nil)
        #expect(await firsts.pending(SessionRef(server: ref.server, id: "other"), now: then) == nil)
        #expect(await firsts.pending(ref, now: then.addingTimeInterval(FirstInputs.lifetime)) == nil)
    }
}
