# Session commands

A client steers a running session with commands. A session is a log of
events: clients read it with `GET /v1/sessions/{id}/events` and change it by
sending one command at a time to `POST /v1/sessions/{id}/commands`. Read
[HTTP API](http-api.md) first for connections, errors, and streams, and
[HTTP API routes](http-api-routes.md) for the routes that create, fork,
archive, and delete a session.

## Send a command

A command is one JSON object. Its `type` names what changes, then how; the
other fields belong to that type. Bodies have a 2 MiB ceiling.

```json
{"type": "input.submit", "id": "0123456789abcdef0123456789abcdef", "text": "Hello", "mode": "queue"}
{"type": "turn.interrupt", "expect": {"turn": "t-9"}}
{"type": "goal.pause"}
```

The server finds the session before it decodes the body, so an unknown
session returns 404 `not_found` whatever the body holds. Decoding is strict:
an unknown `type`, an unknown field, or a missing required field returns
400 `invalid`. Wire types: `Command` in
[command.rs](../crates/ev-protocol/src/command.rs).

An accepted command returns 200 with `{"seq": N}`, the number of records in
the session's log once the server accepted the command. Every record the
command appended has a `seq` of at most `N`. A client that follows the event
stream has read them all once its cursor reaches `N`; so has one that reads
`last_seq >= N` from `GET /v1/sessions/{id}`. `control.claim` and
`turn.interrupt` append nothing, so for them `N` is only the log's length:
the record that ends an interrupted turn arrives later. `project.move` also
returns `project`, its recorded result.

Acceptance is not completion. `input.submit` and `goal.set` return when the
server has recorded the work, not when a turn (from the model's input to its
final reply) finishes. Follow the events for the outcome.

## Control and preconditions

One client, the controller, controls a session at a time. A command marked
`ctl` in the table returns 409 `not_controller` when another client has
control. Any admitted client can send it to an unclaimed session.
`control.claim` takes control from whoever has it, so control coordinates
clients; it does not lock them out. `voice.record` checks no control: the
voice service records for the client that started the conversation.

A precondition is an `expect` object naming what the client last saw. The
server refuses the command with 409 `conflict` when the session has moved on;
read the current state before sending it again.

| Command | Precondition |
| --- | --- |
| `turn.interrupt` | Optional `expect.turn`: the running turn's ID. Omit `expect` to cancel whichever turn runs. An empty `turn` returns 400 `invalid`. |
| `meta.change` | Optional `expect.title`: the title record `{text, client, time}` the client saw. |
| `project.move` | Required `expect.revision`: the project association revision the client saw. |

## Commands

The `id` of `input.submit` and of `goal.set` is 32 lowercase hexadecimal
characters that the client chooses. Fields in bold are required.

| `type` | Control | Fields | Effect |
| --- | --- | --- | --- |
| `control.claim` | | none | Take control of the session. |
| `input.submit` | ctl | **`id`**, **`mode`**, `text`, `attachments`, `review`, `voice`, `resume`, `implementation` | Submit input. `mode` `steer` delivers it into a running turn; `queue` holds it until that turn ends. Either starts a turn when none runs. |
| `input.discard` | ctl | **`input`** | Withdraw a queued input. |
| `turn.interrupt` | ctl | `expect` | Request cancellation of the running turn. |
| `approval.decide` | ctl | **`approval`**, **`approved`**, `reason` | Decide a pending tool call. |
| `question.answer` | ctl | **`question`**, `answers`, `reason` | Answer the questions the model asked with the `ask` tool: one reply per question and an empty `reason`. Empty `answers` and a nonblank `reason` withdraw the question instead. Other combinations return 400 `invalid`. |
| `settings.change` | ctl | `provider`, `model`, `effort` | Change settings for later turns. |
| `meta.change` | ctl | `title`, `description`, `expect` | Change the title or description. An omitted field stays; an empty one clears it. `title` holds at most 200 characters and `description` at most 16 KiB. |
| `planning.set` | ctl | **`enabled`** | Turn [Plan mode](ev-view/planning.md) on or off. The session must be idle: an active turn, queued input, unfinished or undelivered child delegation, goal in `working` or `auditing` status, or pending file save returns 409 `conflict`. |
| `goal.set` | ctl | **`id`**, **`objective`**, `budget` | Set a goal, an objective the model works toward until Jev, ev's judge, verifies it. `budget` counts turns, defaults to 8 when omitted or 0, and has a ceiling of 100. The trimmed objective holds 1 byte to 16 KiB of UTF-8 text. |
| `goal.edit` | ctl | `objective`, `budget` | Change the goal's objective, budget, or both. |
| `goal.pause` | ctl | none | Pause the goal. |
| `goal.resume` | ctl | none | Resume the goal. |
| `goal.clear` | ctl | none | Clear the goal. |
| `project.move` | ctl | **`request_id`**, **`project_id`**, **`expect`** | Move the session to project `project_id`. |
| `voice.record` | | **`action`**, `role`, `text` | Record a voice event. `action` is `start`, `end`, or `utterance`. An utterance needs role `user` or `assistant` and nonblank text of at most 4 KiB. The server records the sending client as `by`. |

`goal.set` and `goal.resume` need a completion auditor (Jev, enabled by the
Decisions role; see [Decisions in scripts](decide.md#enable-jev)) and return
503 `unavailable` without one. The `goals` capability in `GET /v1/info`
reports whether one is configured. Plan mode must be off for both
(409 `conflict`). `goal.edit`, `goal.pause`, and `goal.resume` return
409 `conflict` when the session has no goal.

## Input

`input.submit` text has a 1 MiB ceiling, or 16 KiB with `voice` (human
transcript `voice.human`: 8 KiB); `voice.request` requires 1 to 256 bytes.
An input takes at most 8 attachments, each a blob stored with
`POST /v1/sessions/{id}/blobs`. Invalid voice metadata returns 400 `invalid`.

Valid ordinary input with blank text, no attachments, and no `voice` is
accepted without action or a control check. Blank voice input returns
400 `invalid`.

An implementation input hands off the saved plan from
[Plan mode](ev-view/planning.md) to work. It carries the `implementation`
object `{version, content, goal}`. Fields return 400 `invalid` unless:

- `mode` is `"steer"`, and `text` is exactly `Implement the saved plan.`.
- `version` is nonempty. The input has no review, voice, resume, or attachments.
- Plan content is nonblank, has no NUL bytes, and fits in 256 KiB, or 16 KiB
  when `goal` is `true`.

For a new handoff (not a repeat of the same input `id`), prerequisites return
409 `conflict` unless:

- `goal` is `true`, Plan mode is on, and `version` and `content` match the
  presented, saved plan.
- No active turn, queued inputs, unfinished or undelivered child delegations,
  or active or paused goal remains.
- The session has native file access (files on the server, not in a pod),
  no pending save, and a completion auditor.

A new handoff to an archived session returns 410 `closed`, not 409 `conflict`.

## Repeating a command

A lost response does not prove that a command failed. Send the same command
again, with the same client-chosen IDs and fields, when the table says a
repeat is safe. Control, session state, storage errors, or a completion
auditor removed meanwhile can still refuse a repeat.

| Command | Repeat behavior |
| --- | --- |
| `control.claim` | Changes nothing more. |
| `planning.set` | Changes nothing more while the session is idle; otherwise returns 409 `conflict`, as the first one would. |
| `input.submit` | A matching recorded input starts no second turn; changed content under the same `id` returns 409 `conflict`. |
| `input.discard` | Succeeds for an input already delivered or discarded; an unknown input returns 400 `invalid`. |
| `approval.decide`, `question.answer` | Succeed when the recorded decision or answers match. |
| `goal.set` | The same `id`, objective, and budget start no second goal; other content under that `id` returns 409 `conflict`. |
| `goal.pause`, `goal.resume` | Pausing a paused goal, or resuming one that is at work, changes nothing. |
| `goal.clear` | Succeeds when no goal exists or it is cleared. |
| `project.move` | The same `request_id` and fields return the recorded acknowledgment with the current association state. |
| `turn.interrupt` | Safe with `expect.turn`: once that turn ended, a repeat returns 409 `conflict`. Without `expect`, a repeat can cancel a later turn. |
| `settings.change`, `meta.change`, `goal.edit`, `voice.record` | Append again on each repeat; repeat only when a second record is harmless. |

Implementation: [sessions.rs](../crates/ev-server/src/sessions.rs),
[lifecycle.rs](../crates/ev-session/src/lifecycle.rs),
[goals.rs](../crates/ev-session/src/goals.rs), and
[planning.rs](../crates/ev-session/src/planning.rs).
