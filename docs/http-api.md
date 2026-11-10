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
you expose it beyond a trusted network; see [Remote servers](remote.md).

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
shapes described here. The same response carries `build`, the server's
build string, and `capabilities`, which contains `"goals"` when goal
commands can run.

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
request matches, and `409` when it does not.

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
| 410 | `closed` | The session is closed. |
| 413 | `invalid` | The body exceeds the route's limit. |
| 500 | `internal` | A server fault; details are in the server log. |
| 500 | `saved_uncertain` | A file was replaced but the server could not confirm it. Reload before you retry. |
| 503 | `unavailable` | Something the request needs is not ready or not reachable. |

The official client retries a request that is safe to repeat after a
transport error or a `408`, `429`, `502`, `503`, or `504`, on the
assumption that a proxy produced those during a cut.

## Session control

A session accepts commands from one client at a time, its controller. A
session with no controller accepts commands from any client. The
`control.claim` command makes the caller the controller and takes control
from whoever held it. After that, commands from another `X-Ev-Client` get
`409` with code `not_controller`. Reading a session, including its event
stream, needs no control.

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

Each line has a `type` and a `time`. Two kinds of line arrive:

| Kind | Has `seq` | Types | Use |
| --- | --- | --- | --- |
| Record | Yes | `session` (always `seq` 1), `input`, `turn.start`, `message`, `approval`, `decision`, `question`, `answer`, `turn.end`, `settings`, `meta`, `close`, and others | Durable. Advance your cursor to its `seq`. |
| Frame | No | `live`, `text`, `status`, `control`, `child.activity`, `ping` | Transient state. Never stored, never replayed. |

After the replay, the server sends one `live` frame with the current
`controller`, `status.activity`, and `text` (the model output streamed so
far in the running turn). `text` frames then carry `turn`, `offset`, and
`delta` as the model writes; the finished text arrives as a `message`
record. A `control` frame names the new controller in `client`. The
server sends a `ping` frame every 15 seconds; the official client treats
45 seconds of silence as a lost connection.

To resume, keep the highest `seq` you have processed and reconnect with
`after` set to it. The stream ends without an error line when the server
shuts down or the connection drops, so reconnect whenever it ends. If
`after` is greater than the log's length the server answers `409` with
code `cursor`; discard what you hold and start again from `after=0`.

A record's fields are defined in
[event.rs](../crates/ev-protocol/src/event.rs).

Three other NDJSON streams follow the same pattern of a first frame, then
changes, with a `ping` every 15 seconds:

| Route | First frames | Cursor |
| --- | --- | --- |
| `GET /v1/notifications/events` | One `snapshot` with `version` and `notifications` | None |
| `GET /v1/memory/watch?after=N` | The versions after `N`, then `{"type":"ready"}` | `after` |
| `GET /v1/voice/events` | One `state` with `state` | None |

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

## Related

- [HTTP API routes](http-api-routes.md)
- [Session commands](http-api-commands.md)
- [Remote servers](remote.md)
- [Architecture](architecture.md)
- Source: [routes.rs](../crates/ev-server/src/routes.rs),
  [auth.rs](../crates/ev-server/src/auth.rs),
  [error.rs](../crates/ev-server/src/error.rs),
  [stream.rs](../crates/ev-server/src/stream.rs)
