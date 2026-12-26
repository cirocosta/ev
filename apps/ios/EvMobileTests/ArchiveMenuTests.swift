@testable import ev
import EvKit
import Foundation
import Testing

/// A confirmed stop of subagents archives with the turn of the attempt
/// that found them. The person cancelled a question about a running turn,
/// the session went idle, and the next attempt found subagents: the
/// confirmation sends the idle precondition, not the cancelled turn.
@Test func confirmingSubagentsUsesTheAttemptsTurn() {
    let stop = StopChildren(incarnation: "i1", children: ["c1"])
    let idle = SessionMenu.confirmation(SessionMenu.Blocked(stop: stop, turn: ""))
    #expect(!idle.stoppingTurn && idle.turn == nil)
    let running = SessionMenu.confirmation(SessionMenu.Blocked(stop: stop, turn: "t7"))
    #expect(running.stoppingTurn && running.turn == "t7")
    #expect(SessionMenu.legacyMessage(0) == "1 subagent still running. Stop them from the session first, then archive.")
}

/// The page shows A's feed; the first metadata to arrive names B under the
/// same id. Archive is refused there, so no archive is sent, and B is not
/// pinned (#1564). Only matching lives arm it; an older session with no
/// life archives as before; nothing before the feed is in.
@Test func archiveFollowsTheFeedShownNotLateMetadata() throws {
    func info(_ life: String) throws -> SessionInfo {
        let json = #"{"id":"s","status":"idle","updated":"2026-11-21T20:00:00Z","incarnation":"\#(life)"}"#
        return try JSONDecoder().decode(SessionInfo.self, from: Data(json.utf8))
    }
    let replaced = try SessionMenu.archiveLife(feed: "A", replayed: true, info: info("B"))
    #expect(replaced == .refused(SessionMenu.replacedMessage), "visible A, metadata B: no archive")
    #expect(try SessionMenu.archiveLife(feed: "A", replayed: true, info: info("A")) == .life("A"))
    #expect(try SessionMenu.archiveLife(feed: "", replayed: true, info: info("")) == .life(nil))
    let unnamedFeed = try SessionMenu.archiveLife(feed: "", replayed: true, info: info("B"))
    #expect(unnamedFeed == .refused(SessionMenu.replacedMessage))
    if case .life = try SessionMenu.archiveLife(feed: "A", replayed: false, info: info("A")) {
        Issue.record("not before the feed is in")
    }
    if case .life = SessionMenu.archiveLife(feed: "A", replayed: true, info: nil) {
        Issue.record("not before the metadata is in")
    }
}

/// A decision refused for control, by another client's hold or a delegated
/// approval, says so in the words that bring Take Control (#1500); any
/// other failure says what it was.
@MainActor @Test func aControlRefusalOffersTakeControl() {
    let held = EvError(status: 409, code: "not_controller", message: "another client controls this session")
    let delegated = EvError(
        status: 409, code: "conflict", message: "take control explicitly before deciding a delegated approval"
    )
    #expect(SessionModel.saying(held)?.summary == SessionModel.controlRefusal)
    #expect(SessionModel.saying(delegated)?.summary == SessionModel.controlRefusal)
    let stale = EvError(status: 409, code: "conflict", message: "answer for a question that does not wait")
    #expect(SessionModel.saying(stale)?.summary != SessionModel.controlRefusal)
}

/// Take Control is one claim, however often it is tapped while the first
/// is out, and the decision the person was refused is not sent again on
/// their behalf: they decide again themselves (#1500).
@MainActor @Test func takeControlClaimsOnceAndReplaysNoDecision() async throws {
    let held = HeldCommands()
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let model = SessionModel(client: client, id: "s", info: nil, submit: held.submit)
    fixtureLife(model)
    model.receive(liveFrame())
    let first = Task { await model.takeControl() }
    while held.sent.isEmpty {
        await Task.yield()
    }
    #expect(model.claiming)
    #expect(await model.takeControl() == nil, "a second tap while the first is out")
    held.release()
    #expect(await first.value == nil)
    #expect(!model.claiming)
    #expect(held.sent == ["control.claim"], "one claim, and no decision sent again")
}

@MainActor
private final class HeldCommands {
    private(set) var sent: [String] = []
    private(set) var bodies: [String] = []
    private var waiting: CheckedContinuation<Void, Never>?

    func submit(_ command: Command) async throws {
        let body = (try? JSONEncoder().encode(command)).flatMap { String(data: $0, encoding: .utf8) } ?? ""
        bodies.append(body)
        sent.append(body.contains("control.claim") ? "control.claim" : body)
        await withCheckedContinuation { waiting = $0 }
    }

    func release() {
        waiting?.resume()
        waiting = nil
    }
}

@MainActor @Test func explicitControlPinsDisplayedIncarnation() async throws {
    let held = HeldCommands()
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://127.0.0.1:9")), token: ""))
    let model = SessionModel(client: client, id: "s", info: nil, submit: held.submit)
    model.supportsSessionInputs = true
    let event = #"{"seq":1,"type":"session","session":{"id":"s","incarnation":"shown"}}"#
    try model.receive(.event(JSONDecoder().decode(Event.self, from: Data(event.utf8))))
    let task = Task { await model.takeControl() }
    for _ in 0 ..< 1000 where held.sent.isEmpty {
        try await Task.sleep(for: .milliseconds(1))
    }
    #expect(held.sent.count == 1)
    #expect(held.bodies.first?.contains(#""expected_incarnation":"shown""#) == true)
    held.release()
    #expect(await task.value == nil)
}
