@testable import ev
import EvKit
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
