# Starting a text session

An unchanged Start in the same composer can retry on its original machine
without creating two sessions. Success opens the captured prompt and consumes
only its draft revision. Two detail models following the same Start handoff can
send its first prompt twice over the network, but the session journal should
contain it once. These are safety properties. Neither model promises that a
machine answers, a repository can be prepared, or a turn runs.

## Create, retry, and consume

[SessionStart.tla](SessionStart.tla) separates transmission, durable admission,
receipt, and Open. The composer owns the frozen request, attempt key, and draft
revision. The server owns the journal. Each entry of `sessions` represents one
durable journal on one machine. An absent reply cannot remove an entry.

| Action | Implementation boundary |
| --- | --- |
| `Send`, `Edit` | [Attempt.next, Attempt.confirms, and DraftField](../../apps/ios/EvMobile/SessionList/Attempt.swift) freeze the machine, ID, and first request and number text edits. Another automatic machine choice can coincide with retry. |
| `Admit`, `LateAdmit` | [SessionManager admission](../../crates/ev-session/src/lib.rs) serializes creation per ID. A timed-out transmission can still arrive after a retry. Multiple outstanding transmissions of an identical key collapse to one possible journal. |
| `Timeout`, `Gateway`, `Refuse` | [NewSessionView.create](../../apps/ios/EvMobile/SessionList/NewSessionView.swift) settles the error before another Start. An intermediary error, including a 408 with its own JSON code, cannot prove rejection. Once any transmission is uncertain, a later refusal of a retry cannot release its key. |
| `PreparationFailed`, `Lookup` | [Volume preparation](../../crates/ev-session/src/volumes.rs) writes a session header before filling the volume. A typed error frame can occur on either side of that write. Only a typed absence from a lookup on the original machine, after this create has finished and with no previous ambiguous transmission, releases the key. A failed lookup preserves it. |
| `Receipt`, `Open` | [NewSessionView.start and the delayed Open button](../../apps/ios/EvMobile/SessionList/NewSessionView.swift) carry the original draft. Typing can continue between receipt and Open. |

The exhaustive bounds are two machine names, two interchangeable fresh IDs,
and three revisions (`A`, `B`, `A`). An ID released after a definite refusal
has no in-flight transmission. Two names therefore suffice to distinguish the
old from a fresh ID. UUID collisions, a different client using the same ID,
server deletion or restoration from backup, and relaunch of the composer are
outside these bounds. Lookup assumes the original server's session-by-ID read
reflects its completed create. The HTTP client trusts the configured endpoint and routing layer to preserve EV's own status/code pairs and its session-specific 404. An intermediary that impersonates those EV replies breaks this contract. Unrecognized responses retain the frozen request. Successful plain and preparation responses must name the requested ID before Open. The model holds the choice of project, source,
and kind fixed. A deliberate change can start a different session. Existing
Swift tests cover setting and permission confirmation, changed intents, and
voice Start, which sends no first prompt.

With `gateway`, TLC finds five steps: send ID 1, admit it, receive the
gateway error, send ID 2, admit it. With `preparation`, a typed error after
volume admission replaces the gateway error in the same trace. Both behaviors
occur under the pre-fix policy. The other switches release the key after a
later refusal, allocate a fresh ID, reroute, accept a different session ID, open current text, or clear by
text equality. In the last case a second `A` is silently consumed.

## Hand the first input to the session

[SessionStartHandoff.tla](SessionStartHandoff.tla) starts after successful
create. It models one immutable text prompt, two possible owners of the same
Started destination, a channel that can delay delivery, and a journal sequence bounded at two entries. Two entries expose both a duplicate ID and a second ID for the same prompt. A newly built model stages an input;
only a follow dispatches it. Delivery can outlive its model. Losing a receipt
allows another send. Neither event reverses the durable append.

The Start keeps its first input under one ID in
[FirstInputs](../../apps/ios/EvMobile/SessionList/FirstInputs.swift) and
carries that ID in `Started.input`; every
[SessionModel](../../apps/ios/EvMobile/SessionDetail/SessionModel.swift)
built for the destination stages the input under it. The server's
[session-scoped input index and append](../../crates/ev-session/src/lib.rs)
return the receipt for an exact resubmission. Other messages still receive
fresh IDs. The `doubleAppend` switch demonstrates that a stable ID alone cannot prevent a server appending the same input twice. The `perModel` switch recovers the previous behavior: follow,
admit input 1, rebuild the same destination, follow, admit input 2. Ordinary
view redraws can reuse the same retained model. The counterexample requires
two distinct instances to follow the same destination.

The route, session ID, text, and original server-side journal incarnation survive the modeled reconstruction. Purging and recreating that ID gives the server a new input index. A delayed command can then reach the replacement session. Losing the
process after create and before first dispatch is outside this model:
FirstInputs keeps the text on disk until the journal or a refusal settles it,
and [SessionModel+First](../../apps/ios/EvMobile/SessionDetail/SessionModel+First.swift)
offers an unsent one after relaunch ([#1566](https://github.com/cirocosta/ev/issues/1566),
[FirstInputTests](../../apps/ios/EvMobileTests/FirstInputTests.swift)). The
checks establish at-most-once admission within the stated lifetime.

## Run the checks

From the repository root with `TLA2TOOLS` pointing to the checker jar:

```sh
specs/github/check.sh "$PWD"/specs/sessions/SessionStart*.cfg
```

TLC 2.19 (revision `5a47802`) exhausts 918 guarded create states and 17
guarded handoff states with one worker. Each mutation checks the same invariants
and bounds as its guarded counterpart. The runner requires its named violation.
[SessionStartBoundaryTests.swift](../../apps/ios/EvMobileTests/SessionStartBoundaryTests.swift)
exercises the Swift attempt decision at the error boundary
(`aGatewayErrorKeepsTheAdmittedStart`, `aRepositoryRefusalChecksTheOriginalSession`)
and the identity placed in the first outgoing command when the destination
is rebuilt (`rebuildingAStartedDestinationKeepsItsFirstInput`).
[SessionStartResponseTests.swift](../../apps/ios/EvKit/Tests/EvKitTests/SessionStartResponseTests.swift)
refuses a create reply that names another session.
