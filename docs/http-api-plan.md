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

Lineage guards the owner journal, not a particular activation of Plan mode.
The submit does not use the receipt's `seq` as a precondition. For a draft
staged while changing modes, include `expected_planning` (`true` for Plan,
`false` for Go) and set `input.mode` to `queue`. A new input returns `409`
if that value does not match the server's selected mode, including a pending
selection. The guard compares the value, not how often it changed. Without
`expected_planning`, the ordinary submit still checks the effective Plan mode.
Older servers reject the new field with `400`; do not retry without the guard.

After an uncertain submit reply, retry with the exact same lineage, input ID,
payload, and guard. An exact retry of an accepted input can still return `200` after
Plan mode ends without submitting a second input. A fresh input after Plan mode
ends returns `409`, as does any guarded submit with the wrong lineage, even if
its input ID was already accepted. Do not substitute a newly observed lineage
or generate a new input ID to recover an uncertain submit.

The HTTP integration tests cover the
[receipt and event header](https://github.com/cirocosta/ev/blob/01c14d8b44ceaec0616f9519b6d7c2c10ea2e05f/crates/ev-server/src/api/tests.rs#L6406-L6433)
and the
[guarded submit, retry, and conflicts](https://github.com/cirocosta/ev/blob/01c14d8b44ceaec0616f9519b6d7c2c10ea2e05f/crates/ev-server/src/api/tests.rs#L6435-L6506).
