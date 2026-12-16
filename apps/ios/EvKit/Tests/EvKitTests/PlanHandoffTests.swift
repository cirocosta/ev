@testable import EvKit
import Foundation
import Testing

private let lost = URLError(.networkConnectionLost)
private let stale = EvError(status: 409, code: "conflict", message: "the plan changed")

private func first() -> PlanHandoff {
    PlanHandoff.attempt(after: nil, version: "v1", content: "# Plan", id: { "x" })
}

/// A lost answer leaves the outcome unknown, and what is sent again is
/// the very same input: its id, the revision and the text that were read,
/// whatever the draft holds by then. Reading the plan again mints nothing.
@Test func aHandoffWhoseAnswerWasLostIsSentAgainAsItself() throws {
    var handoff = first()
    #expect(handoff.phase == .sending && handoff.isPending)
    handoff.answered("x", error: lost)
    #expect(handoff.phase == .unconfirmed && handoff.isPending)

    // the sheet reopened on a newer draft: still the unresolved attempt.
    let again = PlanHandoff.attempt(after: handoff, version: "v2", content: "# Newer", id: { "y" })
    #expect(again.id == "x" && again.version == "v1" && again.content == "# Plan" && again.phase == .sending)
    #expect(try json(again.command) == json(first().command))
    #expect(try json(again.command)["id"] == .string("x"))

    // the server finds the input it recorded: one transition, to settled.
    handoff = again
    handoff.answered("x")
    #expect(handoff.phase == .settled && !handoff.isPending)
}

/// The journal owns acceptance: its record settles the attempt before the
/// answer, and an answer that then fails takes nothing back.
@Test func theJournalSettlesAHandoffBeforeItsAnswer() {
    var handoff = first()
    // another input is not this one.
    handoff.recorded("other")
    #expect(handoff.phase == .sending)
    handoff.recorded("x")
    #expect(handoff.phase == .settled)
    handoff.answered("x", error: lost)
    #expect(handoff.phase == .settled)
    handoff.answered("x", error: stale)
    #expect(handoff.phase == .settled)

    // and after a lost answer, while nothing is being sent.
    handoff = first()
    handoff.answered("x", error: lost)
    handoff.recorded("x")
    #expect(handoff.phase == .settled)
}

/// A request that never reached the server is sent again under the same
/// id and admitted then; the server's own refusal ends the attempt, and
/// the next review is a new input.
@Test func aRefusalEndsTheAttemptAndALostRequestDoesNot() {
    var handoff = first()
    handoff.answered("x", error: lost)
    handoff = PlanHandoff.attempt(after: handoff, version: "v1", content: "# Plan", id: { "y" })
    #expect(handoff.id == "x")
    handoff.answered("x")
    #expect(handoff.phase == .settled)

    // a stale revision: refused, nothing recorded, nothing to retry.
    handoff = first()
    handoff.answered("x", error: stale)
    #expect(handoff.phase == .refused("The plan changed.") && !handoff.isPending)
    let fresh = PlanHandoff.attempt(after: handoff, version: "v2", content: "# Newer", id: { "y" })
    #expect(fresh.id == "y" && fresh.version == "v2" && fresh.content == "# Newer")
    // a gateway's error is not the server's word.
    handoff = first()
    handoff.answered("x", error: EvError(status: 502, code: "", message: "bad gateway"))
    #expect(handoff.phase == .unconfirmed)
    // an answer for another input changes nothing.
    handoff.answered("y")
    #expect(handoff.phase == .unconfirmed)
    // a settled attempt is done: accepting a later plan is a new input.
    handoff.recorded("x")
    #expect(PlanHandoff.attempt(after: handoff, version: "v3", content: "c", id: { "z" }).id == "z")
}

/// send x, time out, send x again; the first commits while the second
/// is refused before the server looks for x (a 401 is checked first).
/// the refusal proves nothing: x stays unconfirmed, with the reason to
/// show, the next attempt is x again, and the journal's record of x
/// settles it (#1422).
@Test func aRefusedRetryKeepsTheHandoffUnconfirmed() {
    var handoff = first()
    handoff.answered("x", error: URLError(.timedOut))
    handoff = PlanHandoff.attempt(after: handoff, version: "v1", content: "# Plan", id: { "y" })
    handoff.answered("x", error: EvError(status: 401, code: "unauthorized", message: "missing or wrong token"))
    #expect(handoff.phase == .unconfirmed && handoff.isPending)
    #expect(handoff.refusal == "Missing or wrong token.")

    let again = PlanHandoff.attempt(after: handoff, version: "v2", content: "# Newer", id: { "y" })
    #expect(again.id == "x" && again.version == "v1" && again.content == "# Plan")
    #expect(again.refusal == nil, "a new send has no answer yet")
    handoff.recorded("x")
    #expect(handoff.phase == .settled)
}

@Test func aDiscardedHandoffRequiresANewIdentity() {
    var handoff = first()
    handoff.answered("x", error: lost)
    handoff.discarded("x")
    #expect(handoff.phase == .discarded)
    #expect(handoff.disposition == .discarded)
    #expect(!handoff.isPending)
    handoff.answered("x")
    handoff.recorded("x")
    #expect(handoff.phase == .discarded)
    let fresh = PlanHandoff.attempt(after: handoff, version: "v1", content: "# Plan", id: { "new" })
    #expect(fresh.id == "new")
}

@Test func handoffPreservesTerminalDispositionAgainstLateQueue() {
    var handoff = first()
    handoff.observed("x", status: .delivered)
    handoff.recorded("x")
    #expect(handoff.disposition == .delivered)
    #expect(handoff.phase == .settled)
}
