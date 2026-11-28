# Nonblocking session questions

Native root sessions can call `ask_async` while doing other work. The tool
returns `{"status":"posted","question_id":"…"}` once the owner commits the
card. This is neither an answer nor approval. Use `ask` when dependent work
must wait. Nothing selects a suggestion on the reader's behalf.

## Read the card

Use the [usual authentication and client header](http-api.md#reach-the-server).
`GET /v1/sessions/{session}/questions` lists up to eight outstanding cards in
posting order. `GET /v1/sessions/{session}/questions/{question}` also reads
answered or closed cards. Both return records with `target` and `card`. Reads
need no control.

Keep `target` verbatim. It names the persisted owner identity, full session
ID, durable journal lineage, and question ID. This lineage stays stable across
owner restarts. It is distinct from the event stream's replay cursor lineage,
which can reset. A fork never inherits reply authority. Route a request to the
owner you read, not to another server that has a session with the same ID.

| `card.status` | Meaning |
| --- | --- |
| `open` | Awaiting a reply; turn end and reconnect do not close it. |
| `reply_queued` | The owner accepted the reply once and queued it behind earlier input. |
| `journaled` | The reply was taken into a turn as a journaled user message. This does not acknowledge a provider request. `delivery_uncertain: true` means the taking turn ended unsuccessfully; it is not safe to Resume the input. |
| `delivery_interrupted` | The owner set aside an untaken reply during recovery. Resume requeues the saved answer explicitly. |
| `closed` | No more work can be queued for this card. Close (or discarding a queued reply) does not reopen it. |

Full and compact event streams carry `question.async` records (`posted`,
`operation`, and `interrupted` under `async_question`). A taken reply is a
`message` with `message.input` and `message.async_answer` (`question` and the
original Reply operation ID as `answer`). That message does not prove the
provider received it.

## Mutate once

`POST /v1/sessions/{session}/questions/{question}/{reply|resume|close}` takes:

```json
{
  "target": {"owner": {"server_id":"…","account_id":"…"}, "session":"…", "lineage":"…", "question":"…"},
  "operation_id": "0123456789abcdef0123456789abcdef",
  "action": {"action":"reply", "answers":[{"text":"release managers"}]}
}
```

- Reply includes one answer per query: nonblank `text` or distinct zero-based
  `options` indexes, not both. Only a query with `multiple: true` accepts more
  than one selection. Questions allow zero or two to five suggestions.
- Resume uses `{"action":"resume","interrupted_input":"…"}`, using the
  interrupted card's `attempt` ID. Resume a newer interruption only with a
  fresh operation ID and its own attempt ID.
- Close uses `{"action":"close"}`. It closes an open or interrupted card
  without starting work. An untaken queued input can be discarded through the
  ordinary queue command.

Use a fresh 32-character lowercase hex ID for each new action. Keep the exact
request for retry. A receipt includes the original journal `seq`, `question`,
`operation_id`, and, for Reply/Resume, the admitted `input`. Retry on an
ambiguous response with the same operation ID and action data. This returns the
original receipt even after a later card state change. A retry never adds
input or transfers control. Do not send the answer as a new generic input.

A new action needs the current controller or an unclaimed session. Optional
`take_control: true` applies only to a fresh durable action. Mismatched
identity, reused operation ID with different data, a second answer, and stale
Resume are conflicts. Archived sessions refuse mutation, including replay.
A malformed answer or ID is invalid. The HTTP body is limited to 128 KiB;
the parsed answer bundle is limited to 16 KiB as serialized JSON and each text
answer to 4,000 characters. `ask_async` accepts one to four questions with
`ask`'s per-field limits and a 32 KiB serialized question bundle. The owner
refuses new posts when eight cards are outstanding; it does not expire them.

## From the CLI

`ev questions list SESSION` returns outstanding cards. Save a target and
answer before sending:

```sh
ev questions show "$session" "$question" | jq '.target' > target.json
printf '%s\n' '[{"text":"release managers"}]' > answers.json
op=$(openssl rand -hex 16)
ev questions reply --target target.json --operation-id "$op" --answers answers.json
# If the response was lost, run this exact same command with the saved $op.
ev questions reply --target target.json --operation-id "$op" --answers answers.json
```

Use `ev questions resume --target target.json --operation-id NEW_ID
--interrupted-input ATTEMPT_ID` for `delivery_interrupted`; repeat those same
arguments to recover a lost Resume receipt. `ev questions close --target
target.json --operation-id NEW_ID` closes a stale card. For a remote session
pass the same `--remote NAME` on both reads and writes. The CLI never claims
implicitly. See `ev help questions`.
