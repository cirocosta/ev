# Answering a session question or approval

A phone answering Q1 must never answer Q2. A stale, malformed, refused or
replayed decision must leave the other client's control alone. A fresh local
decision may take control when the server records it. The server owns the
journal and the live controller. The phone sees a stream or a list snapshot,
its HTTP reply, and sometimes only a timeout.

Before #1500, a refusal with `not_controller` made the phone send an
unconditional claim before retrying the decision. Desk could answer Q1
between the refusal and the claim. The server then refused the stale answer
while the phone kept control. The `split` configuration models that path.
The phone now never follows a decision with a claim: on a server with
`decision-take-control-v1` it resends the decision with `take_control`, and
elsewhere the refusal is the answer and Take Control is the person's own act.
Sources: [detail commands](../../apps/ios/EvMobile/SessionDetail/SessionCommands.swift),
[list commands](../../apps/ios/EvMobile/SessionList/SessionsModel.swift),
[EvKit transport](../../apps/ios/EvKit/Sources/EvKit/Client.swift) and
[session authority](../../crates/ev-session/src/lib.rs).

The guarded configuration models the local protocol proposed in
[#1500](https://github.com/cirocosta/ev/issues/1500). Check eligibility, the
pending ID and the payload under the owner lock. On a fresh decision, append
durably before publishing a transfer. On a matching receipt, acknowledge the
recorded outcome without emitting a new control frame. The server change in
[#1529](https://github.com/cirocosta/ev/pull/1529) implements this as an opt-in
command. The model treats answers with the same ID and answers array, or
approvals with the same ID and approval bit, as the same outcome. Receipts do
not establish who sent an operation or whether a withdrawal reason matched.

## What TLC exercises

One session, two clients, two successive item IDs, two valid choices, a
malformed answer and one retry suffice. The phone can tap its last observation
at any time. Desk can reclaim control or resolve an item between requests.
Closing can fence fresh mutations while the pending ID remains visible.
A pre-append refusal leaves no record. A lost success reply leaves a record.
A process crash after append loses transient ownership. A failed sync can
instead leave a surviving line and a stale in-memory fold while Desk retains
control. `Repair` reconciles that line before the retry can proceed.

| Configuration | First decisive interleaving |
| --- | --- |
| `split` | Tap Q1, get `not_controller`, claim. The control frame precedes any phone decision. |
| `retarget` | Desk answers Q1, Q2 opens. The stale Q1 response records a decision for Q2. |
| `reclaim` | Desk answers Q1. The phone repeats the same outcome and transfers control on a receipt. |
| `anyReceipt` | The phone receives success for a Q1 payload different from the recorded outcome. |
| `duplicate` | A matching response to a settled Q1 appends a second decision. |
| `unfenced` | Closing begins with Q1 pending. A fresh phone response commits after the admission fence. |
| `repairWitness` | A sync fails after the line is written. The phone retries, repair discovers the decision, and the matching receipt succeeds with Desk still in control. |

`OnlyNewDecisionTransfers` compares adjacent states. Becoming controller or
publishing a phone control frame requires a journal append in that transition.
`ClosedRefusesNewDecisions` checks the durable boundary. The state invariants
inspect journal IDs, duplicate records, and the outcome behind a successful
receipt. The witness deliberately violates an additional negated reachability
invariant in the guarded model. No fairness or eventual-delivery assumption
is required for these safety checks.

This model assumes a live server serializes local append and publication,
unique pending IDs, and one awaited client request at a time. A surviving
failed-sync line is represented in the journal immediately, even while the
fold still shows the old item. Repair abstracts recovery already qualified for
that decision. Unrelated failed writes, delegated approvals that drop the
parent lock during child I/O, and a client that cannot negotiate the new
capability have separate admission paths.

[InterruptControlTests](../../apps/ios/EvKit/Tests/EvKitTests/InterruptControlTests.swift)
drive the real HTTP retry: `aGatewayErrorIsNotARefusal`,
`aDecisionWithoutTheCapabilityIsNotClaimed`,
`aStaleGuardedDecisionChangesNoController` and
`aRefusedDelegatedDecisionIsNotClaimed`. [ArchiveMenuTests](../../apps/ios/EvMobileTests/ArchiveMenuTests.swift)
`takeControlClaimsOnceAndReplaysNoDecision` covers the person's own claim.
[Server regressions](../../crates/ev-session/src/tests/retries.rs)
`decision_take_control_only_claims_for_a_fresh_durable_decision` and
`stale_takeovers_do_not_repair_unrelated_writes` exercise transfers, frames,
receipts, sync failure, restart and a refusal to repair an unrelated write.
