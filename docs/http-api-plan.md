# Submit input in Plan mode

Send both commands to `POST /v1/sessions/{id}/commands` using the same
session and client. Start with an idle session and enter
[Plan mode](ev-view/planning.md) using
[`planning.set`](http-api-commands.md#planningset):

```json
{"type":"planning.set","enabled":true}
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
{"type":"input.submit_plan","lineage":"9c3baf657eb3f3ca0b1b48b849ed5510","input":{"id":"0123456789abcdef0123456789abcdef","mode":"queue","text":"Draft the implementation plan"}}
```

The owner checks `lineage` against the journal. It does not use the receipt's
`seq` as a precondition. For a new input, choose the guard that expresses
the intended action.

- The example omits `expected_planning`. It requires Plan mode to be active
  at admission. Once Plan mode ends, a fresh request of this form gets `409`.
- For a draft staged while changing modes, include `expected_planning`
  (`true` for Plan, `false` for Go) alongside `lineage` and set `input.mode`
  to `queue`. This compares the current selection, including a pending change.
  A matching selection admits the draft even before the change takes effect.
  A mismatch returns `409`. Older servers can reject this field with `400`.
  Keep the guard and update the server.

After an uncertain reply, retry with the same lineage, input ID, payload,
and guard. The server recovers an accepted input before checking the current
selection. An exact retry can return `200` after Plan mode ends without adding
a second input. A different lineage returns `409` even for an accepted ID.
Never replace the lineage or input ID to recover an uncertain submit.
