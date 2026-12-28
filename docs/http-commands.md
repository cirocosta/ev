# Session commands

Send one JSON object to `POST /v1/sessions/{id}/commands`. The `type`
selects the [request](../crates/ev-protocol/src/command.rs). Unknown
fields fail. A successful [handler](../crates/ev-server/src/sessions.rs)
returns `seq`. Usually this is the journal position after handling the
command. Several commands can return the same number.

Generate new input, shell, goal and metadata request IDs with
`openssl rand -hex 16` (32 lowercase hexadecimal characters).

## Send a guarded edit

Use a disposable session on the [test server](quickstart.md). Set `sid`
to its full ID. Run these examples in one shell with curl, jq and
OpenSSL. The first block only reads.

```sh
socket=$EV_STATE/ev.sock
url=http://localhost/v1/sessions/$sid
client="example-$(openssl rand -hex 16)"
api() {
    curl --silent --show-error --fail-with-body --unix-socket "$socket" \
        -H "X-Ev-Client: $client" -H 'Content-Type: application/json' "$@"
}
send() { api --data "$1" "$url/commands" && printf '\n'; }
entry=$(api "$url") || { printf '%s\n' "$entry" >&2; exit 1; }
life=$(printf '%s\n' "$entry" | jq -er --arg sid "$sid" '
    select(.id == $sid) | .incarnation | strings | select(length > 0)
') || exit 1
```

Set a custom title if nobody has edited it since the read. An absent
revision starts at zero. Use a new ID for each edit. Repeating this
exact request returns the sequence of the edit, even after later writes.

```sh
edit=$(printf '%s\n' "$entry" | jq -c --arg id "$(openssl rand -hex 16)" '{
    type:"meta.change", request_id:$id, title:"Check the build",
    expect:{title_revision:(.meta.title_revision // 0)}
}')
send "$edit" || exit 1
```

`meta.change` accepts `title`, `description` or both. Guard each field
you write with its own revision. Send an empty string to clear a field.
A guarded title receipt includes `title_edit.seq` and `title_edit.title`.
A cleared title is `null`. Read the current fields after a conflict.
This command does not accept `expected_incarnation`.

## Choose a command

Keep one `X-Ev-Client` for the process. A client can write when the
controller is empty. That write alone does not claim control. If another
client holds control, show the user the conflict before offering to
take over. Pass `expected_incarnation` from the original read wherever
supported.

| `type` | Fields and behavior |
| --- | --- |
| `control.claim` | `expected_incarnation`. Replace the current controller. |
| `control.release` | `expected_incarnation`. Succeeds without a change if another client holds control. |
| `settings.change` | `provider`, `model`, `effort` and optional `expected_incarnation`. Select settings for later work. |
| `meta.change` | [Guard the fields](#send-a-guarded-edit) and keep the request ID. |
| `planning.set` | `enabled` and optional `expected_incarnation`. Save the returned `lineage`. |
| `input.submit` | `id`, `mode`, `text`, optional `attachments` and `expected_incarnation`. A targeted steer names `turn`. |
| `input.submit_plan` | `lineage`, `input` and optional `expected_planning`. See [Plan mode](#queue-a-draft-in-plan-mode). |
| `input.discard` | `input` is a queued input ID. Unknown IDs fail. Delivered or discarded inputs return 200 unchanged. Check `GET /v1/sessions/{id}/inputs/{input}`. |
| `turn.interrupt` | [Name the running turn](#stop-the-turn-you-saw). |
| `question.answer` | [Answer a blocking question](#answer-a-blocking-question) or withdraw it. |
| `shell.run` | `id`, `command` and optional `expected_incarnation`. [Follow the worker](#run-a-shell-command). |
| `goal.set` | New `id`, `objective` and optional `token_budget`. Can start a turn. |
| `goal.edit` | Change `objective` or `token_budget`. |
| `goal.pause` | Pause continuation of the current goal. |
| `goal.resume` | Resume a paused goal. |
| `goal.clear` | Clear the goal. A running turn can continue. |
| `voice.record` | Record `action` as `start`, `utterance` or `end`. An utterance needs `role` (`user` or `assistant`) and `text` up to 4,096 UTF-8 bytes. This command bypasses controller checks. |

For asynchronous cards use the [question routes](http-api-routes.md#nonblocking-session-questions).

## Queue a draft in Plan mode

This changes the session's mode and submits work. Save the request and
target before calling `send` if your client must survive a lost reply.

```sh
mode=$(jq -nc --arg life "$life" '{
    type:"planning.set", enabled:true, expected_incarnation:$life
}')
receipt=$(send "$mode") || { printf '%s\n' "$receipt" >&2; exit 1; }
log=$(printf '%s\n' "$receipt" | jq -er .lineage) || exit 1
id=$(openssl rand -hex 16)
draft=$(jq -nc --arg life "$life" --arg log "$log" --arg id "$id" '{
    type:"input.submit_plan", lineage:$log, expected_planning:true,
    input:{id:$id, mode:"queue", expected_incarnation:$life,
           text:"Plan a test for an empty file. Use no tools."}
}')
send "$draft" || exit 1
ev show --input-status "$id" "$sid"
```

Set `expected_planning:false` to require ordinary mode for a queued
draft. Omitting the field requires Plan. A changed mode or lineage can
return HTTP 409. Reload the state before acting. A plain
[`input.submit`](http-api.md#submit-one-turn) has no plan guard.

For both input types, verify `input.id`, `input.seq` and `lineage` in
the receipt. An empty ordinary submission can succeed with only `seq`.
No input was admitted. For an explicit transfer, set `take_control:true`
on the input next to `expected_incarnation`. Use nonblank text or
attachments. Use `queue` without `turn` or `steer` with a running `turn`.
Replaying an admitted input cannot reclaim control.

## Stop the turn you saw

Read `turn` and `incarnation` together. Confirm that the user wants to
stop that turn. The following JSON examples use placeholders in capitals.

```json
{
  "type": "turn.interrupt",
  "expected_incarnation": "INCARNATION",
  "expect": {"turn": "TURN_ID"}
}
```

A changed turn returns 409. An `expected_incarnation` without
`expect.turn` returns 400. Omit both guards and the request can stop
whatever runs when it arrives. It can also succeed while idle. Wait
for the named `turn.end` to know the outcome.

* Add `expect.last_input` to require your input to be the latest
  delivered one. Include `expected_incarnation`. This excludes takeover
  and child cancellation.
* To take control while interrupting, set `take_control:true` and name
  the turn.
* To stop selected children, pass `stop_children` with `incarnation`
  and a `children` array. Omit `expected_incarnation` and `take_control`.

## Answer a blocking question

A blocking `question` event suspends the turn. Copy the question ID,
turn and session incarnation you saw. This chooses the second option
for a single question.

```json
{
  "type": "question.answer",
  "question": "QUESTION_ID",
  "guard": {"expected_incarnation": "INCARNATION", "turn": "TURN_ID"},
  "answers": [{"options": [1]}]
}
```

Send one reply per question in order. Option indexes start at zero.
Use distinct indexes and select more than one only for `multiple:true`.
A blocking reply can include both selections and `text` up to 4,000
characters. To withdraw, omit `answers` and send a nonblank `reason`.

Combining `guard` and `take_control:true` fails with HTTP 400. If a
reply is lost, look for the durable `answer`. Once the question is
resolved, repeating the guarded command returns 409 even if the turn
is still running.

## Run a shell command

`shell.run` executes a literal command on the server without asking the
model. Use an idle session with Plan mode off. Send a nonempty command
of at most 64 KiB without NUL. Keep its ID for retries.

```json
{
  "type": "shell.run",
  "id": "INPUT_ID",
  "expected_incarnation": "INCARNATION",
  "command": "printf checked"
}
```

In one run the journal contained these records.

| Sequence | Record | Meaning |
| --- | --- | --- |
| 19 | `input` | `from` was `human_shell`. |
| 20 | `turn.start` | The shell turn got its own ID. |
| 21 | `discard` | The worker took the input. Its status was `consumed`. |
| 22 | `message` | The tool call ID was `human-shell-INPUT_ID`. |
| 23-24 | `shell.lifecycle` | The process started and exited. |
| 25 | `message` | The tool result contained `checked` and exit code 0. |
| 26 | `turn.end` | The shell turn ended. |

Follow the [event stream](http-api.md#follow-the-journal). Match
`message.tool_call_id` to the call and check the tool result. A long
command can still be running when the turn ends. A `discard` record
alone cannot tell you whether a command ran.

## Guard a goal

Check for `goals-v2` and leave Plan mode before starting or resuming
a goal. The server can refuse a goal on the selected provider.

All five goal commands accept `expected_incarnation` and `expect`.
When setting a goal with no current goal, use `{"kind":"absent"}`.
Otherwise match the goal you saw.

```json
{
  "type": "goal.pause",
  "expected_incarnation": "INCARNATION",
  "expect": {"kind": "matching", "id": "GOAL_ID", "objective": "Check the build", "finished": false}
}
```

A budget edit alone does not invalidate this expectation. Taking
control requires both guards. Pausing or clearing a goal leaves the
current turn alone. Interrupt it separately if needed.

[HTTP guide](http-api.md) | [Routes](http-api-routes.md) | [Documentation](README.md)
