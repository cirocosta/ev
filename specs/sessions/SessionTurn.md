# Retrying steering input

A person sends one message to steer the running turn. The app may queue
that message for a later turn when the server confirms that it missed its
target. A lost response, an ordinary conflict, or a delayed transcript
alone cannot authorize another input ID.

| Action | Owner and implementation |
| --- | --- |
| `Post(1)`, `Post(2)` | The phone's [SessionModel](../../apps/ios/EvMobile/SessionDetail/SessionModel.swift) takes the turn ID captured by the displayed composer, creates the input ID and fixes the mode, text and attachments. Retry resends that request. |
| `Admit`, `EndTurn` | [Session::submit](../../crates/ev-session/src/lib.rs) checks recorded IDs, validates the target turn and appends under the same owner lock that ends turns. A shell turn can refuse a steer while still running. |
| `Timeout`, `Gateway`, `Deny`, `Receive`, `Observe` | HTTP completion and journal replay arrive independently. A proxy can forward an input and return an error with its own JSON code. The retry can be refused before looking up that ID. An observed input can settle the outgoing item. |
| `TakeBack`, `Post(3)` | After a definitive refusal with no earlier unknown attempt, the person can take back the input and submit again under a fresh ID. Separately, after an explicit turn mismatch, the person can queue the input unbound under a fresh ID; the phone does not do so by itself, as the refusal speaks only for the journal that answered, and the model leaves journal replacement out. The [command contract](../../docs/http-api-commands.md#inputsubmit) specifies the optional reason on a 409 conflict. |

The bounded check starts with the composer showing a model or shell turn
A. The server can advance from A through idle to B before the tap or the
POST. It explores one initial steer, one same-content retry and one
replacement. The target ID was observed running and is never reused. The
successor is a model turn. A later shell turn can still return a generic
refusal, for which the app retains the input. Other failures can leave a
request unknown or refused. The model checks journal admission, before
delivery to a model. An accepted steer can subsequently be discarded
unread. The owner is assumed to publish a durably appended record or
recover it before checks proceed. Torn disk writes and repair, crash
recovery of pending client sends, server replacement and liveness are
outside these bounds.

The phone recognizes the status/code pairs of its session write routes and
treats unrecognized pairs and timeouts as ambiguous. It trusts a
recognized EV refusal to come from its server. An intermediary that
impersonates the server's own refusal is outside that assumption.
The same receipt classification protects both queue and steer submissions.

The model starts with a nonempty target. The phone omits the steering
control when a malformed turn-start event has no ID and refuses to send
an explicitly empty steering target. The Swift test
`aTurnWithoutAnIDOffersOnlyQueue` exercises that decoding boundary.

| Config | Shortest counterexample or result |
| --- | --- |
| `SessionTurn.cfg` | At most one durable input for one Send, no queue admission while its target is still running, and every admitted steer addresses the displayed turn. |
| `.conflict.cfg` | The shell turn refuses steering. The phone treats a generic 409 as a mismatch and posts a fresh queue. The server admits it while the shell still runs. |
| `.reread.cfg` | A ends after rendering and before the tap. Rereading the live turn sends an unbound steer or retargets it to B. |
| `.appendReplay.cfg` | A lost reply is retried with the same ID. A server that appends a second record on replay admits the request twice. |
| `.gateway.cfg` | A proxy returns a coded HTTP error for the original POST. Treating it as a refusal permits Take Back and another Send. Both inputs can reach the journal. |
| `.forget.cfg` | The original is accepted and its receipt lost. Credentials expire before the retry. Taking that later refusal as proof of absence permits a second admission. |
| `.fresh.cfg` | The server appends a steer. The reply is lost. Retrying it under a fresh ID records a second input. |
| `.lateDedupe.cfg` | A steer is recorded and its receipt is lost. The turn ends before the retry reaches admission. Checking the turn before the recorded ID produces a false mismatch and a second journaled input. |
| `.replacement.cfg` | Reachability witness with the correct guards. The target ends before admission and the phone successfully queues a replacement. |

The old iOS branch on every 409 conflict is the `conflict` variant.
[OutgoingTests](../../apps/ios/EvMobileTests/OutgoingTests.swift) exercise
a tap after A ends or B starts, first-attempt and post-timeout generic
refusals, same-ID retry, and the typed mismatch that permits replacement.
The
[session tests](../../crates/ev-session/src/peers/tests/stops.rs) exercise
an original arriving too late and an exact retry after an earlier
admission. The [HTTP tests](../../crates/ev-server/src/api/tests.rs)
check the mismatch at the command endpoint.
