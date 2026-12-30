# Talk to the server

Use the CLI to submit work from a shell. Use HTTP to build a client
that follows a session, keeps a local view or recovers a lost reply.

[Route index](http-api-routes.md) |
[Session commands](http-commands.md) |
[Files and attachments](http-files.md) |
[Terminals](http-terminals.md) |
[Integration routes](http-api-integrations.md) |
[Command types](../crates/ev-protocol/src/command.rs) |
[Event types](../crates/ev-protocol/src/event.rs)

## Check the server

Start a [test server](quickstart.md). These examples use its Unix socket.

```sh
socket=${EV_STATE:-"$HOME/.local/state/ev"}/ev.sock
curl -fsS --unix-socket "$socket" http://localhost/v1/info |
    jq '{api, build, capabilities, owner_domain}'
```

Check `api` against [the protocol](../crates/ev-protocol/src/lib.rs).
This checkout speaks **API 13**. Update the CLI, Desk, Mac Assistant,
iPhone app and all servers together. A client that sees another version
must stop before it requests sessions. Check each feature you need in
`capabilities`. For example, use `session-inputs-v3` for guarded input
and `assistant-v1` for the default assistant.

API 13 changes the session label format and the response to
`GET /v1/assistants`. The server can open earlier journals, but old
label assignments do not carry over. Once you write key-value labels,
an API 12 server cannot read those journals.

Use one distinct `X-Ev-Client` per client process. Keep it stable across
requests. Use 1 to 256 visible ASCII characters. Other clients can see
the name, so keep secrets out of it. Only `GET /v1/info` and
`POST /v1/shutdown` accept requests without it.

| Listener | Access |
| --- | --- |
| Unix socket | `$EV_STATE/ev.sock`, mode `0600`. Default state directory is `~/.local/state/ev`. |
| Explicit TCP listener | Send `Authorization: Bearer TOKEN` on every request. The server stores the token in `$EV_STATE/server-token`. |
| Tailnet | The server admits devices that have the same Tailscale owner as its own machine. A tagged device has no owner: a tagged caller is refused, and a tagged server admits no device. Ask for the server by its address, a name without dots, its `.ts.net` name or the full name Tailscale gives it. A configured TCP bearer also works here, whatever the owner or name. |

The server asks Tailscale about a device again a minute after admitting
it. It reads the owner and tags of its own machine only once, when it
starts, and doesn't listen on the tailnet if Tailscale reports no user
ID for it. Restart the server after you change either.

Keep the token private. Tools run as the server user. TCP carries plain
HTTP. Use a protected connection. Network access never enables socket-only
routes. Browser requests with a nonempty `Origin` or a `Sec-Fetch-Site`
header are refused.

## Submit one turn

Save this as a shell script. Run it in a trusted directory with the same
`EV_STATE` and `ev` build as the server. It needs curl with
`--fail-with-body`, jq, OpenSSL and a configured default model.
It creates a session in the current directory, sends one input and
uses the CLI to wait for that exact turn.

```sh
#!/bin/sh
set -eu

socket=${EV_STATE:-"$HOME/.local/state/ev"}/ev.sock
base=http://localhost/v1
client="example-$(openssl rand -hex 16)"
api() {
    curl --silent --show-error --fail-with-body --unix-socket "$socket" \
        -H "X-Ev-Client: $client" -H 'Content-Type: application/json' "$@"
}

info=$(api "$base/info") || { printf '%s\n' "$info" >&2; exit 1; }
printf '%s\n' "$info" | jq -e '
    .api == 13 and (.capabilities | index("session-inputs-v3") != null)
' >/dev/null

session=$(openssl rand -hex 16)
input=$(openssl rand -hex 16)
printf 'session=%s input=%s\n' "$session" "$input" >&2
create=$(jq -nc --arg id "$session" --arg cwd "$PWD" '{id:$id, cwd:$cwd}')
entry=$(api --data "$create" "$base/sessions") || {
    printf '%s\n' "$entry" >&2
    exit 1
}
life=$(printf '%s\n' "$entry" | jq -er --arg id "$session" '
    select(.id == $id) | .incarnation | strings | select(length > 0)
')

url=$base/sessions/$session
body=$(jq -nc --arg id "$input" --arg life "$life" '{
    type:"input.submit", id:$id, mode:"queue", expected_incarnation:$life,
    text:"Reply with the word ready. Use no tools."
}')
receipt=$(api --data "$body" "$url/commands") || {
    printf '%s\n' "$receipt" >&2
    exit 1
}
printf '%s\n' "$receipt" | jq -e --arg id "$input" '
    select(.input.id == $id and (.input.seq | type) == "number" and
           .input.seq > 0 and .input.seq <= .seq and
           (.lineage | type) == "string" and (.lineage | length) > 0)
'
api "$url/inputs/$input" | jq .
ev wait --timeout 90 --turn "$input" "$session"
```

In one run the receipt had `input.seq = 2` and `seq = 4`. The server
had already delivered the input by the time it sampled the journal.
Use `input.seq` to locate the input. The top-level `seq` can cover
unrelated writes. Neither field tells you whether the model succeeded.

An ordinary queued input reserves its ID for the turn it opens. A steer
targets work already running. A discarded input might never start a turn.
The CLI can [look up an input and find its turn](scripting.md#find-the-turn-that-took-an-input).

## Follow the journal

Set `session` to the ID printed by the script. This command shows the
order of events without printing prompts or tool results. Stop it with
Ctrl-C. It keeps following after a turn ends.

```sh
socket=${EV_STATE:-"$HOME/.local/state/ev"}/ev.sock
curl -fsSN --unix-socket "$socket" -H "X-Ev-Client: reader-$$" \
    "http://localhost/v1/sessions/$session/events?after=0&view=compact" |
    jq --unbuffered -c '{seq, type}'
```

The response is NDJSON. Each line is a JSON object. HTTP chunks can
split a line or contain several lines. For the example above the replay
contained the following records.

| Sequence | Type | Meaning |
| --- | --- | --- |
| 1 | `session` | Directory, settings and incarnation. |
| 2 | `input` | The queue accepted the input. |
| 3 | `turn.start` | The server started a turn. |
| 4 | `message` | The server delivered the input to the turn. |
| 5 | `prompt` | Instructions and tools selected for the model. |
| 6 | `message` | The assistant's answer. |
| 7 | `turn.end` | The turn's ID, status and usage. |

A turn may contain many messages, tool calls and results. Match the
`turn_end.id` to the turn you started. Check `turn_end.status` for
`done`, `interrupted` or `error`. A `close` ends the conversation.
The HTTP stream can still carry archive records after it.

Replay reaches a `live` frame with the controller, activity and partial
text. Later `text` frames carry a turn, offset and delta. Replace the
partial text when the corresponding message arrives. Frames such as
`live`, `text`, `status`, `control`, `child.activity` and `ping` are
transient. They have no durable sequence.

### Reconnect without duplicating output

1. Save the last **applied** durable sequence together with the view,
   owner domain, session ID, incarnation and `X-Ev-Lineage` response
   header. Persist the matching state and cursor together.
2. Reconnect with `after` set to that sequence. Verify the owner and
   incarnation before reusing local data. Reject missing lineage.
3. If lineage changed or the server answers `409 cursor`, discard the
   old projection and start again at zero. Keep uncertain writes separate.
4. Apply records in order. Advance past unfamiliar durable record types.
   Treat a sequence gap as a reason to rebuild. Replace transient state
   at every `live`, including a second one on the same connection.

A slow reader can get a `ping` with `reason: "slow"`, then another replay
or a disconnect. Read continuously. Coalesce display updates **after**
applying records. The [Rust follower](../crates/ev-client/src/follow.rs)
uses a 45-second silence limit and retries with jitter.

Use `view=compact` for display. It drops message replay data and keeps
only the path from edit facts. Both views omit private reasoning and
checkpoint replay. For the native journal use the incarnation-specific
[records route](http-api-routes.md#files-and-attachments).

## Control and retries

The session ID names a conversation. The incarnation distinguishes
different lifetimes under that ID. The lineage identifies a particular
journal history. The owner domain (`server_id`, `account_id`) identifies
the server account. Match all of them before reconciling a write.

Reading a session or following events takes no control. When there is no
controller an admitted client can submit a command. If another client
controls it, ask the user before taking over. An explicit
`control.claim` can replace the controller. Use `control.release` when
finished. Supply the observed `expected_incarnation` on both commands.

To transfer control with an ordinary input, set `take_control: true`
and `expected_incarnation` on the input. Send either a queue without
`turn` or a steer with the running `turn`. A refusal or replay does
not transfer control. A stale steer must not silently become a queue.

### Recover a lost reply

For a production client, save the original target, input ID and exact
request **before** sending. The short script above prints IDs only.

* On a lost create reply, retry with the original session ID and creation
  parameters. Check the returned session. Reuse can return the current
  settings even when the retry asked for different ones.
* On a lost input reply, read `GET /v1/sessions/{id}/inputs/{input}`
  on the original owner. Check ID, incarnation, lineage and sequence.
  The reply omits the message text.
* `queued` means admitted. `delivered`, `discarded` and `consumed`
  include a `resolved_seq`. Follow the journal for the result.
* If the server cannot establish the outcome, keep the draft and show
  the uncertainty. A retry must retain the request, guards and IDs.
  Never retarget it to a replacement session.

For Plan mode, send `input.submit_plan` with `lineage` and a nested
`input`. Put the incarnation and optional takeover inside `input`.
For a queued draft, set top-level `expected_planning` to the selected
mode. Omitting it requires Plan. Check for a conflict if the mode or
journal changed while the user was writing.

## Handle refusals

Use the HTTP status and `code`. Some responses also carry a `reason`.
Show `error` to the user. For example, omitting the client header on a
session read returned HTTP 400 with this body.

```json
{"code":"invalid","error":"missing client header"}
```

| Status | Action |
| --- | --- |
| 400, 405 | Check field names, method, client header and path. |
| 401, 403 | Check the listener and its access rules. |
| 404 | Check the resource and owner before retrying. |
| 409 | Read the code. `not_controller`, `cursor` and revision conflicts need different handling. |
| 410 | The session is closed. Stop sending work. |
| 413 | Check the route's body limit. |
| 500 | Inspect the server log. For `saved_uncertain`, reload the file before deciding whether to save again. |

## Inspect server timings

```sh
curl -fsS --unix-socket "$socket" -H "X-Ev-Client: timing-$$" \
    http://localhost/v1/server/timing |
    jq '.requests[] | {route, count:.time.count, total_ns:.time.sum_ns}'
```

Counters accumulate since server start. Compare two samples over a
known interval. Request histograms group by route pattern. A stream
counts as one response when it is ready. These times exclude socket
writes and display work.

Each histogram has `counts`, `upper_ns`, `count` and `sum_ns`. The
last bucket is open ended. Global turn totals cover finished regimes.
Each loaded session also reports its current turn, subscribers and
longest journal sync.

| Metric | Kind | Unit | Meaning |
| --- | --- | --- | --- |
| `journal_sync` | histogram | ns | The duration of each journal sync. |
| `worst_sync_ns` | maximum | ns | A session's longest sync of its written records since it loaded. |
| `lock_wait` | histogram | ns | Time a thread blocked on a contended lock taken through the session crate's `lock` helper, including each session's own. |
| `requests` | histogram | ns | Time to answer each HTTP request, as a histogram per route: the server's processing time, from reading the request head to the handler's response being ready, before compression and any socket write. |
| `other_ns` | counter | ns | Turn-thread time outside the other regimes. |
| `model_ns` | counter | ns | Turn-thread time in provider calls (model turns, compaction, diagram repair) and the hosted Claude Code runtime's run. |
| `tools_ns` | counter | ns | Turn-thread time in tool calls, including a subagent wait inside one. |
| `human_ns` | counter | ns | Turn-thread time waiting for a person's answer. |
| `journal_ns` | counter | ns | Turn-thread time writing and syncing journal records. |
| `lock_ns` | counter | ns | Turn-thread time blocked on a contended lock in the session code. |
| `dropped` | counter | count | Transient frames a full subscriber queue could not take. |
| `removed` | counter | count | Subscribers removed because their full queue could not take a record, a `live` frame, or a passive subscriber's text delta. |
| `reattached` | counter | count | Event streams that attached again to a loaded session after their subscription ended, within the same response. |
