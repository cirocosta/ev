@testable import ev
@testable import EvKit
import Foundation
import Network
import Observation
import Synchronization
import Testing

/// Stands in for the server's command route: records each submission and
/// holds its receipt until the test releases or fails it.
@MainActor
final class Receipts {
    private(set) var claims = 0
    private(set) var posted: [String] = []
    private(set) var turns: [String?] = []
    private(set) var planRevisions: [String?] = []
    private(set) var incarnations: [String?] = []
    private(set) var texts: [String] = []
    private(set) var images: [[EvKit.Attachment]] = []
    private(set) var modes: [Command.InputMode] = []
    private(set) var selectedModes: [Bool?] = []
    private(set) var planLineages: [String?] = []
    private var waiting: [String: CheckedContinuation<Void, Error>] = [:]

    func submit(_ command: Command) async throws {
        let id: String
        switch command {
        case let .submit(sent, text, _, attached, turn), let .submitPlan(sent, text, _, attached, turn, _):
            id = sent
            turns.append(turn)
            planRevisions.append(nil)
            incarnations.append(nil)
            texts.append(text)
            images.append(attached)
        case let .submitGuarded(sent, text, mode, attached, turn, life):
            id = sent
            turns.append(turn)
            planRevisions.append(nil)
            incarnations.append(life)
            texts.append(text)
            images.append(attached)
            modes.append(mode)
            selectedModes.append(nil)
            planLineages.append(nil)
        case let .submitPlanGuarded(sent, text, mode, attached, turn, lineage, life, selected):
            id = sent
            turns.append(turn)
            planRevisions.append(nil)
            incarnations.append(life)
            texts.append(text)
            images.append(attached)
            modes.append(mode)
            selectedModes.append(selected)
            planLineages.append(lineage)
        case let .revisePlan(sent, revision, text), let .revisePlanGuarded(sent, revision, text, _):
            id = sent
            turns.append(nil)
            planRevisions.append(revision)
            incarnations.append(nil)
            texts.append(text)
            images.append([])
        case .claimControlGuarded:
            claims += 1
            return
        default:
            return
        }
        posted.append(id)
        try await withCheckedThrowingContinuation { waiting[id] = $0 }
    }

    func deliver(_ id: String) {
        waiting.removeValue(forKey: id)?.resume()
    }

    func lose(_ id: String) {
        waiting.removeValue(forKey: id)?.resume(throwing: URLError(.networkConnectionLost))
    }

    /// The server answers and refuses: nothing was recorded.
    func reject(_ id: String) {
        waiting.removeValue(forKey: id)?.resume(throwing: EvError(status: 400, code: "invalid", message: "refused"))
    }

    func fail(_ id: String, with error: Error) {
        waiting.removeValue(forKey: id)?.resume(throwing: error)
    }

    /// Lets the model's send tasks run until `count` submissions arrived.
    func settle(posts count: Int) async {
        while posted.count < count {
            await Task.yield()
        }
    }
}

@MainActor
func session(_ receipts: Receipts) -> SessionModel {
    let client = EvClient(endpoint: Endpoint(baseURL: URL(string: "http://127.0.0.1:9")!, token: ""))
    let model = SessionModel(client: client, id: "s", info: nil, submit: receipts.submit)
    // a session in use has replayed its log: rows follow each record.
    fixtureLife(model)
    model.receive(.named("l"))
    model.receive(liveFrame())
    return model
}

func fixtureInfo(id: String = "s") -> SessionInfo {
    try! JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"\#(id)","incarnation":"fixture"}"#.utf8))
}

/// A capable server and the session life its feed names.
@MainActor
func fixtureLife(_ model: SessionModel, incarnation: String = "fixture") {
    model.supportsSessionInputs = true
    let line = #"{"type":"session","session":{"id":"s","incarnation":"\#(incarnation)"}}"#
    model.receive(.event(try! JSONDecoder().decode(Event.self, from: Data(line.utf8))))
}

/// The frame a server sends once the replay of the log is in.
func liveFrame() -> EvClient.StreamElement {
    let line = #"{"type":"live","live":{"text":"","controller":""}}"#
    // swiftlint:disable:next force_try
    return .event(try! JSONDecoder().decode(Event.self, from: Data(line.utf8)))
}

func recordedInput(_ id: String, seq: UInt64) throws -> EvClient.StreamElement {
    let line = #"{"seq":\#(seq),"time":"2026-11-21T20:00:00Z","type":"input","#
        + #""input":{"id":"\#(id)","text":"same text","mode":"queue"}}"#
    return try .event(JSONDecoder().decode(Event.self, from: Data(line.utf8)))
}

private func planningFrame(_ enabled: Bool, seq: UInt64) throws -> EvClient.StreamElement {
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
        for _ in 0 ..< 2000 {
            if let port = listener.port, port.rawValue != 0 {
                let url = URL(string: "http://127.0.0.1:\(port.rawValue)")!
                return EvClient(endpoint: Endpoint(baseURL: url, token: ""), clientName: UUID().uuidString,
                                configuration: .ephemeral)
            }
            try await Task.sleep(for: .milliseconds(1))
        }
        throw URLError(.cannotConnectToHost)
    }

    func sent() -> [[String: Any]] { lock.withLock { commands } }
    func stop() { lock.withLock { feed?.cancel(); feed = nil }; listener.cancel() }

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
            if let data { request.data.append(data) }
            guard let split = request.data.range(of: Data("\r\n\r\n".utf8)) else {
                if done || error != nil { connection.cancel() } else { self.read(connection, request) }
                return
            }
            let headers = String(decoding: request.data[..<split.lowerBound], as: UTF8.self)
            let length = headers.components(separatedBy: "\r\n").compactMap { line -> Int? in
                guard line.lowercased().hasPrefix("content-length:") else { return nil }
                return Int(line.dropFirst("content-length:".count).trimmingCharacters(in: .whitespaces))
            }.first ?? 0
            let body = request.data[split.upperBound...]
            guard body.count >= length else { self.read(connection, request); return }
            if headers.hasPrefix("GET /v1/sessions/s/events") {
                self.lock.withLock { self.feed = connection }
                let initial = [
                    #"{"seq":1,"type":"session","session":{"id":"s","incarnation":"fixture"}}"#,
                    #"{"seq":2,"type":"planning","planning":{"enabled":\#(!self.selection)}}"#,
                    #"{"seq":3,"type":"turn.start","turn_start":{"id":"turn-a"}}"#,
                    #"{"type":"live","live":{"text":"","controller":""}}"#,
                ].joined(separator: "\n") + "\n"
                var response = Data("HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nTransfer-Encoding: chunked\r\nX-Ev-Lineage: held\r\n\r\n".utf8)
                response.append(self.chunk(initial))
                connection.send(content: response, completion: .contentProcessed { _ in })
                return
            }
            let command = (try? JSONSerialization.jsonObject(with: Data(body.prefix(length)))) as? [String: Any] ?? [:]
            if headers.hasPrefix("POST /v1/sessions/s/commands") {
                self.lock.withLock { self.commands.append(command) }
            }
            var reply: [String: Any] = ["seq": 4, "lineage": "held"]
            if let input = command["input"] as? [String: Any], let id = input["id"] as? String {
                reply["input"] = ["id": id, "seq": 4]
            }
            let payload = (try? JSONSerialization.data(withJSONObject: reply)) ?? Data()
            var response = Data("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: \(payload.count)\r\nConnection: close\r\n\r\n".utf8)
            response.append(payload)
            connection.send(content: response, completion: .contentProcessed { _ in connection.cancel() })
        }
    }
}

@MainActor @Suite struct StagedPlanTests {
    @Test(arguments: [true, false]) func idleQueueCannotFollowACompetingModeChange(selected: Bool) async throws {
        let receipts = Receipts()
        let model = session(receipts)
        model.receive(.named("one"))
        model.receive(try planningFrame(selected, seq: 1))
        model.receive(liveFrame())
        let id = try #require(model.send("keep this selection", mode: .queue))
        model.receive(try planningFrame(!selected, seq: 2))
        for _ in 0 ..< 1000 where !model.failed(id) && receipts.posted.isEmpty { await Task.yield() }
        #expect(receipts.posted.isEmpty)
        #expect(model.outgoing.first?.expectedPlanning == selected)
        if !receipts.posted.isEmpty { receipts.deliver(id) }
    }

    @Test func anUploadedDraftPhotoCannotMoveToAReplacement() async throws {
        let receipts = Receipts()
        let client = CapabilityAndPhotoStub.client()
        let model = SessionModel(client: client, id: "s", info: fixtureInfo(), submit: receipts.submit)
        fixtureLife(model, incarnation: "life-a")
        let first = #"{"seq":1,"type":"session","session":{"id":"s","incarnation":"life-a"}}"#
        model.receive(.event(try JSONDecoder().decode(Event.self, from: Data(first.utf8))))
        model.receive(.named("one"))
        model.receive(liveFrame())
        let image = try #require(await model.upload(Data([1, 2]), mime: "image/png", name: "photo", expectedIncarnation: "life-a"))
        model.receive(.reset)
        fixtureLife(model, incarnation: "life-b")
        let second = #"{"seq":1,"type":"session","session":{"id":"s","incarnation":"life-b"}}"#
        model.receive(.event(try JSONDecoder().decode(Event.self, from: Data(second.utf8))))
        model.receive(.named("two"))
        model.receive(liveFrame())
        let id = model.send("photo", mode: .queue, attachments: [image])
        for _ in 0 ..< 100 where receipts.posted.isEmpty { await Task.yield() }
        #expect(id == nil && receipts.posted.isEmpty)
        #expect(model.error?.summary.localizedCaseInsensitiveContains("photo") == true)
        if let id, !receipts.posted.isEmpty { receipts.deliver(id) }
        let reuploaded = try #require(await model.upload(Data([1, 2]), mime: "image/png", name: "photo", expectedIncarnation: "life-b"))
        let sent = try #require(model.send("photo", mode: .queue, attachments: [reuploaded]))
        await receipts.settle(posts: 1)
        #expect(receipts.incarnations == ["life-b"] && receipts.planLineages == ["two"])
        receipts.deliver(sent)
    }

    @Test func runningQueueWaitsForAValidJournal() throws {
        let receipts = Receipts()
        let model = session(receipts)
        let start = #"{"seq":1,"type":"turn.start","turn_start":{"id":"turn-a"}}"#
        model.receive(.event(try JSONDecoder().decode(Event.self, from: Data(start.utf8))))
        model.receive(.named("   "))
        model.receive(liveFrame())
        #expect(model.send("keep", mode: .queue) == nil)
        #expect(receipts.posted.isEmpty && model.error != nil)
    }

    @Test(arguments: [true, false]) func runningQueuePinsCurrentSelectionBeforeItChanges(selected: Bool) async throws {
        let receipts = Receipts()
        let model = session(receipts)
        model.receive(.named("one"))
        model.receive(try planningFrame(selected, seq: 1))
        let start = #"{"seq":2,"type":"turn.start","turn_start":{"id":"turn-a"}}"#
        model.receive(.event(try JSONDecoder().decode(Event.self, from: Data(start.utf8))))
        model.receive(liveFrame())
        let id = try #require(model.send("hold", mode: .queue))
        model.receive(try planningFrame(!selected, seq: 3))
        for _ in 0 ..< 1000 where !model.failed(id) { await Task.yield() }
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
        for _ in 0 ..< 2000 where !model.caughtUp { try await Task.sleep(for: .milliseconds(1)) }
        guard model.caughtUp else { Issue.record("held feed did not reach live"); return }
        guard case let .accepted(receipt) = await model.confirmPlan(selected) else {
            Issue.record("selection was not acknowledged"); return
        }
        #expect(!model.confirmsPlanning(receipt, enabled: selected))
        #expect(server.sent().count == 1)
        server.release()
        for _ in 0 ..< 2000 where !model.confirmsPlanning(receipt, enabled: selected) {
            try await Task.sleep(for: .milliseconds(1))
        }
        #expect(model.state.planningPending == selected)
        #expect(model.confirmsPlanning(receipt, enabled: selected))
        let id = try #require(model.send("after the switch", mode: .queue,
                                        planningReceipt: receipt, expectedPlanning: selected))
        for _ in 0 ..< 2000 where server.sent().count < 2 { try await Task.sleep(for: .milliseconds(1)) }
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

    private func runningSelection(_ selected: Bool, receipts: Receipts) throws -> SessionModel {
        let model = session(receipts)
        model.receive(.named("one"))
        model.receive(try planningFrame(!selected, seq: 1))
        let start = #"{"seq":2,"type":"turn.start","turn_start":{"id":"turn-a"}}"#
        model.receive(.event(try JSONDecoder().decode(Event.self, from: Data(start.utf8))))
        model.receive(try planningFrame(selected, seq: 3))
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
        model.receive(try planningFrame(!selected, seq: 4))
        for _ in 0 ..< 1000 where !model.failed(id) { await Task.yield() }
        #expect(receipts.posted.isEmpty)
        let item = try #require(model.outgoing.first)
        #expect(item.rejected && item.expectedPlanning == selected)
        #expect(model.takeBack(item)?.expectedPlanning == selected)
    }

    @Test func explicitSteerStaysBoundToVisibleTurn() async throws {
        let receipts = Receipts()
        let model = try runningSelection(true, receipts: receipts)
        let target = SessionModel.InputTarget(.steer, runningTurn: model.state.runningTurn)
        let id = try #require(model.send("steer", mode: target))
        await receipts.settle(posts: 1)
        #expect(receipts.modes == [.steer] && receipts.turns == ["turn-a"])
        #expect(receipts.selectedModes == [nil] && receipts.planLineages == [nil])
        receipts.deliver(id)
    }

    @Test(arguments: [true, false]) func uncertainStagedRetryKeepsItsGuard(selected: Bool) async throws {
        let receipts = Receipts()
        let model = try runningSelection(selected, receipts: receipts)
        let id = try #require(model.send("same words", mode: .queue))
        await receipts.settle(posts: 1)
        receipts.lose(id)
        for _ in 0 ..< 1000 where !model.failed(id) { try await Task.sleep(for: .milliseconds(1)) }
        model.receive(try planningFrame(!selected, seq: 4))
        model.retry(try #require(model.outgoing.first))
        for _ in 0 ..< 1000 where receipts.posted.count < 2 { try await Task.sleep(for: .milliseconds(1)) }
        #expect(receipts.posted == [id, id] && receipts.claims == 0)
        #expect(receipts.selectedModes == [selected, selected] && receipts.planLineages == ["one", "one"])
        #expect(receipts.texts == ["same words", "same words"] && receipts.incarnations == ["fixture", "fixture"])
        if receipts.posted.count == 2 {
            receipts.fail(id, with: EvError(status: 409, code: "conflict", message: "selection changed"))
        }
        for _ in 0 ..< 1000 where !model.failed(id) { try await Task.sleep(for: .milliseconds(1)) }
        #expect(model.outgoing.first?.uncertain == true && model.outgoing.first?.rejected == false)
    }

    @Test(arguments: [true, false]) func queuedInputClaimsOnlyWithItsPinnedIncarnation(selected: Bool) async throws {
        var commands: [Command] = []
        let client = CapabilityAndPhotoStub.client()
        let model = SessionModel(client: client, id: "s", info: fixtureInfo(), submit: { command in
            commands.append(command)
            if commands.count == 1 {
                throw EvError(status: 409, code: "not_controller", message: "not controller")
            }
        })
        fixtureLife(model)
        model.receive(.named("l"))
        if selected { model.receive(try planningFrame(true, seq: 1)) }
        model.receive(liveFrame())
        let id = try #require(model.send("hello", mode: .queue))
        for _ in 0 ..< 1000 where commands.count < 3 { await Task.yield() }
        #expect(commands.count == 3)
        if commands.count == 3 {
            if case .claimControlGuarded(expectedIncarnation: "fixture") = commands[1] {} else {
                Issue.record("expected a claim guarded by the displayed incarnation")
            }
            let encoder = JSONEncoder()
            encoder.outputFormatting = .sortedKeys
            #expect(try encoder.encode(commands[0]) == encoder.encode(commands[2]))
        }
        #expect(model.outgoing.first?.id == id)
    }

    @Test func unsupportedSelectionGuardDoesNotFallBackToOrdinaryInput() async throws {
        let receipts = Receipts()
        let model = try runningSelection(true, receipts: receipts)
        let id = try #require(model.send("keep", mode: .queue))
        await receipts.settle(posts: 1)
        receipts.fail(id, with: EvError(status: 400, code: "invalid", message: "unknown field"))
        for _ in 0 ..< 1000 where !model.failed(id) { await Task.yield() }
        #expect(receipts.posted == [id] && receipts.selectedModes == [true])
        #expect(model.outgoing.first?.rejected == true)
    }

    @Test func aSteerWithoutItsVisibleTurnNeverBecomesAQueue() {
        let target = SessionModel.InputTarget(.steer, runningTurn: nil)
        #expect(target.turn == "")
    }

    @Test func uncertainPlanRetryKeepsItsOriginalReceiptAfterModeChanges() async throws {
        let receipts = Receipts()
        let model = session(receipts)
        model.receive(.named("one"))
        model.receive(try planningFrame(true, seq: 1))
        model.receive(liveFrame())
        let proof = SessionModel.PlanningReceipt(lineage: "one", sequence: 1)
        let id = try #require(model.send("plan this", mode: .queue, planningReceipt: proof))
        await receipts.settle(posts: 1)
        receipts.lose(id)
        for _ in 0 ..< 1000 where !model.failed(id) { try await Task.sleep(for: .milliseconds(1)) }
        model.receive(try planningFrame(false, seq: 2))
        model.retry(try #require(model.outgoing.first))
        for _ in 0 ..< 1000 where receipts.posted.count < 2 { try await Task.sleep(for: .milliseconds(1)) }
        #expect(receipts.posted == [id, id])
        #expect(model.outgoing.first?.planningReceipt == proof)
        if receipts.posted.count == 2 { receipts.deliver(id) }
    }
}

@MainActor
@Test func planningConfirmationNeedsCurrentFeedAndReceipt() throws {
    let model = session(Receipts())
    let receipt = SessionModel.PlanningReceipt(lineage: "one", sequence: 2)
    model.receive(.named("one"))
    model.receive(try planningFrame(true, seq: 1))
    model.receive(liveFrame())
    #expect(!model.confirmsPlanning(receipt))
    model.receive(try planningFrame(true, seq: 2))
    #expect(model.confirmsPlanning(receipt))
    model.receive(.disconnected)
    #expect(!model.confirmsPlanning(receipt))
    model.receive(liveFrame())
    #expect(model.confirmsPlanning(receipt))
    model.receive(.reset)
    model.receive(.named("two"))
    model.receive(try planningFrame(true, seq: 3))
    model.receive(liveFrame())
    #expect(!model.confirmsPlanning(receipt))
}

@MainActor
@Test func planningReceiptObservationIgnoresTenThousandCursorAdvances() throws {
    let model = session(Receipts())
    model.receive(.named("one"))
    model.receive(try planningFrame(true, seq: 1))
    model.receive(liveFrame())
    model.watchPlanningReceipt(.init(lineage: "one", sequence: 10_002))
    let changes = Mutex(0)
    withObservationTracking {
        #expect(!model.canSendPlanningDraft)
    } onChange: {
        changes.withLock { $0 += 1 }
    }
    for seq in 2...10_001 {
        model.receive(try planningFrame(true, seq: UInt64(seq)))
    }
    #expect(model.transcript.cursor == 10_001)
    #expect(!model.canSendPlanningDraft)
    #expect(changes.withLock { $0 } == 0)
    model.receive(try planningFrame(true, seq: 10_002))
    #expect(changes.withLock { $0 } == 1)
    #expect(model.canSendPlanningDraft)
    withObservationTracking {
        #expect(model.canSendPlanningDraft)
    } onChange: {
        changes.withLock { $0 += 1 }
    }
    for seq in 10_003...20_002 {
        model.receive(try planningFrame(true, seq: UInt64(seq)))
    }
    #expect(model.transcript.cursor == 20_002)
    #expect(model.canSendPlanningDraft)
    #expect(changes.withLock { $0 } == 1)
    model.receive(try planningFrame(false, seq: 20_003))
    #expect(changes.withLock { $0 } == 2)
    #expect(!model.canSendPlanningDraft)
}

@Test func planRecoveryCanReplaceBlankGoalButOrdinaryEditCannot() {
    #expect(SessionBar.canRestore(planPending: false, planSelected: false, goalSelected: true, restoringPlan: true))
    #expect(!SessionBar.canRestore(planPending: false, planSelected: false, goalSelected: true, restoringPlan: false))
    #expect(!SessionBar.canRestore(planPending: true, planSelected: false, goalSelected: true, restoringPlan: true))
    #expect(!SessionBar.canRestore(planPending: false, planSelected: true, goalSelected: false, restoringPlan: false))
}

@Test func explicitPlanIntentSurvivesEveryConfirmationOutcome() {
    let receipt = SessionModel.PlanningReceipt(lineage: "one", sequence: 4)
    #expect(Composer.planDraft(after: .accepted(receipt), generation: 2) == .receipt(receipt))
    #expect(Composer.planDraft(after: .notAttempted, generation: 2) == .notAttempted)
    #expect(Composer.planDraft(after: .refused, generation: 2) == .refused)
    #expect(Composer.planDraft(after: .unknown, generation: 2) == .unknown(2))
    #expect(SessionBar.canRestore(planPending: false, planSelected: true, goalSelected: false,
                                 restoringPlan: true, matchingPlan: true))
}

@Test func planMenuReceiptCanBeSuperseded() {
    #expect(Composer.modeWasSuperseded(sameLineage: false, reachedReceipt: false, matchesMode: true))
    #expect(Composer.modeWasSuperseded(sameLineage: true, reachedReceipt: true, matchesMode: false))
    #expect(!Composer.modeWasSuperseded(sameLineage: true, reachedReceipt: false, matchesMode: false))
    #expect(!Composer.modeWasSuperseded(sameLineage: true, reachedReceipt: true, matchesMode: true))
}

@MainActor
@Test func unknownPlanWaitsForReplayOnAReplacementJournal() {
    let model = session(Receipts())
    model.receive(.named("original"))
    model.receive(liveFrame())
    let generation = model.planningFeedGeneration
    model.reconcilePlanning()
    #expect(!model.planningFeedReplayed(after: generation))
    model.receive(.named("replacement"))
    #expect(!model.planningFeedReplayed(after: generation))
    model.receive(liveFrame())
    #expect(model.planningFeedReplayed(after: generation))
}

@Test func goalChoiceIsDisabledWhilePlanIsPending() {
    #expect(!Composer.canChooseGoal(planPending: true, settingGoal: false, goalAvailable: true))
    #expect(Composer.canChooseGoal(planPending: false, settingGoal: false, goalAvailable: true))
}

@MainActor
@Test func planningOutgoingRechecksBeforeDispatchAndRetry() async throws {
    let receipts = Receipts()
    let model = session(receipts)
    model.receive(.named("one"))
    model.receive(try planningFrame(true, seq: 1))
    model.receive(liveFrame())
    let proof = SessionModel.PlanningReceipt(lineage: "one", sequence: 1)
    #expect(model.confirmsPlanning(proof))
    let id = try #require(model.send("plan this", mode: .queue, planningReceipt: proof))
    model.receive(try planningFrame(false, seq: 2))
    for _ in 0..<100 where model.outgoing.first?.failure == nil { await Task.yield() }
    let blocked = try #require(model.outgoing.first)
    #expect(blocked.rejected)
    #expect(receipts.posted.isEmpty)
    model.retry(blocked)
    for _ in 0..<100 where model.outgoing.first?.failure == nil { await Task.yield() }
    #expect(receipts.posted.isEmpty)
    let restored = try #require(model.takeBack(blocked))
    #expect(restored.id == id)
    #expect(restored.text == "plan this")
    #expect(restored.planningReceipt == proof)
}

@MainActor
@Test func planningRetryAfterControlRefusalRechecksFeed() async throws {
    let receipts = Receipts()
    let model = session(receipts)
    model.receive(.named("one"))
    model.receive(try planningFrame(true, seq: 1))
    model.receive(liveFrame())
    let proof = SessionModel.PlanningReceipt(lineage: "one", sequence: 1)
    let id = try #require(model.send("keep this", mode: .queue, planningReceipt: proof))
    await receipts.settle(posts: 1)
    model.receive(try planningFrame(false, seq: 2))
    receipts.fail(id, with: EvError(status: 409, code: "not_controller", message: "Take control"))
    for _ in 0..<100 where model.outgoing.first?.failure == nil { await Task.yield() }
    let refused = try #require(model.outgoing.first)
    #expect(refused.rejected)
    model.retry(refused)
    for _ in 0..<100 where model.outgoing.first?.failure == nil { await Task.yield() }
    #expect(receipts.posted == [id])
    #expect(model.outgoing.first?.failure == "Plan is not confirmed. No message sent on this attempt.")
    #expect(model.outgoing.first?.text == "keep this")
}

@MainActor
func userRows(_ model: SessionModel) -> [String] {
    model.blocks.compactMap {
        if case let .item(item) = $0, case let .user(user) = item.kind {
            user.input.id
        } else {
            nil
        }
    }
}

/// The journal owns acceptance: a recorded input settles its send even
/// when the receipt is lost, in either order, and nothing is resent.
@MainActor
@Test(arguments: [true, false])
func recordedInputSettlesALostReceipt(recordFirst: Bool) async throws {
    let receipts = Receipts()
    let model = session(receipts)
    model.send("same text", mode: .queue)
    await receipts.settle(posts: 1)
    model.send("same text", mode: .queue)
    await receipts.settle(posts: 2)
    let (a, b) = (receipts.posted[0], receipts.posted[1])
    #expect(a != b, "two intentional sends keep two identities")

    if recordFirst {
        try model.receive(recordedInput(a, seq: 2))
        receipts.lose(a)
    } else {
        receipts.lose(a)
        await Task.yield()
        try model.receive(recordedInput(a, seq: 2))
    }
    await Task.yield()
    // a replay after a reconnect repeats the record.
    try model.receive(recordedInput(a, seq: 2))

    #expect(userRows(model) == [a])
    #expect(model.outgoing.map(\.id) == [b])
    #expect(model.outgoing.first?.failure == nil)
    #expect(receipts.posted.filter { $0 == a }.count == 1)
    receipts.deliver(b)
}

/// A retry sends the message it was asked to, even when taking back an
/// earlier one shifts the list before the send starts.
@MainActor
@Test
func retrySendsTheChosenMessage() async {
    let receipts = Receipts()
    let model = session(receipts)
    for n in 1 ... 3 {
        model.send("message \(n)", mode: .queue)
        await receipts.settle(posts: n)
    }
    let (a, b, c) = (receipts.posted[0], receipts.posted[1], receipts.posted[2])
    // refused by the server, so they may be taken back and edited.
    for id in [a, b, c] {
        receipts.reject(id)
    }
    while model.outgoing.contains(where: { $0.failure == nil }) {
        await Task.yield()
    }

    model.retry(model.outgoing[1])
    _ = model.takeBack(model.outgoing[0])
    await receipts.settle(posts: 4)

    #expect(receipts.posted[3] == b)
    #expect(model.outgoing.map(\.id) == [b, c])
    #expect(model.outgoing.first?.failure == nil)
    receipts.deliver(b)
}

@MainActor
@Test
func aReplayBecomesRowsOnceWhenItIsIn() throws {
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let model = SessionModel(client: client, id: "s", info: nil, submit: { _ in })
    // the log replays first: folding rows per record would cost the square
    // of its length, so none appear until the server says it is in.
    for seq in 1 ... 50 {
        try model.receive(recordedInput(String(format: "%032x", seq), seq: UInt64(seq)))
    }
    #expect(model.blocks.isEmpty)
    #expect(!model.replayed)
    model.receive(liveFrame())
    #expect(model.replayed)
    #expect(userRows(model).count == 50)
    // from then on each record shows as it arrives.
    try model.receive(recordedInput(String(format: "%032x", 51), seq: 51))
    #expect(userRows(model).count == 51)
}

/// A session begun by voice has no first message, and nothing to replay
/// either: its feed shows at once, with nothing sent and nothing held.
/// One opened from the list waits for its replay.
@MainActor
@Test
func aSessionBegunByVoiceShowsItsFeedAtOnce() throws {
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let spoken = SessionModel(client: client, id: "s", info: nil, first: "", fresh: true, submit: { _ in })
    #expect(spoken.isNew)
    #expect(spoken.outgoing.isEmpty)
    #expect(spoken.sent == nil)
    #expect(!SessionModel(client: client, id: "s", info: nil, first: "", submit: { _ in }).isNew)
    #expect(SessionModel(client: client, id: "s", info: nil, first: "hello", submit: { _ in }).isNew)
}

/// A view that comes back follows its session anew, with its rows still
/// shown. What it missed comes as a replay: the rows stay as they were
/// until it is in, then are made once, not once for each record; a
/// replay that brings nothing makes none (#1409).
@MainActor
@Test
func aRetainedSessionCatchesUpInOnePublication() throws {
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let model = SessionModel(client: client, id: "s", info: nil, submit: { _ in })
    func records(_ range: ClosedRange<Int>) throws {
        for seq in range {
            try model.receive(recordedInput(String(format: "%032x", seq), seq: UInt64(seq)))
        }
    }
    try records(1 ... 50)
    model.receive(liveFrame())
    #expect(model.caughtUp && model.projections == 1)

    // the view left and came back; a hundred records were added meanwhile.
    let old = model.beginFollowing()
    #expect(!model.caughtUp)
    try records(51 ... 150)
    #expect(model.projections == 1)
    #expect(userRows(model).count == 50)
    model.receive(liveFrame())
    #expect(model.caughtUp && model.projections == 2)
    #expect(userRows(model).count == 150)

    // and came back again to a session nothing was added to.
    #expect(model.beginFollowing() == old + 1)
    try records(140 ... 150)
    model.receive(liveFrame())
    #expect(model.caughtUp && model.projections == 2)
}

/// A replay holds its rows until it is in, so a send it records stays on
/// screen until then: gone earlier, it would vanish before its row came.
/// A second disconnect before the replay is in must not lose or repeat it.
@MainActor
@Test
func aSendRecordedByAReplayStaysUntilItsRowShows() async throws {
    let receipts = Receipts()
    let model = session(receipts)
    model.send("same text", mode: .queue)
    await receipts.settle(posts: 1)
    let a = receipts.posted[0]

    model.receive(.disconnected)
    try model.receive(recordedInput(a, seq: 2))
    #expect(model.outgoing.map(\.id) == [a])
    #expect(userRows(model).isEmpty)

    model.receive(.disconnected)
    try model.receive(recordedInput(a, seq: 2))
    #expect(model.outgoing.map(\.id) == [a])

    model.receive(liveFrame())
    #expect(userRows(model) == [a])
    #expect(model.outgoing.isEmpty)
}

/// A sent message shows until its journal record shows as a row, in
/// whichever order the receipt and the record arrive: gone at the receipt,
/// it would vanish for the moment before its row came.
@MainActor
@Test(arguments: [true, false])
func aSendStaysUntilItsRowShows(receiptFirst: Bool) async throws {
    let receipts = Receipts()
    let model = session(receipts)
    model.send("same text", mode: .queue)
    await receipts.settle(posts: 1)
    let a = receipts.posted[0]

    if receiptFirst {
        receipts.deliver(a)
        while model.outgoing.first?.acknowledged != true {
            await Task.yield()
        }
        // taken by the server, nothing to retry, and still on screen.
        #expect(model.outgoing.map(\.id) == [a])
        #expect(model.outgoing.first?.failure == nil)
        #expect(userRows(model).isEmpty)
        try model.receive(recordedInput(a, seq: 2))
    } else {
        try model.receive(recordedInput(a, seq: 2))
        receipts.deliver(a)
        await Task.yield()
    }
    #expect(model.outgoing.isEmpty)
    #expect(userRows(model) == [a])
    #expect(receipts.posted == [a])
}

/// An acknowledged send that a reconnect's replay records leaves with the
/// replay's rows, like any other.
@MainActor
@Test
func anAcknowledgedSendLeavesWithAReplay() async throws {
    let receipts = Receipts()
    let model = session(receipts)
    model.send("same text", mode: .queue)
    await receipts.settle(posts: 1)
    let a = receipts.posted[0]
    receipts.deliver(a)
    while model.outgoing.first?.acknowledged != true {
        await Task.yield()
    }
    model.receive(.disconnected)
    try model.receive(recordedInput(a, seq: 2))
    #expect(model.outgoing.map(\.id) == [a])
    model.receive(liveFrame())
    #expect(model.outgoing.isEmpty)
    #expect(userRows(model) == [a])
}

/// The log starts over, shorter, without a send the last replay had
/// recorded: that send must not leave with no row to take its place.
@MainActor
@Test
func aResetForgetsWhatTheLastReplayRecorded() async throws {
    let receipts = Receipts()
    let model = session(receipts)
    model.send("same text", mode: .queue)
    await receipts.settle(posts: 1)
    let a = receipts.posted[0]

    model.receive(.disconnected)
    try model.receive(recordedInput(a, seq: 2))
    model.receive(.reset)
    model.receive(liveFrame())
    #expect(model.outgoing.map(\.id) == [a])
    #expect(userRows(model).isEmpty)
}

/// A refused message goes back to the draft whole: an image-only message
/// is not an empty one, and its images return with its words.
@MainActor
@Test
func aRefusedMessageIsTakenBackWithItsImages() async {
    let receipts = Receipts()
    let model = session(receipts)
    let photo = Attachment(ref: "blob-a", name: "a.jpg", mime: "image/jpeg")
    model.rememberDraftAttachments([photo], incarnation: "fixture")
    model.send("", mode: .queue, attachments: [photo])
    await receipts.settle(posts: 1)
    receipts.reject(receipts.posted[0])
    while model.outgoing.first?.failure == nil {
        await Task.yield()
    }
    #expect(model.outgoing.first?.rejected == true)
    let taken = model.takeBack(model.outgoing[0])
    #expect(taken?.attachments == [photo])
    #expect(model.outgoing.isEmpty)
}

/// A send whose receipt was lost may have arrived. It is not "not sent":
/// it cannot be taken back to become a second message under a new id, only
/// retried as itself, and the session's record settles it.
@MainActor
@Test
func anUnconfirmedSendIsRetriedAsItselfOrSettledByTheRecord() async throws {
    let receipts = Receipts()
    let model = session(receipts)
    model.send("same text", mode: .queue)
    await receipts.settle(posts: 1)
    let a = receipts.posted[0]
    receipts.lose(a)
    while model.outgoing.first?.failure == nil {
        await Task.yield()
    }
    #expect(model.outgoing.first?.rejected == false)
    #expect(model.takeBack(model.outgoing[0]) == nil)
    #expect(model.outgoing.map(\.id) == [a])

    // a retry sends the same id, not a new one.
    model.retry(model.outgoing[0])
    await receipts.settle(posts: 2)
    #expect(receipts.posted == [a, a])

    // the record of the first try arrives: one input, nothing left over.
    try model.receive(recordedInput(a, seq: 2))
    #expect(model.outgoing.isEmpty)
    #expect(userRows(model) == [a])
    receipts.deliver(a)
}

/// A gateway's error is not the server's word: the input may be recorded,
/// so it is never offered for edit, also not when a retry is refused.
@MainActor
@Test(arguments: [
    EvError(status: 504, code: "", message: "Gateway Timeout"),
    EvError(status: 408, code: "upstream_timeout", message: "read timed out"),
    EvError(status: 409, code: "upstream_error", message: "response lost"),
])
func aGatewayErrorLeavesDeliveryUnknown(gateway: EvError) async throws {
    let receipts = Receipts()
    let model = session(receipts)
    let id = model.send("run it", mode: .queue) ?? ""
    await receipts.settle(posts: 1)
    receipts.fail(id, with: gateway)
    while model.outgoing.first?.failure == nil {
        await Task.yield()
    }
    #expect(model.outgoing[0].rejected == false)
    #expect(model.takeBack(model.outgoing[0]) == nil)

    try model.retry(#require(model.outgoing.first))
    await receipts.settle(posts: 2)
    receipts.reject(id)
    while model.outgoing.first?.failure == nil {
        await Task.yield()
    }
    #expect(receipts.posted == [id, id])
    #expect(model.outgoing[0].rejected == false, "the first attempt may be the one recorded")
}

/// A composer rendered for A can be tapped after replay has moved to B
/// (or to idle). The outgoing request carries the original bound turn.
@MainActor
@Test(arguments: [false, true])
func aRenderedSteerKeepsItsTurn(afterSuccessor: Bool) async throws {
    let receipts = Receipts()
    let model = session(receipts)
    func receive(_ line: String) throws {
        try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(line.utf8))))
    }
    try receive(#"{"seq":1,"type":"turn.start","turn_start":{"id":"t1"}}"#)
    let target = SessionModel.InputTarget(.steer, runningTurn: model.state.runningTurn)
    try receive(#"{"seq":2,"type":"turn.end","turn_end":{"id":"t1","status":"done"}}"#)
    if afterSuccessor {
        try receive(#"{"seq":3,"type":"turn.start","turn_start":{"id":"t2"}}"#)
    }
    let id = try #require(model.send("this turn only", mode: target))
    await receipts.settle(posts: 1)
    #expect(receipts.turns == ["t1"])
    #expect(model.outgoing.first?.mode == .steer)
    receipts.deliver(id)
}

/// The event reader tolerates old or malformed payloads. An empty turn ID
/// cannot back a Steer Now control because the wire encoder omits it.
@MainActor
@Test
func aTurnWithoutAnIDRequiresExplicitQueue() async throws {
    let receipts = Receipts()
    let model = session(receipts)
    let line = #"{"seq":1,"type":"turn.start","turn_start":{}}"#
    try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(line.utf8))))
    #expect(!model.state.isRunning)
    #expect(model.send("this turn only", mode: .steer("")) == nil)
    let offered = SessionModel.InputTarget(.steer, runningTurn: model.state.runningTurn)
    #expect(model.send("this turn only", mode: offered) == nil)
    let id = try #require(model.send("next turn", mode: .queue))
    await receipts.settle(posts: 1)
    #expect(model.outgoing.first?.mode == .queue)
    #expect(receipts.turns == [nil])
    receipts.deliver(id)
}

/// A shell turn refuses steering while it is still running. The same
/// untyped conflict is all older servers send when the target did end.
@MainActor
@Test(arguments: [false, true])
func aGenericSteerConflictDoesNotQueueAnotherInput(afterTimeout: Bool) async throws {
    let receipts = Receipts()
    let model = session(receipts)
    let start = #"{"seq":1,"time":"2026-11-21T20:00:00Z","type":"turn.start","turn_start":{"id":"t1"}}"#
    try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(start.utf8))))
    let original = try #require(model.send("explain the output", mode: .steer("t1")))
    await receipts.settle(posts: 1)
    if afterTimeout {
        receipts.lose(original)
        while !model.failed(original) {
            await Task.yield()
        }
        model.retry(model.outgoing[0])
        await receipts.settle(posts: 2)
    }
    let attempts = receipts.posted.count
    receipts.fail(original, with: EvError(status: 409, code: "conflict", message: "a shell command cannot be steered"))
    while !model.failed(original), receipts.posted.count == attempts {
        await Task.yield()
    }
    #expect(receipts.posted == Array(repeating: original, count: attempts))
    #expect(model.outgoing.first?.rejected == !afterTimeout)
    if receipts.posted.count > attempts, let replacement = receipts.posted.last {
        receipts.deliver(replacement)
    }
}

private let turnEnded = EvError(status: 409, code: "conflict", message: "the turn ended", reason: "steer_turn_mismatch")

/// A steer whose turn ended first is not queued by itself: the refusal
/// speaks for the journal that answered, which may be a replacement of
/// the one steered. Nothing more is posted; the message stays, refused,
/// and Edit hands it back whole to be queued by the person.
@MainActor
@Test
func aMissedSteerIsNotQueuedByItself() async throws {
    let receipts = Receipts()
    let model = session(receipts)
    let start = #"{"seq":1,"time":"2026-11-21T20:00:00Z","type":"turn.start","turn_start":{"id":"t1"}}"#
    try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(start.utf8))))
    let steer = try #require(model.send("to the left", mode: .steer("t1")))
    await receipts.settle(posts: 1)
    receipts.fail(steer, with: turnEnded)
    while !model.failed(steer) {
        await Task.yield()
    }
    await settle()
    #expect(receipts.posted == [steer], "no queue was posted")
    let item = try #require(model.outgoing.first)
    #expect(item.rejected && item.failure == SessionModel.missedTurn)
    let back = try #require(model.takeBack(item))
    #expect(back.text == "to the left" && model.outgoing.isEmpty)
}

/// The steer's first answer was lost: it may be in the journal steered,
/// which another may have replaced since. Its retry is refused as a
/// missed turn by whichever journal answers. Still nothing is queued,
/// and the message stays, its delivery unknown, never edited into a
/// second copy.
@MainActor
@Test
func aMissedSteerAfterALostAnswerStaysUnconfirmed() async throws {
    let receipts = Receipts()
    let model = session(receipts)
    let start = #"{"seq":1,"time":"2026-11-21T20:00:00Z","type":"turn.start","turn_start":{"id":"t1"}}"#
    try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(start.utf8))))
    let steer = try #require(model.send("to the left", mode: .steer("t1")))
    await receipts.settle(posts: 1)
    receipts.lose(steer)
    while !model.failed(steer) {
        await Task.yield()
    }
    model.retry(model.outgoing[0])
    await receipts.settle(posts: 2)
    receipts.fail(steer, with: turnEnded)
    while !model.failed(steer) {
        await Task.yield()
    }
    await settle()
    #expect(receipts.posted == [steer, steer], "the same input twice, and no queue")
    let item = try #require(model.outgoing.first)
    #expect(item.uncertain && !item.rejected && item.text == "to the left")
    #expect(model.takeBack(item) == nil, "not handed back to be sent anew")
}

/// The feed holds the message a send put there: a send names it, and a
/// retry names it again.
@MainActor
@Test
func theHeldMessageFollowsTheSend() async throws {
    let receipts = Receipts()
    let model = session(receipts)
    #expect(model.sent == nil)
    let first = try #require(model.send("one", mode: .queue))
    #expect(model.sent == .init(id: first, revision: 1))
    await receipts.settle(posts: 1)
    receipts.lose(first)
    while !model.failed(first) {
        await Task.yield()
    }
    // failed: nothing is held for it. sent again: held once more.
    model.retry(model.outgoing[0])
    #expect(model.sent == .init(id: first, revision: 2))
    #expect(!model.failed(first))

    let start = #"{"seq":1,"time":"2026-11-21T20:00:00Z","type":"turn.start","turn_start":{"id":"t1"}}"#
    try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(start.utf8))))
    let steer = try #require(model.send("to the left", mode: .steer("t1")))
    #expect(model.sent == .init(id: steer, revision: 3))
    await receipts.settle(posts: 3)
    receipts.fail(steer, with: turnEnded)
    while !model.failed(steer) {
        await Task.yield()
    }
    #expect(receipts.posted.count == 3, "a missed steer is not sent again by the model")
}

/// A settings change that is accepted and cannot be read back keeps the
/// session's entry: the title and the model picker stay (#1287).
@Test @MainActor
func aChangeThatCannotBeReadBackKeepsTheEntry() async throws {
    // nothing listens here: the read after the change fails.
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let entry = try JSONDecoder().decode(
        SessionInfo.self,
        from: Data(#"{"id":"s","title":"Fix the flaky test","status":"idle","provider":"router","model":"m"}"#.utf8)
    )
    var sent: [Command] = []
    let model = SessionModel(client: client, id: "s", info: entry, submit: { sent.append($0) })
    fixtureLife(model)
    model.receive(liveFrame())
    await model.change(provider: "codex", model: "gpt-6.2-sol")
    #expect(sent.count == 1)
    #expect(model.error == nil)
    #expect(model.info != nil)
    #expect(model.title == "Fix the flaky test")
}

/// Previews are held for the draft's images and for those of the message
/// sent last, which a refusal gives back; not for images removed or sent
/// before that (#1293).
@Test
func previewsLiveAsLongAsTheirImageCanShow() {
    let all = ["a": 1, "b": 2, "c": 3, "d": 4]
    // a and b were sent last, c is in the draft, d was removed.
    #expect(Composer.kept(all, current: ["c"], restorable: ["a", "b"]) == ["a": 1, "b": 2, "c": 3])
    // the next message leaves: only its images can come back.
    #expect(Composer.kept(all, current: [], restorable: ["c"]) == ["c": 3])
    #expect(Composer.kept(all, current: [], restorable: []).isEmpty)
}

@MainActor @Test func settingsChangePinsDisplayedIncarnation() async throws {
    let client = EvClient(endpoint: Endpoint(baseURL: URL(string: "http://127.0.0.1:9")!, token: ""))
    var commands: [Command] = []
    let model = SessionModel(client: client, id: "s", info: nil, submit: { commands.append($0) })
    model.supportsSessionInputs = true
    let event = #"{"seq":1,"type":"session","session":{"id":"s","incarnation":"shown"}}"#
    model.receive(.event(try JSONDecoder().decode(Event.self, from: Data(event.utf8))))
    await model.change(model: "new")
    let command = try #require(commands.first)
    let body = try #require(JSONSerialization.jsonObject(with: JSONEncoder().encode(command)) as? [String: Any])
    #expect(body["expected_incarnation"] as? String == "shown")
}
