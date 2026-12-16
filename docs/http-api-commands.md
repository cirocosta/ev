# Session commands

Send a JSON object with a `type` field to `POST /v1/sessions/{id}/commands`.
See [HTTP API](http-api.md) for connection and error details and
[an example](http-api-example.md) for a complete session.

A successful response such as `{"seq": 1}` usually reports the journal
high-water mark after handling. It may include unrelated records. Use
[input receipts](http-api-session-recovery.md#recover-input) for admission
and `turn.end` for completion.

- `meta.change` returns its metadata record's sequence, including on a
  matching `request_id` replay. A guarded edit can include `title_edit`.
- `project.move` returns `project` and the high-water mark sampled under
  the session lock. Replay can return a later sequence without appending.

## Rules that every command shares

The server resolves the session first, so an unknown id answers `404`
with `no such session` before the body is decoded. It then decodes the
body strictly: an unknown `type` or an unknown field answers `400` with
`invalid command: ...`.

These checks apply to commands other than `control.claim` and `voice.record`.
Guarded input, `turn.interrupt`, [decisions](#take-control-with-a-decision)
and [goals](#goals) can request `take_control: true` on fresh acceptance.

| Check | Failure |
| --- | --- |
| The session is open and not stopping | `410` `closed`: `the session is closed` |
| No other client controls the session | `409` `not_controller`: `another client controls this session` |
| A session with a server-managed workspace has finished preparing it | `503` `unavailable`: `the managed workspace is not ready` |

The `X-Ev-Client` header identifies the caller. A session without a
controller accepts commands from any client. After a lost response,
check which retry rule applies.

- A command that creates something carries an `id` that the client
  chooses: 32 lowercase hexadecimal characters. The same id with the same
  content succeeds without a second effect. The same id with other
  content answers `409`.
- A command that must not overwrite a newer change carries `expect`,
  what the client last saw. A mismatch answers `409`.
- A command that settles something that waits (an approval, a question, a
  queued input) succeeds when the same settlement is already recorded.

The request body may be at most 2 MiB.

## Commands at a glance

| `type` | Effect | Safe to repeat |
| --- | --- | --- |
| `control.claim` | Take control of the session | Yes |
| `input.submit` | Send a message to the model, or compact the conversation | Yes, with the same `id` and content |
| `input.submit_plan` | Submit ordinary input guarded by owner lineage and Plan selection | Yes, with the same lineage, `input.id`, and payload; see the [worked example](http-api-plan.md) |
| `shell.run` | Run a shell command as session input without a model turn | Retry with the same `id`, `command`, and optional `expected_incarnation`. A recorded but unstarted command can return `409` |
| `input.discard` | Withdraw a queued input | Yes |
| `turn.interrupt` | Cancel the running turn | Retry with the same `expect.turn` and `expected_incarnation` |
| `approval.decide` | Approve or deny a waiting tool call | Yes, with the same decision |
| `question.answer` | Answer or withdraw a waiting question | Yes, with the same answers |
| `settings.change` | Switch provider, model, or effort | Same resulting settings; appends a record each time |
| `meta.change` | Set the title or description | With the same `request_id` and content, a repeat returns the recorded result. Without `request_id` or `expect`: same result, one record each time. With `expect`, no `request_id`, and a new `title`: a repeat answers `409`, because the title is now the one you set |
| `planning.set` | Turn Plan mode on or off | Yes |
| `goal.set` | Start a goal | Yes, with the same `id`, objective, and budget |
| `goal.edit` | Change the goal's objective or budget | Same resulting goal; appends a record each time |
| `goal.pause`, `goal.clear` | Pause or remove the goal | Retry with the same goal expectation |
| `goal.resume` | Restart work on the goal | Check the journal first. Another resume can queue work after the previous turn ends. |
| `project.move` | Move the session to another work project | Yes, with the same `request_id` and content |
| `voice.record` | Record a voice conversation event | No; each call appends a record |

## Control

### `control.claim`

Makes the calling client the controller, replacing any other. Optional `expected_incarnation` also guards `settings.change`, `planning.set`, and all goal commands. See [input recovery](http-api-session-recovery.md#recover-input).
Every follower of the event stream receives a `control` frame that names
the new controller.

It does not check control, by design. It answers `410` for a closed
session, with one exception: a closed pod session whose workspace has not
been copied back can be claimed so that a client can close it again.

## Input and turns

### `input.submit`

| Field | Required | Meaning |
| --- | --- | --- |
| `id` | Yes | Client-chosen input id, 32 lowercase hex characters. |
| `expected_incarnation` | No | Nonempty incarnation from the session entry. A mismatch returns `409` with reason `input_incarnation_mismatch`. See [input recovery](http-api-session-recovery.md#recover-input). |
| `take_control` | No | Boolean. Request control on fresh admission. Defaults to `false`. |
| `text` | Yes, unless there are attachments | The message. At most 1 MiB. |
| `mode` | Yes | `steer` or `queue`. See below. |
| `attachments` | No | Up to 8 PNG, JPEG, or GIF images. Each names an uploaded blob by `ref`; upload it first using the [guarded blob route](http-api-routes.md#session-files). The server fills in the other fields except `name`. |
| `resume` | No | The id of a turn paused for compaction. Answers `409` unless that turn is still the paused one. |
| `review` | No | Structured comments on parts of the session. The server writes the input's `text` from them. |
| `implementation` | No | A saved plan to implement, from Plan mode. Requires `mode` `steer`, the text `Implement the saved plan.`, and no other optional input field except `expected_incarnation`. The plan may be at most 256 KiB. |
| `plan_revision` | No | The saved proposal a Plan comment addresses. Requires nonblank queued text and no other optional input field except `expected_incarnation`. |
| `voice` | No | Marks input that a voice conversation delegated. |
| `compact` | No | `true` asks for one compaction of the conversation instead of a message. Requires `mode` `queue`, no `text`, and no other optional input field except `expected_incarnation`. |
| `turn` | No | The id of the running turn this input steers. Requires `mode` `steer`, and no `compact`, `resume`, or `implementation`. Answers `409` unless that turn is running. See below. |

For a new message with text or attachments, the server appends an `input`
record and starts a turn if none runs (unless input requires an existing turn).
During a running turn, a `steer` input reaches the model at its next
step, and tool calls of that step that have not started are skipped. A `queue`
input waits until the turn ends. For an explicit steer, use `input.submit`
with the running `turn` and incarnation guard; it has no planning-selection guard.

With `take_control: true`, send a nonempty `expected_incarnation` and an
ordinary input with nonblank text or an attachment. It must be a `queue`
without `turn`, or a `steer` naming the running `turn`. The server rejects
special inputs such as compaction, resume, review, voice, plan revision,
and implementation. A remote parent cannot request input takeover.
For `input.submit_plan`, put `take_control` and `expected_incarnation` inside
`input`; the lineage and Plan selection guards still apply. See
[guarded input recovery](http-api-session-recovery.md#recover-input).

Under the owner lock, the server checks the guards, appends the fresh input,
then transfers control. Refusals, pending storage repairs and replays leave
control unchanged. The server never repairs storage during takeover or
journals the flag. A receipt proves admission only. Settings, explicit
claims and shell commands remain separate operations.

Without `take_control`, an input with blank text and no attachments is
accepted and ignored: the response is `200` and no record is written; a `compact` input is
recorded. A `mode` other than `steer` or `queue` answers `400` with
`input mode must be steer or queue`.

Repeat: the same `id` with identical content answers `200` and adds
nothing. The same `id` with other content answers `409` with
`this input id was already submitted with other content; use a new id`.

Responses can include an input receipt and journal lineage. See [input recovery](http-api-session-recovery.md#recover-input).

A new input with `plan_revision` answers `409` if Plan mode is off, the
session is busy or saving, or the presented revision or saved text has changed. An
exact retry of an accepted comment still answers `200` after the
proposal clears. Older servers reject the field with `400`.

An input with `turn` never starts a turn. An exact retry of an admitted
input still answers `200` after that turn ends. For a new input whose
named turn is no longer running, the server can return
`409 conflict` with `"reason": "steer_turn_mismatch"`. The check runs in
the journal that answers: after a journal replacement under the same
session id it proves nothing about the one steered, so a client should
let the person queue a replacement with a fresh id rather than do it
itself. A generic `409 conflict`, including one from an older server,
does not establish that the target turn ended.

If the server admits the input and the turn ends before it reads it,
the server records a `discard` with the reason
`the turn this input steered ended before reading it`, before the turn's
`turn.end`. A parent session uses it to ask a child to stop; see [Stop a
child](subagents.md#stop-a-child). A server older than the field answers
`400` for it.

A `compact` input waits in the queue like any other. Its turn records a
`discard` of it with the reason `compaction requested`, compacts once,
and ends without a model request; see [Compact on
demand](context.md#compact-on-demand). It answers `409` when the session
has fewer than 4 messages, when a compaction request is already queued
or running, or when the session uses the `claude` adapter. Correlate
admission by input ID, not response `seq`; follow the compaction records
and that turn's `turn.end` for the outcome.

### `input.discard`

| Field | Required | Meaning |
| --- | --- | --- |
| `input` | Yes | The id of a queued input. |

Appends a `discard` record for an input that still waits in the queue.
An input that was already delivered or discarded answers `200` without a
change. An id that the session never saw answers `400` with
`no such input`.

### `turn.interrupt`

| Field | Required | Meaning |
| --- | --- | --- |
| `expect.turn` | With `expected_incarnation`, `stop_children` or `take_control: true` | The turn ID the client saw running. With `stop_children`, `""` confirms an idle parent. |
| `expected_incarnation` | With `expect.last_input` | Require the observed session incarnation. Omit with `stop_children`, which has its own guard. |
| `expect.last_input` | No | The most recently delivered input ID. Requires `expect.turn` and `expected_incarnation`. Incompatible with `take_control: true` or `stop_children`. |
| `take_control` | No | When `true`, take control only if the named turn is still running and the interrupt is accepted. Defaults to `false`. |
| `stop_children` | No | The confirmed parent incarnation and directly owned child ids, as for [conditional archive](http-api.md#conditional-archive). |

Without `expect`, the server interrupts whichever turn runs or answers `200`
if idle. An empty `expect.turn` is valid only with `stop_children`.
Missing required fields and incompatible guards return `400`.

With `session-inputs-v3`, send the incarnation and turn ID. The server
checks both under the session lock. A replaced session returns `409` with
reason `session_incarnation_mismatch`. A missing or different turn returns
`409`. Neither failure changes control or cancels the replacement.

`ev ask` also sets `expect.last_input` to cover child-result turns. A newer
delivery, shell run or manual compaction returns `409 interrupt_input_changed`.
A queued input alone does not change the last delivery.

With `take_control: true`, control changes only on the first cancellation
request. A repeat during cancellation answers `200` without another control
frame. If the named turn can no longer be interrupted, the server answers
`409` without a takeover. The turn records its own `turn.end` afterward.

With `stop_children`, the server also interrupts the confirmed delegated
tasks and waits for their terminal outcomes. It fences new parent turns
and delegations while it waits. If it cannot confirm the outcomes, it
returns `409 child_blockers` with the remaining ids; the parent turn and
some children may already have been interrupted. The parent is not archived.

## Approvals and questions

### `approval.decide`

| Field | Required | Meaning |
| --- | --- | --- |
| `approval` | Yes | The `id` from the waiting `approval` record. |
| `approved` | Yes | `true` to allow the tool call, `false` to deny it. |
| `reason` | No | Text recorded with the decision. |
| `take_control` | No | Boolean, defaults to `false`. With `true`, [take control only when accepting a new local decision](#take-control-with-a-decision). |

```json
{"type": "approval.decide", "approval": "0d752670d4fbf76a0d2eb0b41ba4e394", "approved": true}
```

**Approving lets the model run the tool call as the server's user.**
The turn waits until a decision arrives or the turn is interrupted. A
denied tool call does not run, and the model receives a failed result.
[HTTP API](http-api.md) walks through finding the approval id and
sending the decision.

The approval must be the one that waits. Otherwise the server answers
`409` with `decision for an approval that does not wait`, unless the log
already holds the same decision for that approval, in which case it
answers `200`. When the approval belongs to a child session, the server
forwards the decision to the child first.

### `question.answer`

| Field | Required | Meaning |
| --- | --- | --- |
| `question` | Yes | The `id` from the waiting `question` record. |
| `answers` | No | One reply per query in the question, in order. A reply has `options` (indexes of chosen options) and `text` (the person's own words); either may be empty. |
| `reason` | No | Why the question is withdrawn. |
| `take_control` | No | Boolean, defaults to `false`. With `true`, [take control only when accepting a new answer or withdrawal](#take-control-with-a-decision). |

Example, with the answers of a session log that the protocol tests
replay ([question.jsonl](../crates/ev-protocol/tests/fixtures/question.jsonl)):
the first query gets option 0, the second gets options 0 and 2 and a
note. Option indexes start at 0. The fixture uses the short id `q1`; a
server generates longer ids.

```json
{"type": "question.answer", "question": "q1",
 "answers": [{"options": [0]}, {"options": [0, 2], "text": "keep it small"}]}
```

For a new withdrawal, send empty or absent `answers` and a nonblank
`reason`. The question must be the one that waits. Otherwise the server
answers `409` with `answer for a question that does not wait`, unless the
log already holds the same answers for that question. That historical
match acknowledges the recorded outcome; it does not validate a new withdrawal.

### Take control with a decision

With `take_control: true`, for a new answer, withdrawal, or local approval
decision, the server validates the target and payload, records the decision,
and transfers control to the caller if needed, all under the session lock.
An invalid, stale, or otherwise refused decision does not transfer control.
For a pending delegated approval that would require a transfer, the server
returns `409`; use explicit `control.claim` if the user wants to take control.

A matching recorded outcome returns `200` without writing another decision
or transferring control, even if another client now controls the session.
This matches the target and answers or approval value, not the caller or
`reason`. After a storage error, recovery can find a recorded outcome even
though the failed request did not transfer control. Control is live, not
journaled, and starts unclaimed after restart.

Omit the field on older servers. Without the capability there is no atomic
takeover; do not automatically claim control to retry a refused decision.
Standalone `control.claim` can also guard the session incarnation.

## Settings and metadata

### `settings.change`

| Field | Required | Meaning |
| --- | --- | --- |
| `provider` | No | Provider name from `GET /v1/models`. |
| `model` | No | Model id. |
| `effort` | No | Reasoning effort level. |

An empty or absent field keeps its value. The change applies from the
next turn. With a `provider` and no `model`, the server picks that
provider's first listed model; an unknown provider answers `400` with
`unknown provider "<name>"`. If the target has known effort limits, an
incompatible supplied or retained effort returns `400` with code `invalid`
and the allowed choices. The server appends no settings record. Resubmit
with a compatible effort.

The permission mode is not a field of this command; sending `permissions`
answers `400`, so no client can widen a `read-only` session or narrow another
one.

### `meta.change`

| Field | Required | Meaning |
| --- | --- | --- |
| `title` | No | New title, at most 200 characters. An empty string clears it. |
| `description` | No | New description, at most 16 KiB. An empty string clears it. |
| `request_id` | No | Client-chosen id for this change: 32 lowercase hexadecimal characters. |
| `expect.title` | No | The last observed custom title (`text`, `client`, and `time`), or `null` when it was automatic. |
| `expect.title_revision` | No | The session's `meta.title_revision` that the client last saw; `0` when the title was never set. |
| `expect.description_revision` | No | The session's `meta.description_revision` that the client last saw. |

An absent field keeps its value. An `expect` needs at least one member;
an empty one answers `400`. With `expect.title`, the server answers `409`
with code `conflict` and reason `title_revision_mismatch` when the current
custom title differs, so one editor does not overwrite another. Text
over a limit answers `400` with `session metadata is too long`.

A revision is the `seq` of the record that last set or cleared its
field, as `meta` in the session listing shows it. Unlike the text, it
changes when a title returns to an earlier value. Each revision guards
only a field that the change sets: a stale `expect.title_revision` answers
the same `409` when the change sets `title`, and a stale
`expect.description_revision` answers `409` with
`session description changed; reload before saving` when it sets
`description`. Servers older than revisions refuse these members.

An accepted guarded title save includes `title_edit.title` with the exact
custom title version written by that command, or `null` for a reset. Use
that value as the precondition for a follow-up edit of the same title.
The receipt's `title_edit.seq` identifies the title's journal record and
is the title's new revision. A change with `request_id` answers `seq`
as the seq of its record, which is the new revision of every field it
sets. A repeat of a recorded `request_id` with the same `title` and
`description` appends nothing and returns the recorded `seq` and
receipt, even after a newer edit; with other content it answers `409`.
After an uncertain response, resend the exact request.

### `planning.set`

| Field | Required | Meaning |
| --- | --- | --- |
| `enabled` | Yes | `true` to enter Plan mode, `false` to leave it. |

Requires an open session and an existing workspace. The current turn
keeps its mode. The next turn uses the latest selection, even for queued
input or a child result. Selecting a mode starts no turn. Repeating
the selection appends nothing. Reselecting the current mode cancels a pending switch.
A working goal returns `409` with `Pause or clear the goal before changing Plan mode`.
Implementing a [presented plan](ev-view/planning.md) still requires an idle session.

The response includes a high-water mark (`seq`) and the owner journal's
`lineage` for [`input.submit_plan`](http-api-plan.md).

### `project.move`

| Field | Required | Meaning |
| --- | --- | --- |
| `request_id` | Yes | Client-chosen id for this move. |
| `project_id` | Yes | The work project to move to; see `GET /v1/projects`. |
| `expect.revision` | Yes | The session's project revision that the client last saw. |

Changes only how the session is grouped, not where it runs. The response
adds a `project` object next to `seq`: the recorded `request`, the
`revision` that this move produced, and the session's `current_revision`
and `current_project_id`, which differ when a later move followed.

A stale `expect.revision` answers `409` with
`project association changed; reload before moving`. A repeat of a
recorded `request_id` with the same content returns the recorded result;
with other content it answers `409`. After an uncertain response, resend
the exact request and do not generate a new `request_id`.

## Goals

The working model verifies the goal. `GET /v1/info` advertises `goals-v2` for the default
adapter and per provider. Claude Code owns its tools and returns `409` for `goal.set`
and `goal.resume`. All goal commands accept optional `expected_incarnation`, `expect` and `take_control`.

| `type` | Other fields | Preconditions |
| --- | --- | --- |
| `goal.set` | `id` (required, 32 lowercase hex), `objective` (required, 1 to 16384 bytes), `token_budget` (optional) | Plan mode is off. |
| `goal.edit` | `objective`, `token_budget` (both optional) | The session has a goal. |
| `goal.pause` | None | The session has a goal. |
| `goal.resume` | None | The session has a goal; Plan mode is off. |
| `goal.clear` | None | None. |

`goal.set` records the goal and queues its objective. `goal.resume`
queues a continuation when no work is queued or running. A token budget
of `0` removes the cap. Omission starts without a cap on set and leaves
it unchanged on edit. Editing preserves usage. Resume answers `409` at or above the cap.

To act on a displayed goal, send its session incarnation and
`"expect":{"kind":"matching","id":"...","objective":"..."}`. Add `"finished":true` to
require a finished goal. Budget changes preserve a match. Use `"expect":{"kind":"absent"}`
with `goal.set` to start only if no goal exists.

A mismatch returns `409` without changing the goal, queue or controller. To take control on a
fresh change, send `take_control: true` with both guards. Repeats transfer no control.
Guards stay out of the journal. If an older server rejects these fields with `400`,
do not remove them or send a separate claim.

Without a goal, `goal.edit`, `goal.pause`, and `goal.resume` answer `409`
with `the session has no goal to change; set one first`. With Plan mode on,
`goal.set` and `goal.resume` answer `409` with
`leave planning mode before starting a goal`.

Repeating `goal.set` with the same ID, objective and budget returns `200` even after replacement.
Reusing the ID with different content returns `409`. Pausing a paused goal, clearing the same
cleared goal or resuming a goal with work in progress appends nothing. Check the journal after
a lost resume response. Resuming an idle goal can queue a new continuation.

### Goal records and status

Goal changes use `type: "goal"`. Examples below are separate events;
`seq` and `time` are the normal event envelope.

```jsonl
{"seq":2,"time":"2026-11-23T10:00:00Z","type":"goal","goal":{"id":"0123456789abcdef0123456789abcdef","action":"set","objective":"Run tests","token_budget":20000}}
{"seq":3,"time":"2026-11-23T10:00:01Z","type":"goal","goal":{"id":"0123456789abcdef0123456789abcdef","action":"edit","objective":"","token_budget":0}}
{"seq":9,"time":"2026-11-23T10:00:02Z","type":"goal","goal":{"id":"0123456789abcdef0123456789abcdef","action":"complete","origin":"model","reason":"Ran make test: exit 0"}}
{"seq":9,"time":"2026-11-23T10:00:02Z","type":"goal","goal":{"id":"0123456789abcdef0123456789abcdef","action":"block","origin":"model","reason":"The fixture is unavailable"}}
{"seq":9,"time":"2026-11-23T10:00:02Z","type":"goal","goal":{"id":"0123456789abcdef0123456789abcdef","action":"pause","origin":"model","reason":"User requested a pause"}}
{"seq":9,"time":"2026-11-23T10:00:02Z","type":"goal","goal":{"id":"0123456789abcdef0123456789abcdef","action":"block","origin":"server","reason":"Three consecutive goal continuations produced no output"}}
{"seq":9,"time":"2026-11-23T10:00:02Z","type":"goal","goal":{"id":"0123456789abcdef0123456789abcdef","action":"limit","origin":"server","reason":"Used its 20000-token budget"}}
{"seq":9,"time":"2026-11-23T10:00:02Z","type":"goal","goal":{"id":"0123456789abcdef0123456789abcdef","action":"pause","reason":"The turn was stopped"}}
{"seq":10,"time":"2026-11-23T10:00:03Z","type":"goal","goal":{"id":"0123456789abcdef0123456789abcdef","action":"resume"}}
{"seq":11,"time":"2026-11-23T10:00:04Z","type":"goal","goal":{"id":"0123456789abcdef0123456789abcdef","action":"clear"}}
```

A client pause records `"reason":"You paused it"`; failed and restarted
turns record their pause reason. Command records omit an unspecified token budget.
An accepted plan with `implementation.goal:true` creates its goal in the
same `input` record instead of appending a separate `goal.set` event.
Goal work carries `"goal":"<goal id>"` in `turn_end` alongside `usage`.
A stalled turn also carries `"goal_stall":"empty"` or `"goal_stall":"command_failure"`.

The `goal` field of a session listing/detail is the folded state, not the
last event payload. Example:

```json
{"goal":{"id":"0123456789abcdef0123456789abcdef","objective":"Run tests","status":"complete","reason":"Ran make test: exit 0","since":2,"audits":[],"token_budget":20000,"tokens_used":1234}}
```

`goal` is absent before a goal exists. `token_budget` is absent when
unlimited, and `tokens_used` is absent when zero. `since` is the sequence
that set the goal, not its current revision. The statuses are `working`,
`complete`, `blocked`, `paused`, `budget_limited`, and `cleared`. Historical
`audit` events still populate `audits` and can produce `verified`; older
servers could also show the transient listing status `auditing`. A v2
completion is never a Jev verdict.

### Goal tools

`get_goal` takes `{}` and returns JSON text of the form
`{"goal":{...},"revision":2}` (the same goal state as above, or `null`).
`update_goal` takes the observed ID and revision, a status, and a reason
(1 to 4096 UTF-8 bytes), for example:

```json
{"id":"0123456789abcdef0123456789abcdef","revision":2,"status":"complete","reason":"Ran make test: exit 0"}
```

Accepted status arguments are `complete`, `blocked`, `paused`, and
`milestone`.
The tool returns the same result shape as `get_goal` after the change.
The caller must have read the same working goal in the current turn; an
edit invalidates that observation. These are model tools, not HTTP commands.
See [Goals](goals.md) for the model's verification and blocker rules.

## Voice

### `voice.record`

| Field | Required | Meaning |
| --- | --- | --- |
| `action` | Yes | `start`, `end`, or `utterance`. |
| `role` | For `utterance` | `user` or `assistant`. |
| `text` | For `utterance` | The spoken line, at most 4096 bytes. |

Appends a `voice` record that notes what a voice conversation did. It
does not check control, so a voice client can record without taking the
session from its controller. It still answers `410` for a closed
session.

## Source

- [command.rs](../crates/ev-protocol/src/command.rs): the wire types.
- [sessions.rs](../crates/ev-server/src/sessions.rs): the route handler.
- [lib.rs](../crates/ev-session/src/lib.rs) and [goals.rs](../crates/ev-session/src/goals.rs): command checks and records.
