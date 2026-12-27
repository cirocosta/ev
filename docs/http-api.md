# HTTP API

Use this guide to connect a client, send its first prompt, and recover when a
connection drops. The [wire reference](http-api-routes.md) lists routes, command
payloads, response fields, and limits. The CLI and desktop viewer use this same
HTTP/1.1 API under `/v1`.

## Reach the server

Start the server with `ev serve`. Choose the listener for your client:

| Listener | How to reach it | Who can use it |
| --- | --- | --- |
| Unix socket | `$EV_STATE/ev.sock`; `EV_STATE` defaults to `~/.local/state/ev` | Any process that can open the socket (mode `0600`, state directory `0700`). |
| TCP | Explicit `ev serve --listen IP:PORT` | Send `Authorization: Bearer TOKEN` on each request. |
| Tailnet | The server's Tailscale address, first free port 7448–7457; discover with `ev machines` | A Tailscale device owned by the machine's owner. The TCP bearer also works here when a TCP listener is configured. |

The Unix socket is trusted. Local-only routes return `403` on network
listeners, and network callers cannot choose a new session's environment.
Sessions run commands and edit files as the server user. Treat the bearer
as a login to that account. The TCP listener speaks plain HTTP; use a
tunnel or TLS proxy outside a trusted network. See [Remote work](remote.md).

### Socket path length

Both server and client must use the same `EV_STATE`. If startup reports that
the Unix socket path is too long, select a shorter **private** state directory.
The platform limit is lower on macOS than on Linux.

### TCP and the token

The server reads `$EV_STATE/server-token` and creates it with mode `0600`
and 64 random hexadecimal characters if missing. For a loopback listener:

```sh
state="${EV_STATE:-$HOME/.local/state/ev}"
token="$(cat "$state/server-token")"
curl -fsS -H "Authorization: Bearer $token" http://127.0.0.1:7000/v1/info
```

### Tailnet

Tailnet listening is on by default. Disable it with
`ev serve --tailscale=false` or `"tailscale": false` in
`$EV_HOME/settings.json` (`EV_HOME` defaults to `~/.ev`). The server
asks the local Tailscale daemon to identify callers and caches an admitted
address for 60 seconds.

### Requests the server refuses before routing

On network listeners, missing or invalid credentials return `401`
(`unauthorized`). A nonempty `Origin` or any `Sec-Fetch-Site` returns
`403`. Use an authenticated native client or script, not a browser page.

## Identify your client

Except for `GET /v1/info` and `POST /v1/shutdown`, send `X-Ev-Client`:
a nonempty value of at most 256 visible ASCII characters. Use one distinct
name per process and keep it stable for the life of that client. It
identifies who performed an action and who owns session control. It is
not a credential. A missing header returns `400`.

## API version

Check `GET /v1/info` before using a server. Match the protocol version
(currently `9`), then check capabilities separately. The example below
requires `session-inputs-v3` for guarded submission. For remote work,
retain both fields from `owner_domain` to recognize the same owner on
reconnect.

### Server info

`GET /v1/info` returns this object.

| Field | Meaning |
| --- | --- |
| `api` | The API version, a number. |
| `build` | The server's build string. |
| `name` | The machine's name on the tailnet; empty when the tailnet listener is not up. |
| `defaults` | The settings a new session gets: `provider`, `model`, `effort`, `permissions`. |
| `capabilities` | A list of strings. `"session-page-v1"` and `"session-inputs-v3"` advertise [session paging and guarded input](http-api-routes.md#session-pages-and-input-recovery). `"guarded-answer-v1"` advertises [guarded blocking answers](http-api-routes.md#questionanswer). `"conditional-file-read-v1"` advertises [conditional file reads](http-api-routes.md#session-files). `"assistant-v1"` advertises the [assistant](http-api-routes.md#assistant). `"pull-write-viewer-v1"` advertises `expected_login` on a pull request write and the repository-scoped operation read. `"jira-browse-v1"` requires configured [Jira](http-api-routes.md#jira). `"goals-v2"` requires [goal tools](http-api-routes.md#goal-tools). |
| `sessions_directory` | The directory that holds the session logs. |
| `owner_domain` | `server_id` and `account_id`: 32 hexadecimal characters each, stable for this installation and account. |
| `service_providers`, `service_defaults` | The configured providers and the effective role assignments; see [provider configuration source](../crates/ev-server/src/providers.rs). |
| `host` | A report of the machine: `os`, `arch`, `cpus`, `dir`, `checkouts`, `sessions` (counts of loaded sessions), `shells`, and load, memory, and disk figures. |

`host.checkouts` is the last completed scan of the server's working directory.
It is empty until the first successful scan. A report requests a background
refresh if at least 60 seconds have passed since the last attempt finished.
It does not wait for discovery to return health or version information.
Checkout paths that cannot be represented as UTF-8 are omitted, not renamed.
If the working directory itself is not UTF-8, `host.dir` is an empty string.

## A complete exchange

Save this as a script and run it from the directory you want the **local**
server to use. It needs `curl`, `jq`, `openssl`, and a configured model
provider. It creates an idle, read-only session, opens its stream, waits for
the initial `live` frame, and then sends a prompt. It prints NDJSON to
stdout and the submit acknowledgement to stderr. Watch for an assistant
`message` and the matching `turn.end`, then stop the follower with Ctrl-C.

```sh
#!/bin/sh
set -eu
sock="${EV_STATE:-$HOME/.local/state/ev}/ev.sock"
client="http-example-$(openssl rand -hex 16)"
base=http://localhost/v1
call() {
  curl -fsS --unix-socket "$sock" -H "X-Ev-Client: $client" "$@"
}
post() {
  call -H 'Content-Type: application/json' --data "$1" "$2"
}

info="$(call "$base/info")"
printf '%s\n' "$info" |
  jq -e '.api == 11 and (.capabilities | index("session-inputs-v3") != null)' >/dev/null

id="$(openssl rand -hex 16)"
input="$(openssl rand -hex 16)"
create="$(jq -nc --arg id "$id" --arg cwd "$PWD" \
  '{id:$id,cwd:$cwd,permissions:"read-only"}')"
entry="$(post "$create" "$base/sessions")"
incarnation="$(printf '%s\n' "$entry" |
  jq -er '.incarnation | select(type == "string" and length > 0)')"

session="$base/sessions/$id"
claim="$(jq -nc --arg life "$incarnation" \
  '{type:"control.claim",expected_incarnation:$life}')"
post "$claim" "$session/commands" >/dev/null

request="$(jq -nc --arg id "$input" --arg life "$incarnation" \
  '{type:"input.submit",id:$id,mode:"queue",expected_incarnation:$life,
    text:"In one sentence, explain what an API is. Do not call any tools."}')"

call -N "$session/events?after=0" | (
  sent=false
  while IFS= read -r line; do
    printf '%s\n' "$line"
    if [ "$sent" = false ] &&
        printf '%s\n' "$line" | jq -e '.type == "live"' >/dev/null; then
      sent=true
      post "$request" "$session/commands" >&2
      printf '\n' >&2
    fi
  done
  [ "$sent" = true ]
)
```

Use a fresh session ID to create a different session. If a creation reply
is lost, repeating the same ID and directory can recover the original
entry. That replay does not compare all settings. Read the returned entry
instead of assuming a replay applied new settings.

### Approve a tool call

With `ask` permissions, a tool can pause the turn for an `approval`.
Inspect the `tool` and `effect` and the arguments on the assistant tool
call named by `call_id`. The controlling client sends `approval.decide`
using the observed `approval.id`. Approval lets the tool act as the server
user. Refusal gives the model a failed tool result; it does not approve the
next request. Some calls also require a decision in `full-access`. The
read-only example does not grant approvals. See the
[command reference](http-api-routes.md#session-commands).

## The session entry

Session creation, a single entry read, and each row of a list return the
same summary derived from the journal. Poll it for the current state if
you do not need replay. Treat `incarnation` as the identity of this
creation, not a property you can infer from a session ID. Retain the entry's
current turn or proposal when presenting actions on those objects.

A recorded open turn can survive a restart without a live worker. For a current
local child's activity, use [linked session status](http-api-routes.md#linked-session-status)
while displaying its parent, and treat missing or stale observations as unknown.

| Field | Meaning |
| --- | --- |
| `id`, `cwd` | The session id and its working directory. |
| `incarnation` | A durable identity assigned at creation. Older journals can lack it. Use it to guard input and archive requests. |
| `status` | `idle`, `running`, `approval` (a tool call waits for a decision), `question` (the model waits for an answer), `provisioning` (a workspace is not ready), or `closed`. |
| `provisioning` | Present for a volume workspace. `ready` says whether setup finished. A failed attempt reports `error.message` and may include `error.code`; successful setup clears the error. A session [recorded before its sources](http-api-routes.md#volumes) queues input meanwhile; retry preparation with `POST /v1/sessions/{id}/workspace`. |
| `title`, `meta` | The shown title, and the title and description that a person set. `meta.title_revision` and `meta.description_revision` are the `seq` of the record that last set or cleared each one, absent when none did. |
| `provider`, `model`, `effort` | The settings that the next turn uses. |
| `permissions` | The permission mode, fixed when the session started: `full-access`, `ask`, or `read-only`. Servers before this field leave it out. |
| `controller` | The client name that holds control; empty when none does. |
| `last_seq` | The `seq` of the last record in the log. |
| `turn` | The id of the running turn; empty when none runs. |
| `queued` | The number of inputs that wait in the queue. |
| `activity` | What the running turn does now, for display. |
| `created`, `updated` | RFC 3339 times. |
| `ended` | Present after a turn ended: `turn`, `status`, `time`, `error`, and `usage` of the last one. |
| `companion_usage` | Present once a session label recorded its model call: what those calls used, which no turn's `usage` includes. It holds `calls`, their summed `usage`, and `models`, a list with `model`, `calls`, and `usage` for each model. A `usage` leaves out `cost_usd` when the provider reported no cost. See [session context source](../crates/ev-session/src/lib.rs). |
| `approval`, `question` | Present while one waits: the payload of the waiting record, including its `id`. |
| `waiting_question` | Present while [nonblocking question cards](http-api-routes.md#nonblocking-session-questions) wait for a reply. `count` is the number of waiting cards, not the number of questions. `text` is the first question on the oldest waiting card. These cards do not change the session status. |
| `proposal` | Present while a plan presented in Plan mode waits for review and no turn runs: `version`, the revision of the saved plan. |
| `labels`, `label_revision` | Effective organizational labels and their guarded edit revision. See [session labels](http-api-routes.md#session-labels). |
| `watchers`, `shells` | The number of open event streams and of running shells. |

Other fields appear only when relevant, including `goal`, `plan`, `parent`, `fork`, `archive`, `repo`, and `assistant` (see [the assistant](http-api-routes.md#assistant)). The [server fixture](../crates/ev-server/tests/fixtures/http-v11.json) checks creation and invalid inputs.

## Session control

Reads, including the event stream, need no control. Writes go through the
controller. If no one controls the session, any admitted client can send
commands. `control.claim` can replace another client; do not claim
silently to bypass `not_controller`. Send `control.release` when you are
done, so the next client needs no takeover. Guarded mutations can request
takeover as part of a single accepted mutation where the command supports it.
Use the `incarnation` you observed; do not adopt a new one behind the
person's back.

## Accepted is not completed

The command's `200` means the request was handled, not that a model replied.
An ordinary command's `seq` is the sampled journal high-water mark, not a
receipt for a specific append; it can include unrelated records. Follow the
durable `input` with the ID you supplied, then the user `message` that
delivers that input and `turn.end` for the corresponding turn. That final
record reports `done`, `interrupted`, or `error`. The assistant `message`,
not the HTTP acknowledgement, contains the response.

Other endpoints may return `202` with an operation to poll, or `200` followed
by an NDJSON progress stream whose final frame reports success or failure.
Do not treat a started operation or a streaming header as completion.

### Guard a Plan-mode draft

Use the same session and client. In an **idle** session, send `planning.set`
with `enabled: true` and the entry's `expected_incarnation`. Read the
actual `lineage` from the receipt. Send `input.submit_plan` using that
lineage, `expected_planning: true`, and a nested queued input carrying a
fresh ID, the draft text, and `expected_incarnation`. For a guarded Go
draft, use `expected_planning: false` with the current journal's lineage.

The guard checks the selected mode, including a pending change, not a
unique activation of that mode. If the operator switches modes, a stale
draft can fail rather than act in the wrong mode. A steer is a separate
operation with a guard on the visible running turn; do not switch a queued
draft into a steer to make a retry pass. See the
[the guarded Plan input contract](http-api-routes.md#inputsubmit_plan) for the nested
request shape.

### Recover a submitted input

Persist the exact request and input ID before sending, along with the
selected owner, session ID, incarnation, and known lineage. After a lost
reply, check the original owner's input lookup with the same ID. An
admission receipt or matching input state is evidence that the input
entered the session, not that the model acted on it. Do not automatically
re-send to a different owner or incarnation.

If retry is appropriate, repeat the **same** request, not one with new IDs,
a newly observed lineage, or weakened guards. An exact Plan retry can
recover the old admission even after the selected mode changes; a lineage
change still makes the request unsafe to repeat. If the selected owner
cannot prove the result, retain the draft and surface uncertainty.
See [input recovery](http-api-routes.md#recover-input).

## Event streams

`GET /v1/sessions/{id}/events?after=N` returns `application/x-ndjson`:
one JSON object per line. The server replays records after `N`, sends an
initial `live` frame, then follows new work. Durable records have `seq`;
transient `live`, `text`, `status`, `control`, `child.activity` and `ping`
frames do not. Persist the last **applied** durable sequence, not the last
line received. Transient output does not replace the final `message`.

Use `view=compact` consistently for display when you do not need all
public record fields. Both views omit private reasoning and checkpoint
replay. Neither is a substitute for a lossless owner journal export.

Before applying replay on a reconnect, compare the response's
`X-Ev-Lineage` with your saved lineage. It identifies this journal history
and can change on repair, replacement, or restart. A successful event
stream must include a valid, nonempty lineage; reject a response that
omits it. If the lineage differs or the server returns `409` with `cursor`,
discard the incomplete replay and start from `after=0`. Do not edit the journal while the server
is running. Use backoff with jitter to spread reconnects; the official
client considers 45 seconds of silence a lost connection.

A `ping` with `reason: "slow"` announces that the server dropped a slow
subscription. The response can then replay from the last sent durable
record and issue a new `live` frame if lineage is unchanged. Otherwise it
closes. Replace transient state on `live`; do not advance a cursor from
`ping`, even if it carries a `missed` count.

The full stream preserves record bytes except for required redaction. Compact also removes `message.replay` and keeps only `path` in `message.facts.edit`. Both keep the same ordering, sequences, and transient frames. A `live` snapshot gives `lineage`, `controller`, `status.activity`, and partial `text`; later `text` frames give `turn`, `offset`, and `delta`. A `control` frame names the controller in `client`.

The server removes a follower when its 1,024-frame queue fills. The first ping comes after 7.5–15 seconds of jitter, then every 15 seconds. The official client uses 45 seconds of silence to detect a lost connection and retries with jitter, starting at 200–400 ms and capping at 2.5–5 seconds.

### Records of a turn

A record or frame carries its payload under a key named after its
`type`, with `.` replaced by `_`: a `turn.start` record has a
`turn_start` object. A field that holds its default value (an empty
string, `false`, an empty list) may be absent. Skip a `type` that you do
not know, but still advance your cursor past it.

These are the records a client handles to follow a turn, in the order
they usually appear:

| `type` | Payload fields | Meaning |
| --- | --- | --- |
| `input` | `id`, `text`, `mode`, optional `attachments` | An accepted input. Ordinary submissions keep the client's ID; the server chooses it for owner-generated inputs such as a Goal's initial input. |
| `turn.start` | `id`, optional `notice` | A turn began. `id` names the turn. `notice` is exact harness boundary text delivered before the input after a fork or settings change. |
| `message`, `role` `user` | `text`, `input` | The turn delivered the input with that id to the model. |
| `reasoning` | `turn`, `duration_ms`, optional `text` | Both views normally include one per successful Codex turn request that returns reasoning. The server may omit it to make room for the response. `turn` names the `turn.start` id. `duration_ms` is wall time from request start to the successful attempt's first output item, including any retries, not model compute time. `text` is the provider summary, if available. |
| `message`, `role` `assistant` | `text`, `tool_calls`, optional `phase` | Model output. Each tool call has `id`, `name`, and `arguments` (a JSON object). See [tools](tools.md). |
| `approval` | `id`, `call_id`, `tool`, `effect` | The tool call `call_id` waits for a decision. `effect` describes what it would do. Answer with `approval.decide`. |
| `decision` | `approval`, `approved`, optional `reason` | The decision on that approval. |
| `question` | `id`, `call_id`, `questions` | The model asks the person. Each question has `question`, `hint`, `options` (each with `title`, `description`, `recommended`), and `multiple`. Answer with `question.answer`. |
| `answer` | `question`, `answers`, optional `reason` | The answer; without `answers`, the question was withdrawn. |
| `message`, `role` `tool` | `tool_call_id`, `text`, `failed`, `interrupted`, `skipped` | The result of one tool call. A denied call has `failed` true. |
| `turn.end` | `id`, `status`, `error`, `usage`, optional `reason` and `connection` | The turn ended. `status` is `done`, `interrupted`, or `error`; `error` holds the reason for the last. `usage` counts `input_tokens` and `output_tokens`, among others. |

A `turn.end` with `status` `error` may name a repair in `reason`:

- `compaction`: the summary of earlier messages failed and the session
  waits. Send an input with `resume`; see
  [`input.submit`](http-api-routes.md#inputsubmit).
- `credentials`: the turn's provider connection has no API key, so
  nothing was sent. `connection` holds the ID of that connection, and
  `error` says how to save a key; see
  [provider routes](http-api-routes.md#providers-and-models).
  The session is idle: after the repair, send the input again.

Treat an empty `reason`, or one that you do not know, as no repair.
`connection` is present only with `credentials`.

See the [recorded approval exchange](../crates/ev-protocol/tests/fixtures/approval.jsonl) and the [Rust event types](../crates/ev-protocol/src/event.rs) for complete payloads. Other stream endpoints are in the [reference](http-api-routes.md#other-ndjson-streams).

## Conventions

**Bodies and paths.** A JSON request body is an object; unknown fields give `400`. Success with no result returns `{}`. Paths are percent-decoded into nonempty UTF-8; a trailing slash matches the same route. Session, input, goal, and notification action IDs are 32 lowercase hexadecimal characters.

**Limits and compression.** The default body limit is 2 MiB (`413`); the body deadline is 30 seconds (`408`) and the head deadline is 10 seconds. With `Accept-Encoding: gzip`, network listeners compress `200` JSON or NDJSON responses of at least 1,400 bytes. The Unix socket never compresses.

**Conditional reads.** A strong session entry or list `ETag` gives an empty `304` on matching `If-None-Match`. Reapply filters and rank by update time descending, then raw ID ascending. A list owner may ignore `last=1..64`; omit it for extra client-side filters. For a [voice room snapshot](http-api-routes.md#session-voice-rooms), `?since=<revision>` for the same room can return `200 {"unchanged":true}`; keep the snapshot. An invalid, missing, or changed revision returns a full snapshot.

**Pagination.** Peer routes return `next_after` for `?after=`, with a default limit of 10 and maximum of 20. The [session page route](http-api-routes.md#page-sessions) uses different opaque cursors.

### Errors

Every error has the same body, and the HTTP status carries the class:

```json
{"error": "another client controls this session", "code": "not_controller"}
```

`error` is text for a person. Branch on the stable `code`. Some errors
also provide a stable `reason` for a more specific conflict.

| Status | `code` | Meaning |
| --- | --- | --- |
| 400 | `invalid`, `cancelled` | Malformed request, unknown field, bad id, or a value out of range; `cancelled` when the work was cancelled before it finished. |
| 401 | `unauthorized` | Missing or wrong token, or not the owner's device. |
| 403 | `forbidden` | A local-only route called over the network, a browser request, or a path the server may not read. |
| 404 | `not_found` | Unknown route, session, file, or other resource. |
| 405 | `invalid` | The route exists but not for this method. The `Allow` header lists the methods. |
| 408 | `invalid` | The request body timed out. |
| 409 | `conflict` | The request lost a race or contradicts recorded state, such as an id reused with other content. |
| 409 | `not_controller` | Another client controls the session. |
| 409 | `cursor` | An event stream cursor is past the end of the log. |
| 409 | `archive_incarnation_mismatch` | The request names another incarnation of this session ID, or the journal has no incarnation. |
| 409 | `archive_turn_mismatch` | The active turn does not match the archive request's `expected_turn`. |
| 410 | `closed` | The session is closed. |
| 413 | `invalid` | The body exceeds the route's limit. |
| 500 | `internal` | A server fault; details are in the server log. |
| 500 | `saved_uncertain` | A file was replaced but the server could not confirm it. Reload before you retry. |
| 503 | `unavailable` | Something the request needs is not ready or not reachable. |

A transport failure or `503` does not prove a write never ran. The official client retries safely repeatable requests after transport errors or `408`, `429`, `502`, `503`, or `504`. See [Recover a submitted input](#recover-a-submitted-input) before retrying a write.

## Conditional archive

Send the entry's `expected_incarnation` and the turn you actually confirmed
as `expected_turn` (`""` for idle). For an EV-owned workspace also send
`discard_owned_volume:true`. Publish or copy work before archiving.
For a cleanup retry after the selected life is confirmed closed, send its
`expected_incarnation` and original discard intent; omit a new turn guard.
See
[Archiving a session](http-api-routes.md#archiving-a-session).

## Warm GitHub pull requests
See also the [GitHub routes](http-api-routes.md#github).

On the selected EV server, add `warm=1` to
`GET /v1/github/repos/{owner}/{name}/pulls` with `state=open` (the default).
Unflagged lists and other filters are unchanged. Opt-in list replies are
`Cache-Control: no-store`.

A server with `warm_pull_requests_per_hour: 0` returns HTTP `503` with
`code: "unavailable"` and `reason: "github_warm_pulls_disabled"`.
Use the unflagged list on that reason, not on other `503` responses.

| Field | Meaning |
| --- | --- |
| `source` | `warm` is a saved first page; `live` is a revalidated first page or a live tail; `loading` means there are no servable rows yet and the initial check is still running. Do not treat loading as an empty repository. |
| `fetched_at` | UTC timestamp of the first page's last successful check, including a GitHub `304`. Present when serving first-page rows. |
| `revision` | Opaque version of the first page's ordered rows and continuation. Unchanged checks advance `fetched_at` without changing this version. Live tails echo it. |
| `stale` | On page 1 with a snapshot: the last check failed or the last success is at least six minutes old. |
| `checking` | On page 1: a check is in flight. If `source` is `loading`, retry the first page. A cold or explicit refresh wait is capped at five seconds. |
| `has_more` | On a warm reply, `true` if the saved page had a continuation, otherwise `false`. On a loading reply, `null` because there is no servable saved page. This hint does not authorize paging. |
| `next`, `paging` | A warm or loading first page has `next: null` and no `paging`. Only a successful live first page can start a paging run. Pass its `paging` unchanged with `warm=1&page=<next>` for each following page. |

Before paging or on pull-to-refresh, request page 1 with `warm=1&refresh=1`.
Keep rendering any warm rows while the check runs. Replace the prefix and
continuation together if `revision` changes, and discard replies from the
old run. A stale reply has no usable continuation; retry revalidation rather
than attaching a live tail. A `409` on a superseded tail means restart at page 1.
This fences changes to EV's first page; GitHub's live offset paging can still
move underneath a run. Neither `revision` nor `paging` pins GitHub's ordering.

The server keeps at most 30 projected rows (128 KiB serialized) per repository
for the first 64 configured repositories. Snapshots are in memory only and
scoped to the local GitHub config and resolved credential. The server checks
the local allowlist before each serve. Upstream revocation is only discovered
on revalidation; a known access denial evicts the snapshot and returns an error.
On transient failures the server may serve last-good rows for at most 30 minutes
from the last successful check. See the [warm-list implementation](../crates/ev-session/src/github/warm.rs) for the
rate ceiling and opt-out.

## Live Voice rooms

Live Voice v1 is a preview. Use the session's **same verified EV server and origin**, not the default machine. Explain that the microphone sends audio to EV, which relays it to Codex using the server's own realtime login. The device owns capture and playback. Do not substitute Dictate, another machine, or local ASR/TTS. An enabled coding role does not imply realtime is configured; check the [room route](http-api-routes.md#session-voice-rooms).

Use normal EV authentication and a stable `X-Ev-Client` attachment. Use HTTPS/WSS on ordinary routed connections, reject redirects (including upgrades), and do not relax the platform's transport trust policy. The caller supplies a random lowercase UUIDv4 attempt for each explicit Start. Treat the attempt as a secret: do not log or persist it. Scope capture and playback to verified owner and origin, session, attachment, room, and generation, including items already queued locally.

### Admission and control

Do not use legacy CLI voice through a different server concurrently
with a native room. Servers do not share room admission authority.

- Admission is not joined. Attach media within 10 seconds; wait for provider, target, and transport to be ready **and** the local audio path to be ready before allowing capture. Do not buffer pre-join speech.
- If admission's reply is lost, retry the same attempt only within the 10-second admission window on the original owner and origin, not after restart. To end instead, release by attempt, even without a room ID. Wait for `204` before sending a fresh Start. A cancelled, timed-out, or lost release does not acknowledge cleanup; retry that release, not create. Never reuse an ended attempt. The owner fences cancellation and admission under one lock; see [the source and race tests](../crates/ev-server/src/voice/room/tests.rs).
- Serialize control requests. If the result is unknown, a status poll is not a receipt; stop capture/playback, end the room, and require a fresh Start. Never automatically retry an uncertain interrupt.
- Media has exactly one attachment and cannot be reconnected. Reply to pings (about every two seconds; an unresponsive attachment expires around six seconds). On media loss, Close, route switch, or permission loss, immediately stop capture and discard playback; release the old room on its own origin. If the transport cannot deliver Close, read status there for the diagnostic.
- On iOS, a started room can stay joined across backgrounding and screen lock; this never unmutes it. An interruption or media services reset stops local audio immediately and ends the room. Do not wait for an interruption-ended notification. Rejoin is an explicit new Start, after the old generation's release returns `204` or `404`.

### Capture and playback fences

Send [binary PCM frames](http-api-routes.md#binary-media), not JSON. Sequence numbers strictly increase across epochs in each direction; gaps are permitted. Ignore repeats, regressions, stale ownership, expired data, and obsolete playback epochs. Do not retry audio or play accumulated audio after a stall.

At **Mute** tap, gate capture and discard queued audio. Keep capture gated through the matching successful Unmute reply. Stamp capture when acquired with the acknowledged `capture_epoch`, not when sent. Never assume epoch zero if an older snapshot omits the field. The owner drops mismatched capture epochs without ending the room.

At **Interrupt** tap, gate playback before flushing. Drop all packets until the matching successful reply, even packets carrying a newer epoch. After the acknowledgement, reject anything older than its fence or the latest known epoch. The owner can advance playback epoch when discarding provider playback; adopt newer epochs from packets or status, never lower ones. Interrupt gates EV playback but does not promise an explicit cancellation of provider generation.

### Room state and ephemeral text

Poll snapshots separately from media. `connecting` is not joined; `ready` describes the server side. `listening` and `speaking` reflect a recent PCM level, not speech recognition. `muted` remains authoritative even when the assistant speaks. Stop local audio on `ending`; `ended` and `error` are terminal. An abnormal end may carry `cause: "media_lost"` and allow an explicit Rejoin.

An ephemeral transcript entry has `type: "transcript"`, `id`, `role` (`user` or `assistant`), `text`, and `final`. Replace retained entries by ID in insertion order: finals or corrections can supersede previous text. This bounded window is a preview; do not use it to send commands or answer an approval. Read the ordinary [session stream](#event-streams) for durable history.

### Regular session thread

The durable `voice` payload carries `action` and `by`; utterances add `role`, `text` and optionally `utterance_id`. Native records carry `room` and `generation`: within one server and session, match preview `id` to `utterance_id` only under that same room and generation. Keep a preview until its journal row is displayed. A correction updates the same row; never deduplicate by text. Legacy utterance IDs are scoped to the previous legacy Start and do not match native-room previews. A missing ID is not a match.

For delegated work, `input.voice` records `request`, `human`, `revision`, and optional `correction`. Link delivery by `input.id` to the user message's `message.input` and `message.from: "voice"`. Corrections may revise pending work, not authorize repeating completed work. Room controls neither claim the coding session nor interrupt its turn or answer an approval. Ending voice leaves the coding session open.

## Inspect server timings
`GET /v1/server/timing` accumulates since server start. A histogram is `{counts,upper_ns,count,sum_ns}`: 24 doubling buckets from 1 µs, with exclusive upper edges and an open last bucket from 2³² ns. The server reports turn regimes under `turn` and subscriber counts under `fanout`, globally and per loaded session. Sessions also list `worst_sync_ns` and `subscribers` (`id`, `passive`, `fanout`). A session includes its current turn; server-wide totals count finished regimes. Missing counters are empty; ignore unknown fields.

`requests` lists `{route,time}` histograms in router order for routes observed so far, then `other` for unmatched or refused requests. The key uses the method and route pattern, not the raw path. Time starts after reading the request head and ends when the response is ready, excluding compression, socket writes, and backpressure. A stream counts once; if the caller leaves before the response is ready, it does not count.

| Metric | Kind | Unit | Meaning |
| --- | --- | --- | --- |
| `journal_sync` | histogram | ns | The duration of each journal sync. |
| `worst_sync_ns` | maximum | ns | A session's longest sync of its written records since it loaded. |
| `lock_wait` | histogram | ns | Time a thread blocked on a contended lock taken through the session crate's `lock` helper, including each session's own. |
| `requests` | histogram | ns | Time to answer each HTTP request, as a histogram per route: the server's processing time, from reading the request head to the handler's response being ready, before compression and any socket write. |
| `other_ns` | counter | ns | Turn-thread time outside the other regimes. |
| `model_ns` | counter | ns | Turn-thread time in provider calls (model turns, compaction, diagram repair) and the hosted Claude Code runtime's run. |
| `tools_ns` | counter | ns | Turn-thread time in tool calls, including a subagent wait inside one. |
| `human_ns` | counter | ns | Turn-thread time waiting for a person's approval or answer. |
| `journal_ns` | counter | ns | Turn-thread time writing and syncing journal records. |
| `lock_ns` | counter | ns | Turn-thread time blocked on a contended lock in the session code. |
| `dropped` | counter | count | Transient frames a full subscriber queue could not take. |
| `removed` | counter | count | Subscribers removed because their full queue could not take a record, a `live` frame, or a passive subscriber's text delta. |
| `reattached` | counter | count | Event streams that attached again to a loaded session after their subscription ended, within the same response. |

## Related

- [HTTP API wire reference](http-api-routes.md)
- [Remote work](remote.md)
- [Architecture](architecture.md)
