@testable import ev
@testable import EvKit
import Foundation
import Testing

extension FirstInputTests {
    private func rejectsChangedStart(_ attempt: Attempt, firsts: FirstInputs, photo: StartPhoto) async {
        for (text, life, pairing) in [
            ("/plan B", "fixture", ""), ("B", "other", ""), ("B", "fixture", "other"),
        ] {
            var changed = attempt
            changed.pairing = Endpoint(baseURL: ref.server, token: "", pairing: pairing)
            await #expect(throws: (any Error).self) {
                try await firsts.replaceUnattempted(
                    changed, with: Draft(text: text, revision: 2), photos: [photo],
                    life: life, at: ref
                )
            }
        }
    }

    @Test func changingAnUnattemptedStartKeepsTheChosenPayloadAcrossRelaunch() async throws {
        let firsts = store()
        let a = StartPhoto(photo: Composer.Photo(bytes: Data([1]), mime: "image/png"))
        let b = StartPhoto(photo: Composer.Photo(bytes: Data([2]), mime: "image/png"))
        var attempt = Attempt(machine: ref.server, id: ref.id, place: .ownFolder, project: nil)
        attempt.pairing = Endpoint(baseURL: ref.server, token: "", pairing: "")
        attempt.prompt = Draft(text: "A", revision: 1)
        attempt.photos = [a]
        let id = attempt.firstInput
        _ = await firsts.start(
            FirstInput(id: id, text: "A", photos: [a.staged], expectedIncarnation: "fixture", attempted: false),
            pairing: "",
            for: ref
        )
        await rejectsChangedStart(attempt, firsts: firsts, photo: b)
        var unpaired = attempt
        unpaired.pairing = nil
        await #expect(throws: (any Error).self) {
            try await firsts.replaceUnattempted(
                unpaired, with: Draft(text: "B", revision: 2), photos: [b], life: "fixture", at: ref
            )
        }
        try await firsts.replaceUnattempted(
            attempt,
            with: Draft(text: "B", revision: 2),
            photos: [b],
            life: "fixture",
            at: ref
        )
        let saved = try #require(await store().pending(ref)?.input)
        #expect(saved.text == "B" && saved.photos == [b.staged])
        let attachment = Attachment(ref: "b", name: "photo-1", mime: "image/png")
        try await firsts.attach([attachment], to: id, life: "fixture", at: ref, pairing: "")
        try await firsts.markAttempted(
            FirstInput(id: id, text: "B", attachments: [attachment], planningReceipt: nil),
            life: "fixture",
            at: ref,
            pairing: ""
        )
        await #expect(throws: (any Error).self) {
            try await firsts.replaceUnattempted(
                attempt,
                with: Draft(text: "C", revision: 3),
                photos: [a],
                life: "fixture",
                at: ref
            )
        }
        #expect(await store().pending(ref)?.input.photos == [b.staged])
    }

    @Test func startPreservesOlderUnboundInputAndAttemptState() async throws {
        let firsts = store()
        let id = "same"
        _ = await firsts.start(FirstInput(id: id, text: "earlier"), pairing: "", for: ref)
        _ = await firsts.start(
            FirstInput(id: id, text: "later", expectedIncarnation: "replacement", attempted: false),
            pairing: "",
            for: ref
        )
        let old = try #require(await store().pending(ref)?.input)
        #expect(old.text == "earlier" && old.expectedIncarnation == nil && old.attempted)
    }

    @Test func aPlanningReceiptAndAttemptStateSurviveRelaunch() async throws {
        let firsts = store()
        let planRef = SessionRef(server: ref.server, id: "plan")
        let proof = SessionModel.PlanningReceipt(lineage: "plan-lineage", sequence: 7)
        let planID = EvID.make()
        _ = await firsts.start(
            FirstInput(
                id: planID,
                text: "plan",
                expectedIncarnation: "created",
                requiresPlanning: true,
                attempted: false
            ),
            pairing: "",
            for: planRef
        )
        try await firsts.confirmPlanning(proof, id: planID, life: "created", at: planRef, pairing: "")
        #expect(await store().pending(planRef)?.input.planningReceipt == proof)
        #expect(await store().pending(planRef)?.input.attempted == false)
        try await firsts.markAttempted(
            FirstInput(id: planID, text: "plan", attachments: [], planningReceipt: proof),
            life: "created",
            at: planRef,
            pairing: ""
        )
        #expect(await store().pending(planRef)?.input.attempted == true)
    }

    @Test func createdFirstNeverPostsPayloadDifferentFromItsSavedInput() async {
        let firsts = store()
        let id = EvID.make()
        _ = await firsts.start(
            FirstInput(id: id, text: "saved text", expectedIncarnation: "fixture", attempted: false),
            pairing: "",
            for: ref
        )
        let receipts = Receipts()
        let client = waitingClient("mismatch")
        let opened = SessionModel(
            client: client,
            id: ref.id,
            info: nil,
            first: "different text",
            firstID: id,
            firstIncarnation: "fixture",
            firsts: firsts,
            submit: receipts.submit
        )
        let following = Task { await opened.follow() }
        await until { opened.follower > 0 }
        fixtureLife(opened)
        opened.receive(liveFrame())
        await until { opened.failed(id) }
        #expect(receipts.posted.isEmpty)
        #expect(await firsts.pending(ref)?.input.text == "saved text")
        #expect(await firsts.pending(ref)?.input.attempted == false)
        following.cancel()
    }

    @Test func createdFirstNeverRetargetsToAReplacedSavedLife() async throws {
        let firsts = store()
        let input = FirstInput(id: "same-id", text: "saved", expectedIncarnation: "replacement", attempted: false)
        try await firsts.keep(input, for: ref)
        let receipts = Receipts()
        let client = waitingClient("replacement")
        let opened = SessionModel(
            client: client,
            id: ref.id,
            info: nil,
            first: "saved",
            firstID: input.id,
            firstIncarnation: "original",
            firsts: firsts,
            submit: receipts.submit
        )
        let following = Task { await opened.follow() }
        await until { opened.follower > 0 }
        fixtureLife(opened, incarnation: "replacement")
        opened.receive(liveFrame())
        await until { opened.failed(input.id) }
        #expect(receipts.posted.isEmpty)
        #expect(opened.outgoing.first?.expectedIncarnation == "original")
        #expect(await firsts.pending(ref)?.input == input)
        following.cancel()
    }

    @Test func uncertainFirstRetryKeepsItsOriginalTrimmedPayload() async {
        let firsts = store()
        let text = "  keep these words  \n"
        let id = EvID.make()
        _ = await firsts.start(
            FirstInput(id: id, text: text, expectedIncarnation: "fixture", attempted: false),
            pairing: "",
            for: ref
        )
        let firstReceipt = Receipts()
        let client = waitingClient("first")
        let first = SessionModel(
            client: client,
            id: ref.id,
            info: nil,
            first: text,
            firstID: id,
            firstIncarnation: "fixture",
            firsts: firsts,
            submit: firstReceipt.submit
        )
        fixtureLife(first)
        first.receive(liveFrame())
        await until { !firstReceipt.posted.isEmpty }
        #expect(firstReceipt.texts == ["keep these words"])
        #expect(await firsts.pending(ref)?.input.attempted == true)

        let secondReceipt = Receipts()
        let reopened = SessionModel(
            client: InputLookupStub.client(status: 404, incarnation: nil, baseURL: ref.server),
            id: ref.id,
            info: fixtureInfo(),
            recovers: true,
            firsts: firsts,
            submit: secondReceipt.submit
        )
        fixtureLife(reopened)
        reopened.receive(liveFrame())
        await until { reopened.recovered != nil }
        reopened.sendRecovered()
        await until { !secondReceipt.posted.isEmpty || reopened.failed(id) }
        #expect(secondReceipt.posted == [id])
        #expect(secondReceipt.texts == firstReceipt.texts)
        firstReceipt.deliver(id)
        if !secondReceipt.posted.isEmpty {
            secondReceipt.deliver(id)
        }
    }
}
