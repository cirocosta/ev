# HTTP API

The ev server owns sessions and exposes them over HTTP/1.1 under `/v1`.
The `ev` CLI, desktop viewer, and scripts use the same API.

The smallest request needs `curl` and a running server (any `ev` command starts one):

```sh
sock="${EV_STATE:-$HOME/.local/state/ev}/ev.sock"
curl --unix-socket "$sock" http://localhost/v1/info
```

[HTTP API routes](http-api-routes.md) lists the routes, including [Jira](http-api-routes.md#jira).
[Session commands](http-api-commands.md) describes the commands that drive a session.

## Reach the server

A server listens on up to three listeners. They serve the same routes but
admit callers differently.

| Listener | Enabled by | Who is admitted |
| --- | --- | --- |
| Unix socket `$EV_STATE/ev.sock` | Always | Any process that can open the socket. The server creates it with mode `0600` in a state directory with mode `0700`. |
| TCP | `ev serve --listen ADDR` | A caller that sends the bearer token. |
| Tailnet (a Tailscale network) | On by default; `ev serve --tailscale=false` or `"tailscale": false` in `$EV_HOME/settings.json` turns it off | A device that Tailscale reports as owned by the same user as the server's machine. When the server also has a TCP listener, the bearer token is admitted here too. |

`EV_STATE` defaults to `~/.local/state/ev` and `EV_HOME` to `~/.ev`.

**The Unix socket is the trusted listener.** Routes marked "local" in the
route reference answer only on it. A caller on the TCP or tailnet listener
gets `403` with `perform this operation on the executing machine`. A
network caller also cannot set a new session's environment: the session
receives the server's.

**The API gives full use of the server's account.** A session runs
commands and edits files as the user who runs the server. Treat the token
like a login for that account.

### Socket path length

A Unix socket path has a short, platform-defined maximum length, and the
limit on macOS is lower than on Linux. When `$EV_STATE/ev.sock` is too
long, the server fails to start with:

```text
<path>: too long for a Unix socket; set EV_STATE to a shorter directory
```

Set `EV_STATE` to a short directory, such as one directly under `/tmp`,
for both the server and its clients.

### TCP and the token

`ev serve --listen 127.0.0.1:7000` adds a TCP listener. `ADDR` must be an
IP address and a port. The server reads the token from
`$EV_STATE/server-token`. If the file does not exist, the server creates
it with mode `0600` and 64 random hexadecimal characters. Send the token
on every request:

```sh
token="$(cat "${EV_STATE:-$HOME/.local/state/ev}/server-token")"
curl -H "Authorization: Bearer $token" http://127.0.0.1:7000/v1/info
```

The server speaks plain HTTP. Put it behind a tunnel or a TLS proxy before
you expose it beyond a trusted network; see [Remote work](remote.md).

### Tailnet

With the tailnet listener on, the server binds its machine's Tailscale
address on the first free port from 7448 to 7457. It asks the local
Tailscale daemon who each caller is and caches an admitted address for 60
seconds. A caller that is not the owner's device gets `401` with
`caller is not a device of this server's owner`. `ev machines` lists the
servers that a local server finds this way.

### Requests the server refuses before routing

On the TCP and tailnet listeners, a request with a nonempty `Origin`
header or any `Sec-Fetch-Site` header gets `403` with
`browser requests are refused`, so web pages cannot call the API. A
request without a valid token or owner device gets `401` with code
`unauthorized`.

## Identify your client

Every route except `GET /v1/info` and `POST /v1/shutdown` requires an
`X-Ev-Client` header: a nonempty name of at most 256 visible ASCII
characters. Without it the server answers `400` with
`missing client header`.

The name is not a credential. It tells clients apart: sessions record it
on what the client does, and session control (below) is held by a client
name. Use a name that is unique per process. The official clients use
`<program>-<pid in hex>-<time in hex>`.

## API version

`GET /v1/info` returns `api`, the version number that the server speaks.
This build speaks version 9. The number is defined once, in
[lib.rs](../crates/ev-protocol/src/lib.rs), and the `ev` CLI refuses a
server whose number differs. Check it before you depend on the
shapes described here. The response is one JSON object:

| Field | Meaning |
| --- | --- |
| `api` | The API version, a number. |
| `build` | The server's build string. |
| `name` | The machine's name on the tailnet; empty when the tailnet listener is not up. |
| `defaults` | The settings a new session gets: `provider`, `model`, `effort`, `permissions`. |
| `capabilities` | A list of strings. It contains `"jira-browse-v1"` when [Jira](jira.md) is configured, `"archive-turn-precondition-v1"` and `"archive-incarnation-precondition-v1"` for [conditional archive](#conditional-archive) and `"pod-image-hint-v1"`, which accepts a separate `pod.image_hint` on volume-session creation. `"interrupt-take-control-v1"` supports [taking control with a guarded interrupt](http-api-commands.md#turninterrupt). `"decision-take-control-v1"` supports [taking control with a decision](http-api-commands.md#take-control-with-a-decision). It contains `"goals"` and `"goals-v2"` if the default work adapter supports [goal tools](http-api-commands.md#goal-tools), and `"goal-milestones-v1"` if goals record [milestones](goals.md#milestones). |
| `sessions_directory` | The directory that holds the session logs. |
| `owner_domain` | `server_id` and `account_id`: 32 hexadecimal characters each, stable for this installation and account. |
| `service_providers`, `service_defaults` | The configured providers and the effective role assignments; see [Providers](providers.md). |
| `host` | A report of the machine: `os`, `arch`, `cpus`, `dir`, `checkouts`, `sessions` (counts of loaded sessions), `shells`, and load, memory, and disk figures. |

## Conventions

**Bodies.** Requests and responses are JSON unless a route says otherwise
(images, blobs, tar archives, a WebSocket). A request body must be a JSON
object. Request types refuse unknown fields with `400`, so a misspelled
field is an error, not a silent default. A successful request with
nothing to return answers `{}`.

**Ids.** Sessions, inputs, goals, and notification action keys take ids
that the client chooses: exactly 32 lowercase hexadecimal characters, for
example from `openssl rand -hex 16`. Because the client chooses the id, a
request repeated after a lost response does not create a second thing.
`POST /v1/sessions` with an existing id returns that session when the
request names the same directory, and `409` when it does not. It does
not compare the model or the permission mode, with one exception: a
request for `read-only` whose id names a session in another mode answers
`409`. See the route reference.

**Path parameters** are percent-decoded and must be nonempty UTF-8. A
trailing slash names the same route.

**Body limits.** A JSON body may be at most 2 MiB unless the route
reference gives another limit. A larger body gets `413`. The body must
arrive within 30 seconds or the server answers `408`. Request headers
must arrive within 10 seconds.

**Compression.** Network listeners gzip `200` JSON or NDJSON responses of at
least 1400 bytes with `Accept-Encoding: gzip`. The Unix socket never compresses.

**Caching.** `GET /v1/sessions` and `GET /v1/sessions/{id}` return a
strong `ETag`. Send it in `If-None-Match` to get an empty `304` when nothing
changed. The session list is one unpaginated JSON array.

**Voice room status.** With `voice-room-revision-v1` in `/v1/info`, a full
[room snapshot](voice-room-protocol.md#room-state-and-ephemeral-text) includes a
room-local integer `revision` covering control state and the transcript window.
On GET status, send it as `?since=<revision>` for the same room. A match returns
`200 {"unchanged":true}`: keep the snapshot and count this as a successful poll.
An absent, invalid, or different revision returns the full snapshot.

**Pagination.** The peer routes page with `after` and `limit` query
parameters. `limit` defaults to 10 and may be at most 20. Each response
carries `next_after`: pass it as the next `after`.

### Errors

Every error has the same body, and the HTTP status carries the class:

```json
{"error": "another client controls this session", "code": "not_controller"}
```

`error` is text for a person. `code` is stable; branch on it.

| Status | `code` | Meaning |
| --- | --- | --- |
| 400 | `invalid`, `cancelled` | Malformed request, unknown field, bad id, or a value out of range; `cancelled` when the work was cancelled before it finished. |
| 401 | `unauthorized` | Missing or wrong token, or not the owner's device. |
| 403 | `forbidden` | A local-only route called over the network, a browser request, or a path the server may not read. |
| 404 | `not_found` | Unknown route, session, file, or other resource. Memory routes answer this while memory is off. |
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

The official client retries a request that is safe to repeat after a
transport error or a `408`, `429`, `502`, `503`, or `504`, on the
assumption that a proxy produced those during a cut.

## Warm GitHub pull requests

`github-warm-pulls-v1` in `/v1/info` advertises this wire contract, not local
GitHub configuration or access. On the selected EV server, add `warm=1` to
`GET /v1/github/repos/{owner}/{name}/pulls` with `state=open` (the default).
Unflagged lists and other filters are unchanged. Opt-in list replies are
`Cache-Control: no-store`.

If the capability is absent, use the unflagged list. A server with
`warm_pull_requests_per_hour: 0` still advertises the contract but returns
HTTP `503` with `code: "unavailable"` and `reason: "github_warm_pulls_disabled"`.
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
from the last successful check. See [GitHub configuration](github.md) for the
rate ceiling and opt-out.

## The session entry

`POST /v1/sessions`, `GET /v1/sessions/{id}`, and each element of
`GET /v1/sessions` return the same object, the session entry. It is a
summary that the server derives from the session's log. You can poll it
instead of following the event stream.

| Field | Meaning |
| --- | --- |
| `id`, `cwd` | The session id and its working directory. |
| `status` | `idle`, `running`, `approval` (a tool call waits for a decision), `question` (the model waits for an answer), `provisioning` (a server-managed workspace is not ready), or `closed`. |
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
| `companion_usage` | Present once a session label recorded its model call: what those calls used, which no turn's `usage` includes. It holds `calls`, their summed `usage`, and `models`, a list with `model`, `calls`, and `usage` for each model. A `usage` leaves out `cost_usd` when the provider reported no cost. See [Companion usage](context.md#companion-usage). |
| `approval`, `question` | Present while one waits: the payload of the waiting record, including its `id`. |
| `project_id`, `project_revision` | The work project of the session and the revision that `project.move` expects. |
| `watchers`, `shells` | The number of open event streams and of running shells. |

Other fields appear when they apply, such as `goal`, `plan`, `parent`,
`fork`, `archive`, and `repo`. Ignore fields that you do not know.

The server's [contract fixture](../crates/ev-server/tests/fixtures/http-v9.json)
checks these fields for `POST /v1/sessions` with
`{"id": "22222222222222222222222222222222", "cwd": "/tmp"}`:

```json
{
  "id": "22222222222222222222222222222222",
  "cwd": "/tmp",
  "title": "",
  "status": "idle",
  "model": "gpt-6.1-terra",
  "effort": "low",
  "permissions": "full-access"
}
```

The same fixture records that a field the request type does not define
answers `400` with code `invalid`, and so does an `id` that is not 32
lowercase hexadecimal characters, with
`session and input ids need 32 lowercase hex characters`. The test
compares status and `code` only, so take error text from the code, not
from the fixture.

## Session control

A session accepts commands from one client at a time, its controller. A
session with no controller accepts commands from any client. The
`control.claim` command makes the caller the controller and takes control
from whoever held it. After that, commands from another `X-Ev-Client` get
`409` with code `not_controller`. Reading a session, including its event
stream, needs no control.

## Conditional archive

- With `archive-turn-precondition-v1`, send the confirmed turn ID in `expected_turn`, or `""` for idle. The server checks it under the closing lock even with `force`.
- With `archive-incarnation-precondition-v1`, send the selected entry's nonempty `incarnation` as `expected_incarnation`, on each archive PUT, including a retry after a cleanup error. The server checks it before stopping children, canceling work or draining a closed session.

Both fields reject `null`. Omit a field for legacy behavior. See [archive refusals and retry rules](http-api-routes.md#archiving-a-session).

## Accepted is not completed

A command returns as soon as the server records it. The work that it
starts runs afterward.

```mermaid
sequenceDiagram
    participant C as Client
    participant S as Server
    C->>S: POST commands (input.submit)
    S-->>C: 200 {"seq": N}
    Note over S: the turn runs
    S-->>C: events stream: turn.start ... turn.end
```

The response to `POST /v1/sessions/{id}/commands` is `{"seq": N}`: the
length of the session's log when the server accepted the command. Every
record that the command itself appended has a `seq` of at most `N`, so a
follower whose cursor has reached `N` has seen them. It says nothing
about the turn. To learn that a turn finished, follow the event stream
until the `turn.end` record and read its `status`: `done`, `interrupted`,
or `error`. Commands that append nothing, such as `control.claim` and
`turn.interrupt`, return the current length; an interrupted turn records
its `turn.end` later.

Two other shapes report slow work:

- `POST /v1/ssh/operations` answers `202` with an operation that you poll
  with `GET /v1/ssh/operations/{id}`.
- `POST /v1/volume-sessions` and `POST /v1/volumes/pull` answer `200` at
  once and stream NDJSON frames: `progress` (with `message`), `ping`, and
  one final `result` (with `result`) or `error` (with `message`, `code`,
  and the `status` an ordinary response would have had). The HTTP status
  cannot report a failure because it was sent before the work began.
  Disconnecting cancels the work.

## Event streams

A session is its log, which the server calls the journal: an append-only
list of records, each with a sequence number `seq` that starts at 1.
`GET /v1/sessions/{id}/events?after=N` replays the records after `seq`
`N`, then stays open and sends new ones. The response is
`application/x-ndjson`: one JSON object per line.

```sh
curl -N --unix-socket "$sock" -H 'X-Ev-Client: my-script' \
  "http://localhost/v1/sessions/$id/events?after=0"
```

Both views omit private reasoning and checkpoint replay from live and replayed
records. The default view preserves record bytes unless redaction is needed.
Use the journal for lossless replay. For display, add `view=compact` on each
connect: it also omits `message.replay` and keeps only `path` in
`message.facts.edit`. Other facts, sequence numbers, ordering, transient
frames, and the journal are unchanged.

Each line has a `type` and a `time`. Two kinds of line arrive:

| Kind | Has `seq` | Types | Use |
| --- | --- | --- | --- |
| Record | Yes | `session` (always `seq` 1), `input`, `turn.start`, `reasoning`, `message`, `approval`, `decision`, `question`, `answer`, `turn.end`, `settings`, `meta`, `close`, and others | Durable. Advance your cursor to its `seq`. |
| Frame | No | `live`, `text`, `status`, `control`, `child.activity`, `ping` | Transient state. Never stored, never replayed. |

After replay, the `live` object gives `lineage`, `controller`,
`status.activity`, and `text` (partial model output). Later `text` frames
carry `turn`, `offset`, and `delta`; the finished text is a `message`
record. A `control` frame names the new controller in `client`. The first
`ping` comes after a random 7.5 to 15 seconds, then every 15 seconds.
The official client treats 45 seconds of silence as a lost connection.

If a stream's 1024-frame queue fills, the server removes the subscriber.
It sends a `ping` with `reason: "slow"` and `missed` (the number of rejected
transient frames). Clients may treat this and unknown reasons as keep-alives.
If lineage matches, the server reattaches in the same response, replays
from the last record it sent, and sends a fresh `live` with the current
partial text. If it differs, the stream closes before sending new replay.

`journal-lineage-v1` in `/v1/info` advertises `live.lineage`, an opaque
string. Appends and unload/reload keep it; repair, replacement, and
server restart change it. Do not edit journals while the server is running.
The events response also names the first replay's lineage in its
`X-Ev-Lineage` header, before any record, so a client can decide whether
the replay continues what it holds before reading it.

A lineage-aware client can resume across responses on a capable server:
reconnect with the last retained `seq` as `after`, and apply the replay
only if the header's lineage matches. Without the header, as from a
server that only names `live.lineage`, replay from zero, or stage the
replay until `live` only within a fixed byte and event budget. On a mismatch, missing
lineage, or `409` with code `cursor`, discard both histories and replay
from `after=0`. On a server without the capability, a client that needs
this guarantee must always replay from zero after disconnect. Existing
clients that ignore lineage can still mix histories across responses;
closing an internal reattach only protects that one response.

Wait before you reconnect, and do not wait a fixed time: when a server
restarts, every follower loses its stream in the same instant, and
followers with equal waits all return in the same instant. The official
clients draw each wait at random: 200 to 400 ms before the first
reconnect, then twice that range after each failed attempt, up to 2.5 to
5 seconds. The waits start again once a stream has opened; in the async
client, once such a stream has ended without an error. The first
connection waits for nothing.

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
| `input` | `id`, `text`, `mode`, optional `attachments` | An input the server accepted. `id` is the one the client chose. |
| `turn.start` | `id`, optional `notice` | A turn began. `id` names the turn. `notice` is exact harness boundary text delivered before the input after a fork or settings change. |
| `message`, `role` `user` | `text`, `input` | The turn delivered the input with that id to the model. |
| `reasoning` | `turn`, `duration_ms`, optional `text` | Both views normally include one per successful Codex turn request that returns reasoning. The server may omit it to make room for the response. `turn` names the `turn.start` id. `duration_ms` is wall time from request start to the successful attempt's first output item, including any retries, not model compute time. `text` is the provider summary, if available. |
| `message`, `role` `assistant` | `text`, `tool_calls`, optional `phase` | Model output. Each tool call has `id`, `name`, and `arguments` (a JSON object). See [tool-run labels](tools.md#tool-run-labels). |
| `approval` | `id`, `call_id`, `tool`, `effect` | The tool call `call_id` waits for a decision. `effect` describes what it would do. Answer with `approval.decide`. |
| `decision` | `approval`, `approved`, optional `reason` | The decision on that approval. |
| `question` | `id`, `call_id`, `questions` | The model asks the person. Each question has `question`, `hint`, `options` (each with `title`, `description`, `recommended`), and `multiple`. Answer with `question.answer`. |
| `answer` | `question`, `answers`, optional `reason` | The answer; without `answers`, the question was withdrawn. |
| `message`, `role` `tool` | `tool_call_id`, `text`, `failed`, `interrupted`, `skipped` | The result of one tool call. A denied call has `failed` true. |
| `turn.end` | `id`, `status`, `error`, `usage`, optional `reason` and `connection` | The turn ended. `status` is `done`, `interrupted`, or `error`; `error` holds the reason for the last. `usage` counts `input_tokens` and `output_tokens`, among others. |

A `turn.end` with `status` `error` may name a repair in `reason`:

- `compaction`: the summary of earlier messages failed and the session
  waits. Send an input with `resume`; see
  [`input.submit`](http-api-commands.md#inputsubmit).
- `credentials`: the turn's provider connection has no API key, so
  nothing was sent. `connection` holds the ID of that connection, and
  `error` says how to save a key; see
  [Where credentials come from](providers.md#where-credentials-come-from).
  The session is idle: after the repair, send the input again.

Treat an empty `reason`, or one that you do not know, as no repair.
`connection` is present only with `credentials`.

Example: records 5 to 8 and 10 of a recorded session log that the
protocol tests replay
([approval.jsonl](../crates/ev-protocol/tests/fixtures/approval.jsonl)),
with long text shortened to `...`:

```json
{"seq":5,"time":"2026-10-18T17:54:45.17252+02:00","type":"message","message":{"role":"assistant","tool_calls":[{"id":"call_c49a4cf2b6254af385dc90c205db296e","name":"subagent","arguments":{"machine":"xps","task":"..."}}]}}
{"seq":6,"time":"2026-10-18T17:54:48.116031+02:00","type":"approval","approval":{"id":"0d752670d4fbf76a0d2eb0b41ba4e394","call_id":"call_c49a4cf2b6254af385dc90c205db296e","tool":"subagent","effect":"subagent on xps c3a1ab72: write /tmp/ev-relay-ok.txt"}}
{"seq":7,"time":"2026-10-18T17:54:48.131098+02:00","type":"decision","decision":{"approval":"0d752670d4fbf76a0d2eb0b41ba4e394","approved":true}}
{"seq":8,"time":"2026-10-18T17:54:50.871903+02:00","type":"message","message":{"role":"tool","text":"...","tool_call_id":"call_c49a4cf2b6254af385dc90c205db296e"}}
{"seq":10,"time":"2026-10-18T17:54:52.711866+02:00","type":"turn.end","turn_end":{"id":"4a0b953e352a640d494dd9fca58a620a","status":"done","usage":{"input_tokens":2093,"output_tokens":51}}}
```

Every record and frame type, with all fields, is defined in
[event.rs](../crates/ev-protocol/src/event.rs).

See [other NDJSON streams](http-api-routes.md#other-ndjson-streams).

## A complete exchange

This creates a session, takes control, sends a prompt, and follows it.
The session runs in the `ask` permission mode, so it will stop at an
`approval` record before it runs a command.

```sh
sock="${EV_STATE:-$HOME/.local/state/ev}/ev.sock"
call() { curl -s --unix-socket "$sock" -H 'X-Ev-Client: my-script' "$@"; }
id="$(openssl rand -hex 16)"

call -d "{\"id\":\"$id\",\"cwd\":\"$PWD\",\"permissions\":\"ask\"}" \
  http://localhost/v1/sessions
call -d '{"type":"control.claim"}' \
  "http://localhost/v1/sessions/$id/commands"
call -d "{\"type\":\"input.submit\",\"id\":\"$(openssl rand -hex 16)\",
  \"mode\":\"queue\",\"text\":\"explain this repository\"}" \
  "http://localhost/v1/sessions/$id/commands"
call -N "http://localhost/v1/sessions/$id/events?after=0"
```

### Approve a tool call

In the `ask` permission mode, a tool call that has an effect, such as a
shell command or a file write, waits for a decision. Some tool calls need
a person's decision in `full-access` too; their `approval` record has
`required` true. A `read-only` session records no `approval`: it fails
each such call itself.

```mermaid
sequenceDiagram
    participant C as Client
    participant S as Server
    S-->>C: message record (assistant, tool_calls)
    S-->>C: approval record
    Note over S: the turn waits
    C->>S: POST commands (approval.decide)
    S-->>C: 200 {"seq": N}
    S-->>C: decision record
    Note over S: the tool runs if approved
    S-->>C: message record (tool)
    S-->>C: turn.end record
```

**Approving lets the model run that command or edit as the server's
user.** Read `tool` and `effect` in the `approval` record, and the
`arguments` of the tool call that `call_id` names, before you approve.

1. Find the approval id. In the event stream, it is `approval.id` of
   the `approval` record. Without the stream, read the session entry:
   its `status` is `approval` and it carries the same payload. This
   needs `jq`:

   ```sh
   approval="$(call "http://localhost/v1/sessions/$id" | jq -r .approval.id)"
   ```

2. Send the decision from the client that controls the session:

   ```sh
   call -d "{\"type\":\"approval.decide\",\"approval\":\"$approval\",\"approved\":true}" \
     "http://localhost/v1/sessions/$id/commands"
   ```

3. Follow the stream. A `decision` record appears, then the tool's
   `message` record, and the turn continues to its `turn.end`.

With `"approved": false` the tool does not run: its `message` record
has `failed` true, and the model continues with that result. The turn
waits for a decision without a time limit; `turn.interrupt` ends it.
[Session commands](http-api-commands.md) lists the errors of
`approval.decide`.

## Related

- [HTTP API routes](http-api-routes.md)
- [Session commands](http-api-commands.md)
- [Remote work](remote.md)
- [Architecture](architecture.md)
- Source: [routes.rs](../crates/ev-server/src/routes.rs),
  [auth.rs](../crates/ev-server/src/auth.rs),
  [error.rs](../crates/ev-server/src/error.rs),
  [stream.rs](../crates/ev-server/src/stream.rs)
