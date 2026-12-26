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
    private(set) var takeControls: [Bool] = []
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
        case let .submitGuarded(sent, text, mode, attached, turn, life, takeControl):
            id = sent
            turns.append(turn)
            planRevisions.append(nil)
            incarnations.append(life)
            takeControls.append(takeControl)
            texts.append(text)
            images.append(attached)
            modes.append(mode)
            selectedModes.append(nil)
            planLineages.append(nil)
        case let .submitPlanGuarded(sent, text, mode, attached, turn, lineage, life, selected, takeControl):
            id = sent
            turns.append(turn)
            planRevisions.append(nil)
            incarnations.append(life)
            takeControls.append(takeControl)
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
    func settle(posts count: Int, sourceLocation: SourceLocation = #_sourceLocation) async {
        if await !waitForDelivery({ self.posted.count >= count }) {
            Issue.record("Expected \(count) posts, received \(posted.count).", sourceLocation: sourceLocation)
        }
    }
}

/// Wait for an observed state, with a deadline so a missing event fails the test.
@MainActor
func waitForDelivery(_ ready: () -> Bool) async -> Bool {
    let deadline = ContinuousClock.now + .seconds(3)
    while !ready(), ContinuousClock.now < deadline {
        try? await Task.sleep(for: .milliseconds(10))
        if Task.isCancelled {
            return false
        }
    }
    return ready()
}

@MainActor
func requireFailure(
    _ model: SessionModel,
    _ id: String,
    sourceLocation: SourceLocation = #_sourceLocation
) async throws {
    try #require(await waitForDelivery { model.failed(id) }, "input did not fail", sourceLocation: sourceLocation)
}

@MainActor
func session(_ receipts: Receipts, pairingAvailable: @escaping () -> Bool = { true }) -> SessionModel {
    let client = EvClient(endpoint: Endpoint(baseURL: URL(string: "http://127.0.0.1:9")!, token: ""))
    let model = SessionModel(
        client: client, id: "s", info: nil, submit: receipts.submit, pairingAvailable: pairingAvailable
    )
    // a session in use has replayed its log: rows follow each record.
    fixtureLife(model)
    model.receive(.named("l"))
    model.receive(liveFrame())
    return model
}

func fixtureInfo(id: String = "s") -> SessionInfo {
    let line = #"{"id":"\#(id)","incarnation":"fixture"}"#
    guard let info = try? JSONDecoder().decode(SessionInfo.self, from: Data(line.utf8)) else {
        fatalError("invalid session fixture")
    }
    return info
}

private func fixtureEvent(_ line: String) -> Event {
    guard let event = try? JSONDecoder().decode(Event.self, from: Data(line.utf8)) else {
        fatalError("invalid event fixture")
    }
    return event
}

/// A capable server and the session life its feed names.
@MainActor
func fixtureLife(_ model: SessionModel, incarnation: String = "fixture") {
    model.supportsSessionInputs = true
    let line = #"{"type":"session","session":{"id":"s","incarnation":"\#(incarnation)"}}"#
    model.receive(.event(fixtureEvent(line)))
}

@MainActor
func fixtureReady(_ model: SessionModel, incarnation: String = "fixture") {
    fixtureLife(model, incarnation: incarnation)
    model.receive(liveFrame())
}

/// The frame a server sends once the replay of the log is in.
func liveFrame() -> EvClient.StreamElement {
    let line = #"{"type":"live","live":{"text":"","controller":""}}"#
    return .event(fixtureEvent(line))
}

func recordedInput(_ id: String, seq: UInt64) throws -> EvClient.StreamElement {
    let line = #"{"seq":\#(seq),"time":"2026-11-21T20:00:00Z","type":"input","#
        + #""input":{"id":"\#(id)","text":"same text","mode":"queue"}}"#
    return try .event(JSONDecoder().decode(Event.self, from: Data(line.utf8)))
}
