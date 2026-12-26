@testable import ev
@testable import EvKit
import Foundation
import Testing

extension FirstInputTests {
    @Test func recoveredPlanFirstKeepsItsSelectionGuardAfterModeChanges() async throws {
        let firsts = store()
        let proof = SessionModel.PlanningReceipt(lineage: "plan-lineage", sequence: 2)
        let id = EvID.make()
        _ = await firsts.start(
            FirstInput(
                id: id,
                text: "plan work",
                expectedIncarnation: "fixture",
                planningReceipt: proof,
                requiresPlanning: true,
                attempted: false
            ),
            pairing: "",
            for: ref
        )
        try await firsts.markAttempted(
            FirstInput(id: id, text: "plan work", attachments: [], planningReceipt: proof),
            life: "fixture",
            at: ref,
            pairing: ""
        )
        let receipts = Receipts()
        let client = InputLookupStub.client(status: 404, incarnation: nil, baseURL: ref.server)
        let reopened = SessionModel(
            client: client,
            id: ref.id,
            info: fixtureInfo(),
            recovers: true,
            firsts: firsts,
            submit: receipts.submit
        )
        fixtureLife(reopened)
        reopened.receive(.named(proof.lineage))
        let mode = #"{"seq":2,"type":"planning","planning":{"enabled":false}}"#
        try reopened.receive(.event(JSONDecoder().decode(Event.self, from: Data(mode.utf8))))
        reopened.receive(liveFrame())
        await until { reopened.recovered != nil }
        reopened.sendRecovered()
        await until { !receipts.posted.isEmpty || reopened.failed(id) }
        #expect(receipts.posted == [id])
        #expect(receipts.selectedModes == [true] && receipts.planLineages == [proof.lineage])
        #expect(receipts.incarnations == ["fixture"] && receipts.texts == ["plan work"])
        if !receipts.posted.isEmpty {
            receipts.deliver(id)
        }
    }

    @Test func lostPlanSetupOffersSavedDraftWithoutSendingInGo() async throws {
        let firsts = store()
        let id = EvID.make()
        _ = await firsts.start(
            FirstInput(
                id: id,
                text: "plan work",
                expectedIncarnation: "fixture",
                requiresPlanning: true,
                attempted: false
            ),
            pairing: "",
            for: ref
        )
        let receipts = Receipts()
        let opened = model(nil, receipts, store(), recovers: true)
        try replay(opened)
        await until { opened.recovered != nil }
        let saved = try #require(opened.recovered)
        #expect(saved.id == id && saved.expectedIncarnation == "fixture")
        #expect(saved.requiresPlanning && saved.planningReceipt == nil)
        #expect(opened.needsNewDraft(saved))
        opened.sendRecovered()
        await Task.yield()
        #expect(receipts.posted.isEmpty)
        #expect(await store().pending(ref)?.input == saved)
    }

    @Test func firstRetryPersistsInitiallyKnownIdentityBeforePosting() async throws {
        let firsts = store()
        let id = EvID.make()
        _ = await firsts.start(FirstInput(id: id, text: "hello"), pairing: "", for: ref)
        let receipts = Receipts()
        let opened = model(FirstInput(id: id, text: "hello"), receipts, firsts)
        fixtureLife(opened)
        opened.supportsSessionInputs = nil
        let following = Task { await opened.follow() }
        await until { opened.failed(id) }
        #expect(receipts.posted.isEmpty)
        #expect(await firsts.pending(ref)?.input.expectedIncarnation == "fixture")
        opened.supportsSessionInputs = true
        try opened.retry(#require(opened.outgoing.first))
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
        let id = EvID.make()
        let kept = await store().start(FirstInput(id: id, text: "fix the flaky test"), pairing: "", for: ref) != nil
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
        let id = EvID.make()
        _ = await store().start(FirstInput(id: id, text: "already there"), pairing: "", for: ref)
        try await store().pin("fixture", input: id, at: ref, pairing: "")
        let receipts = Receipts()
        let opened = model(nil, receipts, store(), recovers: true)
        try replay(opened, recorded: [id])
        await until { await store().pending(ref) == nil }
        #expect(opened.recovered == nil)
        #expect(receipts.posted.isEmpty)
    }

    @Test func anUnpinnedFirstIsNotSettledByAnotherJournal() async throws {
        let id = EvID.make()
        _ = await store().start(FirstInput(id: id, text: "possibly sent"), pairing: "", for: ref)
        let opened = model(nil, Receipts(), store(), recovers: true)
        try replay(opened, recorded: [id])
        await until { opened.recovered != nil }
        #expect(opened.recovered?.id == id)
        #expect(await store().pending(ref)?.input.id == id)
    }

    @Test func aDiscardedFirstMessageIsForgotten() async throws {
        _ = await store().start(FirstInput(id: EvID.make(), text: "never mind"), pairing: "", for: ref)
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
        let opened = SessionModel(
            client: client,
            id: ref.id,
            info: fixtureInfo(),
            first: input.text,
            firstID: input.id,
            firstAttachments: [attachment],
            firsts: firsts,
            submit: receipts.submit
        )
        fixtureLife(opened)
        opened.receive(liveFrame())
        await post(opened, receipts)
        receipts.fail(input.id, with: EvError(status: 409, code: "conflict", message: "session replaced"))
        await until { opened.failed(input.id) }
        #expect(opened.outgoing.first?.rejected == true)
        #expect(await firsts.pending(ref)?.input.text == input.text)
        #expect(await firsts.pending(ref)?.input.photos == [photo])
        if let rejected = opened.outgoing.first {
            _ = opened.takeBack(rejected)
        }
        #expect(
            await firsts.pending(ref)?.input.photos == [photo],
            "editing a volatile draft keeps the durable original"
        )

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
        let client = waitingClient("admitted")
        let opened = SessionModel(
            client: client,
            id: ref.id,
            info: fixtureInfo(),
            first: input.text,
            firstID: input.id,
            firstAttachments: [attachment],
            firsts: firsts,
            submit: receipts.submit
        )
        fixtureLife(opened)
        opened.receive(liveFrame())
        await post(opened, receipts)
        #expect(await firsts.pending(ref)?.input.photos == [photo])
        receipts.deliver(input.id)
        await until { await firsts.pending(ref) == nil }
        #expect(await firsts.pending(ref) == nil)
    }
}
