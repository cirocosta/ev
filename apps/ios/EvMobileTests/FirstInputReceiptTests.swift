@testable import ev
@testable import EvKit
import Foundation
import Testing

extension FirstInputTests {
    @Test func recoveredPhotoSaveRejectsChangedIdentityAndPairing() async throws {
        let firsts = store()
        let photo = StagedPhoto(bytes: Data([1, 2]), mime: "image/png")
        let input = FirstInput(id: "kept", text: "original", photos: [photo], expectedIncarnation: "life-a")
        let image = Attachment(ref: "abc", mime: "image/png")
        try await firsts.keep(input, for: ref, pairing: "pair-a")
        for (life, pairing) in [("life-b", "pair-a"), ("life-a", "pair-b")] {
            do {
                _ = try await firsts.keepRecoveredPhotos(
                    FirstInput.DraftCopy(incarnation: life, attachments: [image]),
                    matching: input,
                    forDraft: false,
                    at: ref,
                    pairing: pairing
                )
                Issue.record("saved a photo for a different identity")
            } catch {}
        }
        var changed = input
        changed.expectedIncarnation = "life-b"
        try await firsts.keep(changed, for: ref, pairing: "pair-a")
        do {
            _ = try await firsts.keepRecoveredPhotos(
                FirstInput.DraftCopy(incarnation: "life-a", attachments: [image]),
                matching: input,
                forDraft: true,
                at: ref,
                pairing: "pair-a"
            )
            Issue.record("overwrote a changed input while copying")
        } catch {}
        #expect(await firsts.pending(ref, pairing: "pair-a")?.input == changed)
    }

    @Test func attemptedStartCannotReplaceItsSavedPhotoRefs() async throws {
        let firsts = store()
        let photo = StagedPhoto(bytes: Data([1, 2]), mime: "image/png")
        let id = EvID.make()
        _ = await firsts.start(
            FirstInput(id: id, text: "hello", photos: [photo], expectedIncarnation: "fixture", attempted: false),
            pairing: "",
            for: ref
        )
        let original = Attachment(ref: "aaa", name: "photo-1", mime: "image/png")
        let replacement = Attachment(ref: "bbb", name: "photo-1", mime: "image/png")
        try? await firsts.attach([replacement], to: id, life: "other", at: ref, pairing: "")
        try? await firsts.attach([replacement], to: id, life: "fixture", at: ref, pairing: "other")
        #expect(await firsts.pending(ref)?.input.attachments.isEmpty == true)
        try await firsts.attach([original], to: id, life: "fixture", at: ref, pairing: "")
        try await firsts.markAttempted(
            FirstInput(id: id, text: "hello", attachments: [original], planningReceipt: nil),
            life: "fixture",
            at: ref,
            pairing: ""
        )
        try? await firsts.attach([replacement], to: id, life: "fixture", at: ref, pairing: "")
        #expect(await firsts.pending(ref)?.input.attachments == [original])
        #expect(await firsts.pending(ref)?.input.photos == [photo])
    }

    @Test func aLostReceiptKeepsItAndARefusalForgetsIt() async throws {
        let firsts = store()
        let lost = FirstInput(id: "i1", text: "one")
        try await firsts.keep(lost, for: ref)
        let receipts = Receipts()
        let first = model(lost, receipts, firsts)
        await post(first, receipts)
        receipts.lose("i1")
        await until { first.failed("i1") }
        #expect(first.failed("i1"))
        #expect(await firsts.pending(ref)?.input.expectedIncarnation == "fixture")

        let again = Receipts()
        let retried = model(lost, again, firsts)
        await post(retried, again)
        again.reject("i1")
        await until { retried.failed("i1") }
        #expect(retried.failed("i1"))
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
        let kept = await store().start(FirstInput(id: EvID.make(), text: ""), pairing: "", for: ref) != nil
        #expect(!kept)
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
        let id = EvID.make()
        let kept = await firsts.start(
            FirstInput(id: id, text: "", photos: [photo], expectedIncarnation: "fixture", attempted: false),
            pairing: "",
            for: ref
        ) != nil
        #expect(kept)
        #expect(await firsts.pending(ref)?.input == FirstInput(
            id: id,
            text: "",
            photos: [photo],
            expectedIncarnation: "fixture",
            attempted: false
        ))

        let image = EvKit.Attachment(ref: "blob1", name: "photo-1", mime: "image/png")
        try? await firsts.attach([image], to: "another", life: "fixture", at: ref, pairing: "")
        #expect(await firsts.pending(ref)?.input.photos == [photo], "only the input it holds")
        try await firsts.attach([image], to: id, life: "fixture", at: ref, pairing: "")
        #expect(await firsts.pending(ref)?.input == FirstInput(
            id: id,
            text: "",
            attachments: [image],
            photos: [photo],
            expectedIncarnation: "fixture",
            attempted: false
        ))
    }

    /// A start's photos go with its first message, with no words needed.
    @Test func aStartedImageOnlyMessageSendsItsAttachments() async throws {
        let image = EvKit.Attachment(ref: "blob1", name: "photo-1", mime: "image/png")
        let receipts = Receipts()
        let client = EvClient(endpoint: Endpoint(baseURL: ref.server, token: ""))
        try await store().keep(FirstInput(id: "i1", text: "", attachments: [image]), for: ref)
        let started = SessionModel(
            client: client, id: ref.id, info: fixtureInfo(id: ref.id), first: "", firstID: "i1",
            firstAttachments: [image],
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
        try await firsts.keep(
            FirstInput(id: "i1", text: "", attachments: [image], expectedIncarnation: "fixture"),
            for: ref
        )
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
        let id = EvID.make()
        _ = await store().start(FirstInput(id: id, text: "late but there"), pairing: "", for: ref)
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
    let ref = try SessionRef(server: #require(URL(string: "http://127.0.0.1:9")), id: "s")
    let firsts = FirstInputs(directory: directory)
    let id = String(repeating: "a", count: 32)
    try await firsts.keep(FirstInput(id: id, text: "recover this", expectedIncarnation: "fixture"), for: ref)
    let client = EvClient(endpoint: Endpoint(baseURL: ref.server, token: ""))
    let model = SessionModel(client: client, id: ref.id, info: nil, recovers: true, firsts: firsts, submit: { _ in })
    fixtureLife(model)
    try model.receive(recordedInput(id, seq: 2))
    let discard = #"{"seq":3,"type":"discard","discard":{"input":"\#(id)"}}"#
    try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(discard.utf8))))
    model.receive(liveFrame())
    for _ in 0 ..< 1000 where model.recovered == nil {
        try await Task.sleep(for: .milliseconds(1))
    }
    #expect(model.recovered?.id == id)
    #expect(model.recoveredDiscarded)
    model.sendRecovered()
    await Task.yield()
    #expect(model.recovered?.id == id)
    #expect(model.outgoing.isEmpty)
    #expect(await firsts.pending(ref)?.input.id == id)
}
