# Guard queued input by selected mode

Send both commands to `POST /v1/sessions/{id}/commands` using the same
session and client. Start with an idle session and enter
[Plan mode](ev-view/planning.md) using
[`planning.set`](http-api-commands.md#planningset):

```json
{"type":"planning.set","enabled":true,"expected_incarnation":"incarnation-from-session-entry"}
```

The server returns `200` with a receipt, for example:

```json
{"seq":2,"lineage":"9c3baf657eb3f3ca0b1b48b849ed5510"}
```

`seq` is the journal high-water mark at handling time, not the sequence of a
particular append. `lineage` identifies the owner journal that accepted the
transition and matches the event stream's `X-Ev-Lineage` header for that journal.
Use the actual receipt's `lineage` in `input.submit_plan`, along with a new,
client-chosen input ID. The nested `input` uses the same JSON shape as
[`input.submit`](http-api-commands.md#inputsubmit), but accepts only ordinary
input with nonblank text or at least one attachment. Omit `implementation`,
`plan_revision`, `review`, `resume`, and `voice`; do not set `compact` to `true`.
For example:

```json
{"type":"input.submit_plan","lineage":"9c3baf657eb3f3ca0b1b48b849ed5510","expected_planning":true,"input":{"id":"0123456789abcdef0123456789abcdef","mode":"queue","text":"Draft the implementation plan","expected_incarnation":"incarnation-from-session-entry"}}
```

The incarnation checks require `session-inputs-v3` and an incarnation in the
session entry. For older peers, see [input recovery](http-api-session-recovery.md#recover-input).

The owner checks `lineage` against its journal. The receipt sequence is a
high-water mark, so it does not identify a particular activation of Plan mode.
For queued ordinary drafts, including a draft sent from an idle session,
set `expected_planning` to the selected mode: `true` for Plan, `false` for
Go. The field belongs beside `lineage`, not inside `input`. Use the lineage
from the current journal, such as the `planning.set` receipt or the event
stream's `X-Ev-Lineage` header. The owner compares the selection, including
a pending mode change. A matching selection admits the draft before that
change takes effect. A mismatch returns `409`. The guard checks the current
selection, not a particular activation of that mode.

`expected_planning` requires `input.mode` set to `queue`. A `steer` with this
guard returns `400`. An explicit steer uses `input.submit` with the current
turn and incarnation guard instead, without a planning-selection guard.
Omitting `expected_planning` from `input.submit_plan` requires Plan mode
to be active at admission, so that form cannot guard a Go draft.
To request takeover with a fresh guarded draft, put `take_control: true`
inside `input` with `expected_incarnation`. The server transfers control only
if it admits that draft; a stale Plan selection or lineage does not take
control. See [input recovery](http-api-session-recovery.md#recover-input).
If the server lacks `session-inputs-v3`, keep the draft and upgrade the server.

After an uncertain reply, preserve the same lineage, input ID, payload,
and guard for any retry. Check the original owner before retrying; a fresh
takeover request can still transfer control if the first did not arrive. The server recovers an accepted input before checking the current
selection. An exact retry can return `200` after Plan mode ends without adding
a second input or taking control again. A different lineage returns `409`
even for an accepted ID.
Never replace the lineage or input ID to recover an uncertain submit.
