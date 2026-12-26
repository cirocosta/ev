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
struct FirstInputTests {
    let directory = FileManager.default.temporaryDirectory.appending(path: "first-inputs-\(UUID().uuidString)")
    let ref = SessionRef(server: URL(string: "http://127.0.0.1:9")!, id: "s")

    func store() -> FirstInputs {
        FirstInputs(directory: directory)
    }

    func waitingClient(_ name: String) -> EvClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [WaitingFeedStub.self]
        return EvClient(endpoint: Endpoint(baseURL: ref.server, token: ""), clientName: name, configuration: config)
    }

    func model(
        _ first: FirstInput?, _ receipts: Receipts, _ firsts: FirstInputs, recovers: Bool = false
    ) -> SessionModel {
        let client = waitingClient("first")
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

    @Test(arguments: [true, false]) func freshFirstWaitsForColdReplayAndCapability(capabilityFirst: Bool) async throws {
        let firsts = store()
        let id = EvID.make()
        _ = await firsts.start(
            FirstInput(id: id, text: "cold start", expectedIncarnation: "fixture", attempted: false),
            pairing: "",
            for: ref
        )
        let receipts = Receipts()
        let client = waitingClient("cold")
        let opened = SessionModel(
            client: client,
            id: ref.id,
            info: nil,
            first: "cold start",
            firstID: id,
            firstIncarnation: "fixture",
            firsts: firsts,
            submit: receipts.submit
        )
        let following = Task { await opened.follow() }
        await until { opened.follower > 0 }
        #expect(receipts.posted.isEmpty)
        if capabilityFirst {
            opened.supportsSessionInputs = true
        }
        let event = #"{"type":"session","session":{"id":"s","incarnation":"fixture"}}"#
        try opened.receive(.event(JSONDecoder().decode(Event.self, from: Data(event.utf8))))
        opened.receive(liveFrame())
        if !capabilityFirst {
            opened.supportsSessionInputs = true
        }
        await until { !receipts.posted.isEmpty }
        #expect(receipts.posted == [id])
        receipts.deliver(id)
        following.cancel()
    }

    @Test(arguments: [true, false]) func createdFirstIgnoresWarmListingAndRejectsReplacement(replaced: Bool) async {
        let firsts = store()
        let id = EvID.make()
        _ = await firsts.start(
            FirstInput(id: id, text: "original", expectedIncarnation: "original", attempted: false),
            pairing: "",
            for: ref
        )
        let receipts = Receipts()
        let client = waitingClient("warm")
        let opened = SessionModel(
            client: client,
            id: ref.id,
            info: fixtureInfo(),
            first: "original",
            firstID: id,
            firstIncarnation: "original",
            firsts: firsts,
            submit: receipts.submit
        )
        let following = Task { await opened.follow() }
        await until { opened.follower > 0 }
        fixtureLife(opened, incarnation: replaced ? "replacement" : "original")
        opened.receive(liveFrame())
        await until { opened.failed(id) || !receipts.posted.isEmpty }
        #expect(receipts.posted == (replaced ? [] : [id]))
        #expect(receipts.incarnations == (replaced ? [] : ["original"]))
        #expect(await firsts.pending(ref)?.input.expectedIncarnation == "original")
        if !replaced {
            receipts.deliver(id)
        }
        following.cancel()
    }

    @Test(arguments: [true, false]) func createdPlanRequiresItsReplayedProof(matches: Bool) async throws {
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
        let receipts = Receipts()
        let client = waitingClient("plan")
        var sentPlanLineage: String?
        let opened = SessionModel(
            client: client,
            id: ref.id,
            info: nil,
            first: "plan work",
            firstID: id,
            firstIncarnation: "fixture",
            firstPlanningReceipt: proof,
            firsts: firsts,
            submit: { command in
                if case let .submitPlanGuarded(_, _, _, _, _, lineage, _, selected, _) = command {
                    sentPlanLineage = lineage
                    #expect(selected == true)
                }
                try await receipts.submit(command)
            }
        )
        let following = Task { await opened.follow() }
        await until { opened.follower > 0 }
        fixtureLife(opened)
        opened.receive(.named(matches ? "plan-lineage" : "other-lineage"))
        let frame = #"{"seq":2,"type":"planning","planning":{"enabled":true}}"#
        try opened.receive(.event(JSONDecoder().decode(Event.self, from: Data(frame.utf8))))
        opened.receive(liveFrame())
        await until { !receipts.posted.isEmpty || opened.failed(id) }
        #expect(receipts.posted == (matches ? [id] : []))
        #expect(sentPlanLineage == (matches ? proof.lineage : nil))
        #expect(await firsts.pending(ref)?.input.planningReceipt == proof)
        if matches {
            receipts.deliver(id)
        }
        following.cancel()
    }
}
