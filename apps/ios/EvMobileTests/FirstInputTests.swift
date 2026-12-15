@testable import ev
@testable import EvKit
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
        let model = SessionModel(
            client: client, id: ref.id, info: fixtureInfo(id: ref.id), first: first?.text, firstID: first?.id,
            recovers: recovers, firsts: firsts, submit: receipts.submit
        )
        model.supportsSessionInputs = true
        return model
    }

    /// The replay of the journal: `recorded` inputs, then the frame that
    /// says the replay is in.
    func replay(_ model: SessionModel, recorded: [String] = []) throws {
        fixtureLife(model)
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

    @Test func firstRetryPersistsInitiallyKnownIdentityBeforePosting() async throws {
        let firsts = store()
        let (id, _) = await firsts.start("hello", for: ref)
        let receipts = Receipts()
        let opened = model(FirstInput(id: id, text: "hello"), receipts, firsts)
        fixtureLife(opened)
        opened.supportsSessionInputs = nil
        let following = Task { await opened.follow() }
        await until { opened.failed(id) }
        #expect(receipts.posted.isEmpty)
        #expect(await firsts.pending(ref)?.input.expectedIncarnation == "fixture")
        opened.supportsSessionInputs = true
        opened.retry(try #require(opened.outgoing.first))
        await until { !receipts.posted.isEmpty }
        #expect(receipts.posted == [id])
        #expect(await firsts.pending(ref)?.input.expectedIncarnation == "fixture")
        receipts.deliver(id)
        following.cancel()
    }

    /// The app ended before the session page sent it. Opened from the
    /// list, the session offers it, sends nothing on its own, offers it
    /// again if left and opened anew, and sends it under its kept id once
    /// the person says so.
    @Test func anUnsentFirstMessageIsOfferedAfterARelaunch() async throws {
        let (id, kept) = await store().start("fix the flaky test", for: ref)
        #expect(kept)
        try await store().pin("fixture", input: id, at: ref, pairing: "")
        let files = try FileManager.default.contentsOfDirectory(atPath: directory.path)
        #expect(files == ["3e2562b540856de83cb1fbb1770ad87c9b9e6607b96adfdbba7d21f68dc5d1ed.json"])
        let receipts = Receipts()
        let opened = model(nil, receipts, store(), recovers: true)
        try replay(opened)
        await until { opened.recovered != nil }
        #expect(opened.recovered == FirstInput(id: id, text: "fix the flaky test", expectedIncarnation: "fixture"))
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
        try await store().pin("fixture", input: id, at: ref, pairing: "")
        let receipts = Receipts()
        let opened = model(nil, receipts, store(), recovers: true)
        try replay(opened, recorded: [id])
        await until { await store().pending(ref) == nil }
        #expect(opened.recovered == nil)
        #expect(receipts.posted.isEmpty)
    }

    @Test func anUnpinnedFirstIsNotSettledByAnotherJournal() async throws {
        let (id, _) = await store().start("possibly sent", for: ref)
        let opened = model(nil, Receipts(), store(), recovers: true)
        try replay(opened, recorded: [id])
        await until { opened.recovered != nil }
        #expect(opened.recovered?.id == id)
        #expect(await store().pending(ref)?.input.id == id)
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

    @Test func refusedFirstPhotoSurvivesRelaunchUntilExplicitDiscard() async throws {
        let firsts = store()
        let photo = StagedPhoto(bytes: Data([0, 1, 2, 255]), mime: "image/png")
        let attachment = Attachment(ref: "abc", name: "photo-1", mime: "image/png")
        let input = FirstInput(id: "refused", text: "keep these words", attachments: [attachment], photos: [photo])
        try await firsts.keep(input, for: ref)
        let receipts = Receipts()
        let client = EvClient(endpoint: Endpoint(baseURL: ref.server, token: ""))
        let opened = SessionModel(client: client, id: ref.id, info: fixtureInfo(), first: input.text,
                                  firstID: input.id, firstAttachments: [attachment], firsts: firsts, submit: receipts.submit)
        fixtureLife(opened)
        opened.receive(liveFrame())
        await post(opened, receipts)
        receipts.fail(input.id, with: EvError(status: 409, code: "conflict", message: "session replaced"))
        await until { opened.failed(input.id) }
        #expect(opened.outgoing.first?.rejected == true)
        #expect(await firsts.pending(ref)?.input.text == input.text)
        #expect(await firsts.pending(ref)?.input.photos == [photo])
        if let rejected = opened.outgoing.first { _ = opened.takeBack(rejected) }
        #expect(await firsts.pending(ref)?.input.photos == [photo], "editing a volatile draft keeps the durable original")

        let relaunched = model(nil, Receipts(), store(), recovers: true)
        try replay(relaunched)
        await until { relaunched.recovered != nil }
        #expect(relaunched.recovered?.text == input.text)
        #expect(relaunched.recovered?.photos == [photo])
        await relaunched.discardRecovered()
        #expect(await store().pending(ref) == nil)
    }

    @Test func admittedFirstPhotoRetiresItsDurableCopy() async throws {
        let firsts = store()
        let photo = StagedPhoto(bytes: Data([3, 4, 5]), mime: "image/png")
        let attachment = Attachment(ref: "abc", name: "photo-1", mime: "image/png")
        let input = FirstInput(id: "accepted", text: "hello", attachments: [attachment], photos: [photo])
        try await firsts.keep(input, for: ref)
        let receipts = Receipts()
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [WaitingFeedStub.self]
        let client = EvClient(endpoint: Endpoint(baseURL: ref.server, token: ""), clientName: "admitted", configuration: config)
        let opened = SessionModel(client: client, id: ref.id, info: fixtureInfo(), first: input.text,
                                  firstID: input.id, firstAttachments: [attachment], firsts: firsts, submit: receipts.submit)
        fixtureLife(opened)
        opened.receive(liveFrame())
        await post(opened, receipts)
        #expect(await firsts.pending(ref)?.input.photos == [photo])
        receipts.deliver(input.id)
        await until { await firsts.pending(ref) == nil }
        #expect(await firsts.pending(ref) == nil)
    }

    @Test func recoveredPhotoSaveRejectsChangedIdentityAndPairing() async throws {
        let firsts = store()
        let photo = StagedPhoto(bytes: Data([1, 2]), mime: "image/png")
        let input = FirstInput(id: "kept", text: "original", photos: [photo], expectedIncarnation: "life-a")
        let image = Attachment(ref: "abc", mime: "image/png")
        try await firsts.keep(input, for: ref, pairing: "pair-a")
        for (life, pairing) in [("life-b", "pair-a"), ("life-a", "pair-b")] {
            do {
                _ = try await firsts.keepRecoveredPhotos([image], matching: input, life: life,
                                                         forDraft: false, at: ref, pairing: pairing)
                Issue.record("saved a photo for a different identity")
            } catch {}
        }
        var changed = input
        changed.expectedIncarnation = "life-b"
        try await firsts.keep(changed, for: ref, pairing: "pair-a")
        do {
            _ = try await firsts.keepRecoveredPhotos([image], matching: input, life: "life-a",
                                                     forDraft: true, at: ref, pairing: "pair-a")
            Issue.record("overwrote a changed input while copying")
        } catch {}
        #expect(await firsts.pending(ref, pairing: "pair-a")?.input == changed)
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
        #expect(await firsts.pending(ref)?.input.expectedIncarnation == "fixture")

        let again = Receipts()
        await post(model(lost, again, firsts), again)
        again.reject("i1")
        for _ in 0 ..< 50 { await Task.yield() }
        #expect(await firsts.pending(ref)?.input.id == "i1", "the earlier lost answer remains uncertain")
    }

    /// The receipt is lost, but the journal records the input: that
    /// settles it as surely as a receipt.
    @Test func itsJournalRecordSettlesIt() async throws {
        let firsts = store()
        let input = FirstInput(id: String(format: "%032x", 7), text: "same text")
        try await firsts.keep(input, for: ref)
        let receipts = Receipts()
        let opened = model(input, receipts, firsts)
        fixtureLife(opened)
        opened.receive(liveFrame())
        await post(opened, receipts)
        receipts.lose(input.id)
        await until { opened.failed(input.id) }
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

    /// A file kept before images could be attached still reads (#1568).
    @Test func aTextOnlyFileFromBeforeImagesStillDecodes() throws {
        let file = #"{"server":"http://127.0.0.1:9","session":"s","input":{"id":"i","text":"old"},"#
            + #""at":0,"pairing":"p"}"#
        let kept = try JSONDecoder().decode(FirstInputs.Kept.self, from: Data(file.utf8))
        #expect(kept.input == FirstInput(id: "i", text: "old"))
        #expect(kept.input.attachments.isEmpty && kept.input.photos.isEmpty)
        // one kept before pairings were named is discarded, never offered.
        let unnamed = #"{"server":"http://127.0.0.1:9","session":"s","input":{"id":"i","text":"old"},"at":0}"#
        #expect((try? JSONDecoder().decode(FirstInputs.Kept.self, from: Data(unnamed.utf8))) == nil)
    }

    /// Photos alone are a message: bytes remain saved after upload.
    @Test func anImageOnlyStartIsKeptThenAttached() async throws {
        let firsts = store()
        let photo = StagedPhoto(bytes: Data([1, 2, 3]), mime: "image/png")
        let (id, kept) = await firsts.start("", photos: [photo], for: ref)
        #expect(kept)
        #expect(await firsts.pending(ref)?.input == FirstInput(id: id, text: "", photos: [photo]))

        let image = EvKit.Attachment(ref: "blob1", name: "photo-1", mime: "image/png")
        try await firsts.attach([image], to: "another", at: ref)
        #expect(await firsts.pending(ref)?.input.photos == [photo], "only the input it holds")
        try await firsts.attach([image], to: id, at: ref)
        #expect(await firsts.pending(ref)?.input == FirstInput(id: id, text: "", attachments: [image], photos: [photo]))
    }

    /// A start's photos go with its first message, with no words needed.
    @Test func aStartedImageOnlyMessageSendsItsAttachments() async throws {
        let image = EvKit.Attachment(ref: "blob1", name: "photo-1", mime: "image/png")
        let receipts = Receipts()
        let client = EvClient(endpoint: Endpoint(baseURL: ref.server, token: ""))
        try await store().keep(FirstInput(id: "i1", text: "", attachments: [image]), for: ref)
        let started = SessionModel(
            client: client, id: ref.id, info: fixtureInfo(id: ref.id), first: "", firstID: "i1", firstAttachments: [image],
            firsts: store(), submit: receipts.submit
        )
        fixtureLife(started)
        #expect(started.outgoing.map(\.attachments) == [[image]])
        await post(started, receipts)
        #expect(receipts.posted == ["i1"])
        #expect(receipts.texts == [""] && receipts.images == [[image]])
    }

    /// Recovered after a relaunch, the message goes with the images it
    /// was kept with, under its kept id, once the person sends it.
    @Test func aRecoveredMessageSendsItsAttachments() async throws {
        let image = EvKit.Attachment(ref: "blob1", name: "photo-1", mime: "image/jpeg")
        let firsts = store()
        try await firsts.keep(FirstInput(id: "i1", text: "", attachments: [image], expectedIncarnation: "fixture"), for: ref)
        let receipts = Receipts()
        let opened = model(nil, receipts, firsts, recovers: true)
        try replay(opened)
        await until { opened.recovered != nil }
        #expect(opened.recovered?.summary == "1 image")
        #expect(receipts.posted.isEmpty, "nothing sent on its own")
        opened.sendRecovered()
        await until { !receipts.posted.isEmpty }
        #expect(receipts.posted == ["i1"] && receipts.images == [[image]])
    }

    /// An offer the person has not answered goes once the journal shows
    /// the message arrived after all, as a late delivery would.
    @Test func anOfferGoesWhenItsInputArrives() async throws {
        let (id, _) = await store().start("late but there", for: ref)
        try await store().pin("fixture", input: id, at: ref, pairing: "")
        let opened = model(nil, Receipts(), store(), recovers: true)
        try replay(opened)
        await until { opened.recovered != nil }
        try opened.receive(recordedInput(id, seq: 9))
        await until { await store().pending(ref) == nil }
        #expect(opened.recovered == nil)
        #expect(await store().pending(ref) == nil)
    }
}

@MainActor @Test func aDiscardedFirstInputRemainsAvailableForEditing() async throws {
    let directory = FileManager.default.temporaryDirectory.appending(path: "first-discarded-\(UUID())")
    let ref = SessionRef(server: URL(string: "http://127.0.0.1:9")!, id: "s")
    let firsts = FirstInputs(directory: directory)
    let id = String(repeating: "a", count: 32)
    try await firsts.keep(FirstInput(id: id, text: "recover this", expectedIncarnation: "fixture"), for: ref)
    let client = EvClient(endpoint: Endpoint(baseURL: ref.server, token: ""))
    let model = SessionModel(client: client, id: ref.id, info: nil, recovers: true, firsts: firsts, submit: { _ in })
    fixtureLife(model)
    try model.receive(recordedInput(id, seq: 2))
    let discard = #"{"seq":3,"type":"discard","discard":{"input":"\#(id)"}}"#
    model.receive(.event(try JSONDecoder().decode(Event.self, from: Data(discard.utf8))))
    model.receive(liveFrame())
    for _ in 0 ..< 1000 where model.recovered == nil { try await Task.sleep(for: .milliseconds(1)) }
    #expect(model.recovered?.id == id)
    #expect(model.recoveredDiscarded)
    model.sendRecovered()
    await Task.yield()
    #expect(model.recovered?.id == id)
    #expect(model.outgoing.isEmpty)
    #expect(await firsts.pending(ref)?.input.id == id)
}
