@testable import ev
@testable import EvKit
import Foundation
import Network
import Observation
import Synchronization
import Testing

func planningFrame(_ enabled: Bool, seq: UInt64) throws -> EvClient.StreamElement {
    let line = #"{"seq":\#(seq),"time":"2026-11-21T20:00:00Z","type":"planning","planning":{"enabled":\#(enabled)}}"#
    return try .event(JSONDecoder().decode(Event.self, from: Data(line.utf8)))
}

private final class HeldPlanningFeed: @unchecked Sendable {
    private let listener: NWListener
    private let queue = DispatchQueue(label: "held-planning-feed")
    private let lock = NSLock()
    private let selection: Bool
    private var feed: NWConnection?
    private var commands: [[String: Any]] = []

    private final class Request: @unchecked Sendable {
        var data = Data()
    }

    init(_ selection: Bool) throws {
        self.selection = selection
        listener = try NWListener(using: .tcp, on: .any)
        listener.newConnectionHandler = { [weak self] connection in self?.accept(connection) }
        listener.start(queue: queue)
    }

    func client() async throws -> EvClient {
        let deadline = ContinuousClock.now + .seconds(3)
        while ContinuousClock.now < deadline {
            if let port = listener.port, port.rawValue != 0 {
                let url = URL(string: "http://127.0.0.1:\(port.rawValue)")!
                return EvClient(
                    endpoint: Endpoint(baseURL: url, token: ""),
                    clientName: UUID().uuidString,
                    configuration: .ephemeral
                )
            }
            try await Task.sleep(for: .milliseconds(1))
        }
        throw URLError(.cannotConnectToHost)
    }

    func sent() -> [[String: Any]] {
        lock.withLock { commands }
    }

    func stop() {
        lock.withLock { feed?.cancel(); feed = nil }; listener.cancel()
    }

    func release() {
        let connection = lock.withLock { feed }
        let line = #"{"seq":4,"type":"planning","planning":{"enabled":\#(selection)}}"# + "\n"
        connection?.send(content: chunk(line), completion: .contentProcessed { _ in })
    }

    private func chunk(_ text: String) -> Data {
        let body = Data(text.utf8)
        var data = Data("\(String(body.count, radix: 16))\r\n".utf8)
        data.append(body)
        data.append(Data("\r\n".utf8))
        return data
    }

    private func accept(_ connection: NWConnection) {
        connection.start(queue: queue)
        read(connection, Request())
    }

    private func read(_ connection: NWConnection, _ request: Request) {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 65536) { [weak self] data, _, done, error in
            guard let self else { connection.cancel(); return }
            if let data {
                request.data.append(data)
            }
            guard let split = request.data.range(of: Data("\r\n\r\n".utf8)) else {
                if done || error != nil {
                    connection.cancel()
                } else {
                    read(connection, request)
                }
                return
            }
            guard let headers = String(bytes: request.data[..<split.lowerBound], encoding: .utf8) else {
                connection.cancel()
                return
            }
            let length = headers.components(separatedBy: "\r\n").compactMap { line -> Int? in
                guard line.lowercased().hasPrefix("content-length:") else { return nil }
                return Int(line.dropFirst("content-length:".count).trimmingCharacters(in: .whitespaces))
            }.first ?? 0
            let body = request.data[split.upperBound...]
            guard body.count >= length else { read(connection, request); return }
            if headers.hasPrefix("GET /v1/sessions/s/events") {
                lock.withLock { self.feed = connection }
                let initial = [
                    #"{"seq":1,"type":"session","session":{"id":"s","incarnation":"fixture"}}"#,
                    #"{"seq":2,"type":"planning","planning":{"enabled":\#(!selection)}}"#,
                    #"{"seq":3,"type":"turn.start","turn_start":{"id":"turn-a"}}"#,
                    #"{"type":"live","live":{"text":"","controller":""}}"#,
                ].joined(separator: "\n") + "\n"
                var response = Data(
                    ("HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\n"
                        + "Transfer-Encoding: chunked\r\nX-Ev-Lineage: held\r\n\r\n").utf8
                )
                response.append(chunk(initial))
                connection.send(content: response, completion: .contentProcessed { _ in })
                return
            }
            let command = (try? JSONSerialization.jsonObject(with: Data(body.prefix(length)))) as? [String: Any] ?? [:]
            if headers.hasPrefix("POST /v1/sessions/s/commands") {
                lock.withLock { self.commands.append(command) }
            }
            var reply: [String: Any] = ["seq": 4, "lineage": "held"]
            if let input = command["input"] as? [String: Any], let id = input["id"] as? String {
                reply["input"] = ["id": id, "seq": 4]
            }
            let payload = (try? JSONSerialization.data(withJSONObject: reply)) ?? Data()
            var response = Data(
                ("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n"
                    + "Content-Length: \(payload.count)\r\nConnection: close\r\n\r\n").utf8
            )
            response.append(payload)
            connection.send(content: response, completion: .contentProcessed { _ in connection.cancel() })
        }
    }
}

@MainActor struct StagedPlanTests {
    @Test(arguments: [true, false]) func idleQueueCannotFollowACompetingModeChange(selected: Bool) async throws {
        let receipts = Receipts()
        let model = session(receipts)
        model.receive(.named("one"))
        try model.receive(planningFrame(selected, seq: 1))
        model.receive(liveFrame())
        let id = try #require(model.send("keep this selection", mode: .queue))
        defer { receipts.deliver(id) }
        try model.receive(planningFrame(!selected, seq: 2))
        #expect(await waitForDelivery { model.failed(id) || !receipts.posted.isEmpty }, "send did not settle")
        #expect(model.failed(id), "the stale selection was not refused")
        #expect(model.outgoing.first?.rejected == true)
        #expect(receipts.posted.isEmpty)
        #expect(model.outgoing.first?.expectedPlanning == selected)
    }

    @Test func anUploadedDraftPhotoCannotMoveToAReplacement() async throws {
        let receipts = Receipts()
        let client = CapabilityAndPhotoStub.client()
        let model = SessionModel(client: client, id: "s", info: fixtureInfo(), submit: receipts.submit)
        fixtureLife(model, incarnation: "life-a")
        let first = #"{"seq":1,"type":"session","session":{"id":"s","incarnation":"life-a"}}"#
        try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(first.utf8))))
        model.receive(.named("one"))
        model.receive(liveFrame())
        let image = try #require(await model.upload(
            Data([1, 2]),
            mime: "image/png",
            name: "photo",
            expectedIncarnation: "life-a"
        ))
        model.receive(.reset)
        fixtureLife(model, incarnation: "life-b")
        let second = #"{"seq":1,"type":"session","session":{"id":"s","incarnation":"life-b"}}"#
        try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(second.utf8))))
        model.receive(.named("two"))
        model.receive(liveFrame())
        let id = model.send("photo", mode: .queue, attachments: [image])
        defer {
            if let id {
                receipts.deliver(id)
            }
        }
        try #require(id == nil, "a stale photo produced a send")
        #expect(receipts.posted.isEmpty)
        #expect(model.error?.summary.localizedCaseInsensitiveContains("photo") == true)
        let reuploaded = try #require(await model.upload(
            Data([1, 2]),
            mime: "image/png",
            name: "photo",
            expectedIncarnation: "life-b"
        ))
        let sent = try #require(model.send("photo", mode: .queue, attachments: [reuploaded]))
        defer { receipts.deliver(sent) }
        await receipts.settle(posts: 1)
        #expect(receipts.incarnations == ["life-b"] && receipts.planLineages == ["two"])
        receipts.deliver(sent)
    }

    @Test func runningQueueWaitsForAValidJournal() throws {
        let receipts = Receipts()
        let model = session(receipts)
        let start = #"{"seq":1,"type":"turn.start","turn_start":{"id":"turn-a"}}"#
        try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(start.utf8))))
        model.receive(.named("   "))
        model.receive(liveFrame())
        #expect(model.send("keep", mode: .queue) == nil)
        #expect(receipts.posted.isEmpty && model.error != nil)
    }

    @Test(arguments: [true, false]) func runningQueuePinsCurrentSelectionBeforeItChanges(selected: Bool) async throws {
        let receipts = Receipts()
        let model = session(receipts)
        model.receive(.named("one"))
        try model.receive(planningFrame(selected, seq: 1))
        let start = #"{"seq":2,"type":"turn.start","turn_start":{"id":"turn-a"}}"#
        try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(start.utf8))))
        model.receive(liveFrame())
        let id = try #require(model.send("hold", mode: .queue))
        defer { receipts.deliver(id) }
        try model.receive(planningFrame(!selected, seq: 3))
        try await requireFailure(model, id)
        #expect(receipts.posted.isEmpty)
        #expect(model.outgoing.first?.expectedPlanning == selected)
    }

    @Test(arguments: [true, false]) func waitsForReceiptOnHeldFeed(selected: Bool) async throws {
        let server = try HeldPlanningFeed(selected)
        defer { server.stop() }
        let client = try await server.client()
        let model = SessionModel(client: client, id: "s", info: fixtureInfo())
        model.supportsSessionInputs = true
        let following = Task { await model.follow() }
        defer { following.cancel() }
        try #require(await waitForDelivery { model.caughtUp }, "held feed did not reach live")
        guard case let .accepted(receipt) = await model.confirmPlan(selected) else {
            Issue.record("selection was not acknowledged"); return
        }
        #expect(!model.confirmsPlanning(receipt, enabled: selected))
        #expect(server.sent().count == 1)
        server.release()
        try #require(
            await waitForDelivery { model.confirmsPlanning(receipt, enabled: selected) },
            "planning did not settle"
        )
        #expect(model.state.planningPending == selected)
        #expect(model.confirmsPlanning(receipt, enabled: selected))
        let id = try #require(model.send(
            "after the switch",
            mode: .queue,
            planningReceipt: receipt,
            expectedPlanning: selected
        ))
        try #require(await waitForDelivery { server.sent().count >= 2 }, "request did not arrive")
        let sent = server.sent()
        #expect(sent.count == 2)
        if sent.count == 2 {
            #expect(sent[1]["type"] as? String == "input.submit_plan")
            #expect(sent[1]["lineage"] as? String == "held" && sent[1]["expected_planning"] as? Bool == selected)
            let input = try #require(sent[1]["input"] as? [String: Any])
            #expect(input["id"] as? String == id && input["mode"] as? String == "queue")
            #expect(input["expected_incarnation"] as? String == "fixture")
        }
    }

    private func runningSelection(
        _ selected: Bool, receipts: Receipts, pairingAvailable: @escaping () -> Bool = { true }
    ) throws -> SessionModel {
        let model = session(receipts, pairingAvailable: pairingAvailable)
        model.receive(.named("one"))
        try model.receive(planningFrame(!selected, seq: 1))
        let start = #"{"seq":2,"type":"turn.start","turn_start":{"id":"turn-a"}}"#
        try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(start.utf8))))
        try model.receive(planningFrame(selected, seq: 3))
        model.receive(liveFrame())
        return model
    }

    @Test(arguments: [true, false]) func anotherClientsPendingSelectionGuardsTheQueue(selected: Bool) async throws {
        let receipts = Receipts()
        let model = try runningSelection(selected, receipts: receipts)
        #expect(model.state.planning == !selected)
        #expect(model.state.planningPending == selected)
        #expect(model.state.planningSelected == selected)
        let id = try #require(model.send("next", mode: .queue))
        defer { receipts.deliver(id) }
        await receipts.settle(posts: 1)
        #expect(receipts.posted == [id] && receipts.modes == [.queue])
        #expect(receipts.planLineages == ["one"] && receipts.selectedModes == [selected])
        #expect(receipts.incarnations == ["fixture"])
        receipts.deliver(id)
    }

    @Test(arguments: [true, false]) func supersededSelectionDoesNotReleaseDraft(selected: Bool) async throws {
        let receipts = Receipts()
        let model = try runningSelection(selected, receipts: receipts)
        let id = try #require(model.send("hold", mode: .queue))
        defer { receipts.deliver(id) }
        try model.receive(planningFrame(!selected, seq: 4))
        try await requireFailure(model, id)
        #expect(receipts.posted.isEmpty)
        let item = try #require(model.outgoing.first)
        #expect(item.rejected && item.expectedPlanning == selected)
        #expect(model.takeBack(item)?.expectedPlanning == selected)
    }

    @Test(arguments: [true, false]) func renderedSelectionSurvivesReversal(selected: Bool) async throws {
        let receipts = Receipts()
        let model = try runningSelection(selected, receipts: receipts)
        let offered = model.displayedInput(mode: .queue, state: model.state, planning: selected, proof: nil)
        try model.receive(planningFrame(!selected, seq: 4))
        let id = try #require(model.sendDisplayed("hold", intent: offered))
        defer { receipts.deliver(id) }
        try await requireFailure(model, id)
        #expect(receipts.posted.isEmpty)
        let item = try #require(model.outgoing.first)
        #expect(item.rejected && item.expectedPlanning == selected && item.planningReceipt == offered.receipt)
        #expect(model.takeBack(item)?.text == "hold")
    }

    @Test(arguments: [Command.InputMode.queue, .steer])
    func displayedInputCannotFollowAReplacement(mode: Command.InputMode) throws {
        for incarnation in ["replacement", "fixture"] {
            let receipts = Receipts()
            let model = try runningSelection(true, receipts: receipts)
            let intent = model.displayedInput(mode: mode, state: model.state, planning: true, proof: nil)
            model.receive(.reset)
            fixtureLife(model, incarnation: incarnation)
            let event = #"{"seq":1,"type":"session","session":{"id":"s","incarnation":"\#(incarnation)"}}"#
            try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(event.utf8))))
            model.receive(.named("two"))
            model.receive(liveFrame())
            #expect(model.sendDisplayed("keep draft", intent: intent) == nil)
            #expect(model.outgoing.isEmpty && receipts.posted.isEmpty)
            #expect(model.error != nil)
        }
    }

    @Test func displayedInputRequiresAnIdentity() throws {
        let receipts = Receipts()
        let model = try runningSelection(true, receipts: receipts)
        model.receive(.reset)
        let intent = model.displayedInput(mode: .queue, state: model.state, planning: true, proof: nil)
        #expect(intent.incarnation == nil)
        #expect(model.sendDisplayed("keep draft", intent: intent) == nil)
        #expect(model.outgoing.isEmpty && receipts.posted.isEmpty)
    }

    @Test func explicitSteerStaysBoundToVisibleTurn() async throws {
        let receipts = Receipts()
        let model = try runningSelection(true, receipts: receipts)
        let proof = SessionModel.PlanningReceipt(lineage: "one", sequence: model.transcript.cursor)
        let intent = model.displayedInput(mode: .steer, state: model.state, planning: true, proof: proof)
        try model.receive(planningFrame(false, seq: 4))
        let id = try #require(model.sendDisplayed("steer", intent: intent))
        defer { receipts.deliver(id) }
        await receipts.settle(posts: 1)
        #expect(receipts.modes == [.steer] && receipts.turns == ["turn-a"])
        #expect(receipts.selectedModes == [nil] && receipts.planLineages == [nil])
        receipts.deliver(id)
    }

    @Test(arguments: [true, false]) func uncertainStagedRetryKeepsItsGuard(selected: Bool) async throws {
        let receipts = Receipts()
        let model = try runningSelection(selected, receipts: receipts)
        let id = try #require(model.send("same words", mode: .queue))
        defer { receipts.deliver(id) }
        await receipts.settle(posts: 1)
        receipts.lose(id)
        try await requireFailure(model, id)
        try model.receive(planningFrame(!selected, seq: 4))
        try model.retry(#require(model.outgoing.first))
        await receipts.settle(posts: 2)
        #expect(receipts.posted == [id, id] && receipts.claims == 0)
        #expect(receipts.takeControls == [false, false])
        #expect(receipts.selectedModes == [selected, selected] && receipts.planLineages == ["one", "one"])
        #expect(receipts.texts == ["same words", "same words"] && receipts.incarnations == ["fixture", "fixture"])
        if receipts.posted.count == 2 {
            receipts.fail(id, with: EvError(status: 409, code: "conflict", message: "selection changed"))
        }
        try await requireFailure(model, id)
        #expect(model.outgoing.first?.uncertain == true && model.outgoing.first?.rejected == false)
    }

    @Test func unsupportedSelectionGuardDoesNotFallBackToOrdinaryInput() async throws {
        let receipts = Receipts()
        let model = try runningSelection(true, receipts: receipts)
        let id = try #require(model.send("keep", mode: .queue))
        defer { receipts.deliver(id) }
        await receipts.settle(posts: 1)
        receipts.fail(id, with: EvError(status: 400, code: "invalid", message: "unknown field"))
        try await requireFailure(model, id)
        #expect(receipts.posted == [id] && receipts.selectedModes == [true])
        #expect(model.outgoing.first?.rejected == true)
    }

    @Test func uncertainPlanRetryKeepsItsOriginalReceiptAfterModeChanges() async throws {
        let receipts = Receipts()
        let model = session(receipts)
        model.receive(.named("one"))
        try model.receive(planningFrame(true, seq: 1))
        model.receive(liveFrame())
        let proof = SessionModel.PlanningReceipt(lineage: "one", sequence: 1)
        let id = try #require(model.send("plan this", mode: .queue, planningReceipt: proof))
        defer { receipts.deliver(id) }
        await receipts.settle(posts: 1)
        receipts.lose(id)
        try await requireFailure(model, id)
        try model.receive(planningFrame(false, seq: 2))
        try model.retry(#require(model.outgoing.first))
        await receipts.settle(posts: 2)
        #expect(receipts.posted == [id, id])
        #expect(model.outgoing.first?.planningReceipt == proof)
        if receipts.posted.count == 2 {
            receipts.deliver(id)
        }
    }
}

@MainActor extension StagedPlanTests {
    @Test(arguments: [true, false]) func queuedInputTakesControlWithItsPinnedSelection(selected: Bool) async throws {
        let receipts = Receipts()
        let model = try runningSelection(selected, receipts: receipts)
        let id = try #require(model.send("hello", mode: .queue))
        defer { receipts.deliver(id) }
        await receipts.settle(posts: 1)
        receipts.fail(id, with: EvError(status: 409, code: "not_controller", message: "not controller"))
        await receipts.settle(posts: 2)
        #expect(receipts.posted == [id, id] && receipts.claims == 0)
        #expect(receipts.takeControls == [false, true])
        #expect(receipts.texts == ["hello", "hello"] && receipts.modes == [.queue, .queue])
        #expect(receipts.incarnations == ["fixture", "fixture"] && receipts.planLineages == ["one", "one"])
        #expect(receipts.selectedModes == [selected, selected] && receipts.turns == [nil, nil])
        #expect(receipts.images == [[], []])
        receipts.fail(id, with: EvError(status: 409, code: "not_controller", message: "still controlled"))
        try await requireFailure(model, id)
        #expect(receipts.posted == [id, id] && model.outgoing.first?.rejected == true)

        // Retrying the frozen input does not renew permission to take control.
        try model.retry(#require(model.outgoing.first))
        await receipts.settle(posts: 3)
        receipts.fail(id, with: EvError(status: 409, code: "not_controller", message: "still controlled"))
        try #require(await waitForDelivery { model.failed(id) || receipts.posted.count > 3 }, "retry did not settle")
        #expect(model.failed(id) && receipts.takeControls == [false, true, false])
        if receipts.posted.count > 3 {
            receipts.deliver(id)
        }
    }

    @Test func steerTakesControlWithItsPinnedTurn() async throws {
        let receipts = Receipts()
        let model = try runningSelection(true, receipts: receipts)
        let id = try #require(model.send("steer", mode: .steer("turn-a")))
        defer { receipts.deliver(id) }
        await receipts.settle(posts: 1)
        receipts.fail(id, with: EvError(status: 409, code: "not_controller", message: "not controller"))
        await receipts.settle(posts: 2)
        #expect(receipts.posted == [id, id] && receipts.claims == 0)
        #expect(receipts.takeControls == [false, true] && receipts.turns == ["turn-a", "turn-a"])
        #expect(receipts.incarnations == ["fixture", "fixture"] && receipts.texts == ["steer", "steer"])
        #expect(receipts.modes == [.steer, .steer] && receipts.images == [[], []])
        receipts.deliver(id)
    }

    @Test(arguments: [Command.InputMode.queue, .steer])
    func aReplayedLifeDoesNotTakeControlAfterARefusal(mode: Command.InputMode) async throws {
        let receipts = Receipts()
        let model = try runningSelection(true, receipts: receipts)
        let target = SessionModel.InputTarget(mode, runningTurn: model.state.runningTurn)
        let id = try #require(model.send("hold", mode: target))
        defer { receipts.deliver(id) }
        await receipts.settle(posts: 1)
        model.receive(.reset)
        fixtureLife(model)
        model.receive(.named("one"))
        try model.receive(planningFrame(true, seq: 1))
        model.receive(liveFrame())
        receipts.fail(id, with: EvError(status: 409, code: "not_controller", message: "not controller"))
        try await requireFailure(model, id)
        #expect(model.failed(id))
        #expect(receipts.posted == [id] && receipts.claims == 0 && receipts.takeControls == [false])
        #expect(model.outgoing.first?.text == "hold")
    }

    @Test(arguments: [Command.InputMode.queue, .steer])
    func aChangedPairingDoesNotTakeControlAfterARefusal(mode: Command.InputMode) async throws {
        let receipts = Receipts()
        var paired = true
        let model = try runningSelection(true, receipts: receipts, pairingAvailable: { paired })
        let target = SessionModel.InputTarget(mode, runningTurn: model.state.runningTurn)
        let id = try #require(model.send("hold", mode: target))
        defer { receipts.deliver(id) }
        await receipts.settle(posts: 1)
        paired = false
        receipts.fail(id, with: EvError(status: 409, code: "not_controller", message: "not controller"))
        try await requireFailure(model, id)
        #expect(model.failed(id))
        #expect(receipts.posted == [id] && receipts.claims == 0 && receipts.takeControls == [false])
        #expect(model.outgoing.first?.text == "hold")
    }

    @Test func aChangedSelectionDoesNotTakeControlAfterARefusal() async throws {
        let receipts = Receipts()
        let model = try runningSelection(true, receipts: receipts)
        let id = try #require(model.send("hold", mode: .queue))
        defer { receipts.deliver(id) }
        await receipts.settle(posts: 1)
        try model.receive(planningFrame(false, seq: 4))
        receipts.fail(id, with: EvError(status: 409, code: "not_controller", message: "not controller"))
        try await requireFailure(model, id)
        #expect(model.failed(id))
        #expect(receipts.posted == [id] && receipts.claims == 0 && receipts.takeControls == [false])
        #expect(model.outgoing.first?.text == "hold")
    }
}
