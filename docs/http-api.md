# HTTP API

The ev server owns every session and exposes them over an HTTP/1.1 API
under `/v1`. The `ev` command-line interface (CLI) and the desktop viewer
are clients of this API, and a script can do what they do. Read this page
to script against a server or to write a client.

The smallest request needs only `curl` and a running local server (any
`ev` command starts one):

```sh
sock="${EV_STATE:-$HOME/.local/state/ev}/ev.sock"
curl --unix-socket "$sock" http://localhost/v1/info
```

This page covers how to reach the server, the conventions every route
shares, and event streams. [HTTP API routes](http-api-routes.md) lists
every route, and [Session commands](http-api-commands.md) describes the
commands that drive a session.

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
on some of what the client does. Use a name that is unique per process.
To say which person a request comes from, see
[Several people in one session](#several-people-in-one-session). The official clients use
`<program>-<pid in hex>-<time in hex>`.

## API version

`GET /v1/info` returns `api`, the version number that the server speaks.
This build speaks version 10. The number is defined once, in
[lib.rs](../crates/ev-protocol/src/lib.rs), and the `ev` CLI refuses a
server whose number differs. Check it before you depend on the
shapes described here. The response is one JSON object:

| Field | Meaning |
| --- | --- |
| `api` | The API version, a number. |
| `build` | The server's build string. |
| `name` | The machine's name on the tailnet; empty when the tailnet listener is not up. |
| `defaults` | The settings a new session gets: `provider`, `model`, `effort`, `permissions`. |
| `capabilities` | A list of strings. It contains `"goals"` when goal commands can run. |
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
not compare the model or the permission mode; see the route reference.

**Path parameters** are percent-decoded and must be nonempty UTF-8. A
trailing slash names the same route.

**Body limits.** A JSON body may be at most 2 MiB unless the route
reference gives another limit. A larger body gets `413`. The body must
arrive within 30 seconds or the server answers `408`. Request headers
must arrive within 10 seconds.

**Compression.** On the network listeners, the server gzips a `200` JSON
or NDJSON response of at least 1400 bytes when the request sends
`Accept-Encoding: gzip`. The Unix socket never compresses.

**Caching.** `GET /v1/sessions` and `GET /v1/sessions/{id}` return a
strong `ETag`. Send it back in `If-None-Match` to get `304` with no body
when nothing changed. The session list is one JSON array and is not
paginated.

**Pagination.** The peer routes page with `after` and `limit` query
parameters. `limit` defaults to 10 and may be at most 20. Each response
carries `next_after`: pass it as the next `after`.

### Errors

Every error has the same body, and the HTTP status carries the class:

```json
{"error": "the session is closed", "code": "closed"}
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
| 409 | `cursor` | An event stream cursor is past the end of the log. |
| 410 | `closed` | The session is closed. |
| 413 | `invalid` | The body exceeds the route's limit. |
| 500 | `internal` | A server fault; details are in the server log. |
| 500 | `saved_uncertain` | A file was replaced but the server could not confirm it. Reload before you retry. |
| 503 | `unavailable` | Something the request needs is not ready or not reachable. |

The official client retries a request that is safe to repeat after a
transport error or a `408`, `429`, `502`, `503`, or `504`, on the
assumption that a proxy produced those during a cut.

## The session entry

`POST /v1/sessions`, `GET /v1/sessions/{id}`, and each element of
`GET /v1/sessions` return the same object, the session entry. It is a
summary that the server derives from the session's log. You can poll it
instead of following the event stream.

| Field | Meaning |
| --- | --- |
| `id`, `cwd` | The session id and its working directory. |
| `status` | `idle`, `running`, `approval` (a tool call waits for a decision), `question` (the model waits for an answer), `provisioning` (a server-managed workspace is not ready), or `closed`. |
| `title`, `meta` | The shown title, and the title and description that a person set. |
| `provider`, `model`, `effort` | The settings that the next turn uses. |
| `last_seq` | The `seq` of the last record in the log. |
| `turn` | The id of the running turn; empty when none runs. |
| `queued` | The number of inputs that wait in the queue. |
| `activity` | What the running turn does now, for display. |
| `created`, `updated` | RFC 3339 times. |
| `ended` | Present after a turn ended: `turn`, `status`, `time`, `error`, and `usage` of the last one. |
| `approval`, `question` | Present while one waits: the payload of the waiting record, including its `id`. |
| `project_id`, `project_revision` | The work project of the session and the revision that `project.move` expects. |
| `watchers`, `shells` | The number of open event streams and of running shells. |
| `people` | The names of the people who wrote in the session, in the order they first did. Present only once there are several. |

Other fields appear when they apply, such as `goal`, `plan`, `parent`,
`fork`, `archive`, and `repo`. Ignore fields that you do not know. The
permission mode is not part of the entry.

Example: the fields that the server's contract fixture
([http-v10.json](../crates/ev-server/tests/fixtures/http-v10.json)) checks
in the response to `POST /v1/sessions` with the body
`{"id": "22222222222222222222222222222222", "cwd": "/tmp"}`. The real
response carries the other fields too.

```json
{
  "id": "22222222222222222222222222222222",
  "cwd": "/tmp",
  "title": "",
  "status": "idle",
  "model": "gpt-6.1-terra",
  "effort": "low"
}
```

The same fixture records that a field the request type does not define
answers `400` with code `invalid`, and so does an `id` that is not 32
lowercase hexadecimal characters, with
`session and input ids need 32 lowercase hex characters`. The test
compares status and `code` only, so take error text from the code, not
from the fixture.

## Several people in one session

A session accepts commands from any client at any time, so several people
can work in one session: each can send input, answer an approval or a
question, and interrupt the turn. Every client that follows the event
stream sees what the others do.

A request says who it comes from in the `X-Ev-User` header: a name of at
most 64 bytes, percent-encoded UTF-8, without brackets or control
characters. A name that breaks these rules answers `400`. The header is
optional, and nothing vouches for the name: it tells people apart and
grants nothing.

The server writes the name on the records that the request causes. A
command cannot set it.

| Record | Field | Meaning |
| --- | --- | --- |
| `input` | `author` | Who submitted the input. |
| `message` with `input` | `author` | Who wrote the input that the message delivers. Both appear only once the session has inputs from more than one author; its `text` then starts with `[NAME] `, which is how the model reads who wrote it. |
| `decision` | `author` | Who allowed or denied the tool call. |
| `message` of a tool result | `author` | Who allowed the call, once the session has inputs from more than one author; the `text` then starts with a line `approved by NAME`, which is how the model reads it. Clients show the result without that line. |
| `session` | `author` | Who created the session, or forked it. A session that an agent creates has none. |
| `close`, `archive`, `archive.review` | `author` | Who archived the session. `close` carries it in a `close` object. |
| `answer` | `author` | Who answered the question. |
| `turn.end` | `by` | Who interrupted the turn, when someone did. |
| `discard` | `author` | Who discarded the queued input. |
| `settings`, `meta`, `planning`, `goal` | `author` | Who changed the model, the title or description, Plan mode, or the goal. |

Each is an object with a `name`, and is absent when the request named no
one. A notification action records its author the same way, on the
input, decision, or answer it causes. Clients name the author of a user
message from its `input` record, and only once the session has inputs
from several authors. Voice delegation records no author.

Two people who settle the same approval or question do not both take
effect. The first settlement is recorded. A second one with the same
content succeeds; one with other content answers `409` with code
`conflict`.

A stream says who follows it by the same `X-Ev-User` header. When the set
of names changes, because a named person's first stream opens or their last
one closes, every follower gets a `presence` frame,
`{"type":"presence","presence":{"people":["Alice","Bob"]}}`, with the whole
set. It has no `seq` and is never stored. A stream without a name is not
listed. Only a session that is loaded tells who follows it: the `live`
frame of an unloaded session has no `people`, and no `presence` frame
arrives until the session loads and the stream attaches again.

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
or `error`. Commands that append nothing, such as `turn.interrupt`, return the
current length; an interrupted turn records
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

Each line has a `type` and a `time`. Two kinds of line arrive:

| Kind | Has `seq` | Types | Use |
| --- | --- | --- | --- |
| Record | Yes | `session` (always `seq` 1), `input`, `turn.start`, `message`, `approval`, `decision`, `question`, `answer`, `turn.end`, `settings`, `meta`, `close`, and others | Durable. Advance your cursor to its `seq`. |
| Frame | No | `live`, `text`, `status`, `child.activity`, `presence`, `ping` | Transient state. Never stored, never replayed. |

After the replay, the server sends one `live` frame with the current
`status.activity` and `text` (the model output streamed so
far in the running turn). `text` frames then carry `turn`, `offset`, and
`delta` as the model writes; the finished text arrives as a `message`
record. When people follow the session, the `live` frame also has `people`:
the sorted names of those whose streams are open, yours included; it is
absent when no open stream names a person. The server sends a `ping` frame every 15 seconds; the official client treats
45 seconds of silence as a lost connection.

To resume, keep the highest `seq` you have processed and reconnect with
`after` set to it. The stream ends without an error line when the server
shuts down or the connection drops, so reconnect whenever it ends. If
`after` is greater than the log's length the server answers `409` with
code `cursor`; discard what you hold and start again from `after=0`.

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
| `turn.start` | `id` | A turn began. `id` names the turn. |
| `message`, `role` `user` | `text`, `input` | The turn delivered the input with that id to the model. |
| `message`, `role` `assistant` | `text`, `tool_calls` | Model output. Each tool call has `id`, `name`, and `arguments` (a JSON object). |
| `approval` | `id`, `call_id`, `tool`, `effect` | The tool call `call_id` waits for a decision. `effect` describes what it would do. Answer with `approval.decide`. |
| `decision` | `approval`, `approved`, optional `reason` | The decision on that approval. |
| `question` | `id`, `call_id`, `questions` | The model asks the person. Each question has `question`, `hint`, `options` (each with `title`, `description`, `recommended`), and `multiple`. Answer with `question.answer`. |
| `answer` | `question`, `answers`, optional `reason` | The answer; without `answers`, the question was withdrawn. |
| `message`, `role` `tool` | `tool_call_id`, `text`, `failed`, `interrupted`, `skipped` | The result of one tool call. A denied call has `failed` true. |
| `turn.end` | `id`, `status`, `error`, `usage` | The turn ended. `status` is `done`, `interrupted`, or `error`; `error` holds the reason for the last. `usage` counts `input_tokens` and `output_tokens`, among others. |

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

### Other streams

Three other NDJSON streams follow the same pattern of a first frame, then
changes, with a `ping` every 15 seconds:

| Route | First frames | Cursor |
| --- | --- | --- |
| `GET /v1/notifications/events` | One `snapshot` with `version` and `notifications` | None |
| `GET /v1/memory/watch?after=N` | The versions after `N`, then `{"type":"ready"}` | `after` |
| `GET /v1/voice/events` | One `state` with `state` | None |

## A complete exchange

This creates a session, sends a prompt as Alice, and follows it.
The session runs in the `ask` permission mode, so it will stop at an
`approval` record before it runs a command.

```sh
sock="${EV_STATE:-$HOME/.local/state/ev}/ev.sock"
call() { curl -s --unix-socket "$sock" -H 'X-Ev-Client: my-script' \
  -H 'X-Ev-User: Alice' "$@"; }
id="$(openssl rand -hex 16)"

call -d "{\"id\":\"$id\",\"cwd\":\"$PWD\",\"permissions\":\"ask\"}" \
  http://localhost/v1/sessions
call -d "{\"type\":\"input.submit\",\"id\":\"$(openssl rand -hex 16)\",
  \"mode\":\"queue\",\"text\":\"explain this repository\"}" \
  "http://localhost/v1/sessions/$id/commands"
call -N "http://localhost/v1/sessions/$id/events?after=0"
```

### Approve a tool call

In the `ask` permission mode, a tool call that has an effect, such as a
shell command or a file write, waits for a decision. Some tool calls need
a person's decision in `full-access` too; their `approval` record has
`required` true.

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
