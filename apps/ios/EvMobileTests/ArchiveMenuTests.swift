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
    let replaced = SessionMenu.archiveLife(feed: "A", replayed: true, info: try info("B"))
    #expect(replaced == .refused(SessionMenu.replacedMessage), "visible A, metadata B: no archive")
    #expect(SessionMenu.archiveLife(feed: "A", replayed: true, info: try info("A")) == .life("A"))
    #expect(SessionMenu.archiveLife(feed: "", replayed: true, info: try info("")) == .life(nil))
    let unnamedFeed = SessionMenu.archiveLife(feed: "", replayed: true, info: try info("B"))
    #expect(unnamedFeed == .refused(SessionMenu.replacedMessage))
    if case .life = SessionMenu.archiveLife(feed: "A", replayed: false, info: try info("A")) {
        Issue.record("not before the feed is in")
    }
    if case .life = SessionMenu.archiveLife(feed: "A", replayed: true, info: nil) {
        Issue.record("not before the metadata is in")
    }
}
