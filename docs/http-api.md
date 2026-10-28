# Server HTTP API

The server exposes HTTP under `/v1` to ev clients. This reference describes the
code in this checkout, not a guarantee about a released version. The route
inventory and request handling live in [ev-server](../crates/ev-server/src/api.rs);
shared wire types live in [ev-protocol](../crates/ev-protocol/src/lib.rs), and
[ev-client](../crates/ev-client/src/lib.rs) is the maintained Rust client.
For session and service routes, see [HTTP API routes](http-api-routes.md).

## Connecting and trust

The server listens on the Unix socket `ev.sock` in its state directory, with
mode `0600`. This listener is trusted. An optional TCP listener requires a
nonempty token and accepts `Authorization: Bearer TOKEN`; a tailnet listener
can alternatively admit a device belonging to the server's owner. Network
requests with a nonempty `Origin` are refused, even with a token. Network
callers are not trusted: some operations require the local Unix socket even
after authentication. See [listener setup](../crates/ev-server/src/lib.rs) and
[authentication](../crates/ev-server/src/api.rs).

Use a stable, nonempty `X-Ev-Client` header for session operations, event
streams, and the other routes marked client below. It identifies the client for
controller ownership; it is not an authentication credential. The route tables
mark local-only operations separately. Client IDs are not isolation boundaries:
an authenticated caller can claim a session under another ID, and some actions
do not require controller ownership. Native peer-tool task-tree policies do not
restrict these HTTP peer routes. The server account's access applies to operations
it runs; a project workspace is not an OS sandbox.

For example, with a running server and `EV_STATE` set to its state directory:

```sh
curl --unix-socket "$EV_STATE/ev.sock" http://localhost/v1/info
curl --unix-socket "$EV_STATE/ev.sock" -H 'X-Ev-Client: example-client' \
  http://localhost/v1/sessions
```

Keep network tokens secret. Do not expose the local socket or a token to
untrusted clients. Consult `ev serve --help` for listener configuration.

## Requests and responses

Most requests and responses use JSON. Unless noted, successful handlers return
HTTP 200; many mutations return `{}`. Decoded object requests reject unknown
top-level fields, although provider settings use a separate decoder. Errors
normally return `{"error":"message","code":"code"}` with an HTTP status.
Common statuses include 400 invalid request, 401 unauthenticated, 403 forbidden,
404 not found, 409 conflict, 410 closed, 500 internal error, 501 unavailable
route, and 503 unavailable service. Check both status and code; error details and
availability vary by operation. The mappings are in
[ServerError](../crates/ev-server/src/api.rs).

Ordinary bodies are limited to 2 MiB and must arrive within 30 seconds. Paths
ending in `/blobs` allow 20 MiB; paths ending in `/file` allow 6 MiB plus
64 KiB. Volume upload is streamed separately. A volume-session request has
an additional 64 KiB limit. Oversize ordinary bodies return 413 and a body
read timeout returns 408. These limits apply before route dispatch.

Acceptance is not completion. Session input, SSH operations, and other work can
continue after the response; follow the relevant event stream or operation
state. A lost response does not prove a mutation failed. Retry only when the
operation's identity and semantics make that safe.

## Streams

`GET /v1/sessions/{id}/events?after=N` requires `X-Ev-Client` and returns
`application/x-ndjson`: one JSON frame per line. It replays from the sequence
cursor and follows live events. `after` defaults to 0; `claim=1` also claims
control for the supplied client. Without it, attachment does not claim control.
On disconnection, reconnect with the last observed durable sequence; frames
without `seq` or with `seq: 0` are transient and do not advance that cursor.
For example, ping frames have no sequence. Do not assume a stream remained
complete. Frame construction is in [ev-server](../crates/ev-server/src/lib.rs),
event types are in [ev-protocol](../crates/ev-protocol/src/lib.rs), and the
implementation is in [stream.rs](../crates/ev-server/src/stream.rs).

`GET /v1/memory/watch?after=N`, `GET /v1/notifications/events`, and local-only
`GET /v1/voice/events` also stream NDJSON and require the client header. Memory
watch defaults to sequence 0 and emits `{"seq":0}` heartbeat markers;
notifications begin with a snapshot and emit ping frames. Stream consumers must
handle heartbeats, disconnection, and reconnect according to the relevant
stream's semantics. Memory routes return 404 when memory is disabled.

`POST /v1/volume-sessions` and local-only `POST /v1/volumes/pull` return
NDJSON preparation streams after initial request validation. Frames have
`type: "progress"` with `message`, `type: "heartbeat"`, or a terminal
`type: "result"` with `result`, or `type: "error"` with `message` and `code`.
HTTP 200 alone does not establish success: read through the terminal frame.
Disconnecting requests cooperative cancellation when the server observes it;
work may already have completed or left persistent effects. The implementation
allows retrying the same request to resume it, but a missing terminal frame does
not prove rollback or absence of a result. Shutdown and timeouts also request
cancellation.

For example, on the local socket, replace both values with an existing remote
machine and volume handle. This reads the stream to completion; inspect its
terminal frame, not just curl's exit status. This copies a volume into the local
server's store; run it only when that effect is intended:

```sh
curl --no-buffer --unix-socket "$EV_STATE/ev.sock" \
  -H 'X-Ev-Client: example-client' -H 'Content-Type: application/json' \
  -d '{"machine":"other-machine","volume":"volume-handle"}' \
  http://localhost/v1/volumes/pull
```

## Server and configuration routes

In the tables, **client** means `X-Ev-Client` is required; **local** means
the trusted Unix listener is required. Paths are relative to `/v1`. Fields
listed in braces are JSON request fields, not URL parameters. See the linked
source for nested types, validation, and response fields.

| Method and path | Access | Purpose and request |
| --- | --- | --- |
| `GET /info` | authenticated | API/build, defaults, capabilities, providers and host report |
| `GET /models` | authenticated | provider/model catalog |
| `GET /provider-metrics?window=15m` | authenticated | metrics; `window` is `15m` (default) or `1h` |
| `GET /provider-settings` | authenticated | settings snapshot and revision |
| `PUT /provider-settings` | local | save `{revision, config}` |
| `PUT /provider-defaults` | authenticated | save `{revision, defaults}` |
| `POST` or `DELETE /provider-settings/{id}/key` | local | set or remove authentication using `{revision, source, key}`; DELETE selects logged-out |
| `GET /sessions` | client | list sessions; supports `ETag` and `If-None-Match` (304 when matched) |
| `POST /sessions` | client | create a session; fields and defaults below |
| `POST /shutdown` | local | request server shutdown |
| `GET /machine` | client | executing machine report |
| `GET /machines`, `GET /compute` | client, local | discover machines or compute pools; `refresh=1` or `true` refreshes |
| `GET /activity` | client | activity since the `since` query value |
| `GET /ssh/aliases` | client, local | discover SSH aliases |
| `POST /ssh/operations` | client, local | begin `{id, host, config, socket, action, previous}`; returns 202 and operation |
| `GET` or `DELETE /ssh/operations/{id}` | client, local | inspect or cancel an SSH operation |

`POST /sessions` accepts `id`, `cwd`, `general`, `project_id`, `env`,
`provider`, `model`, `effort`, `permissions`, and `parent`. Omitted fields use
their deserialization defaults; provider settings supply model defaults and
permissions. `permissions`, when supplied, must be `ask` or `full-access`.
An empty `cwd` uses the server cwd. A general session cannot specify `cwd` or
`parent`; a child inherits its project association. Explicit `env` is used
only on the trusted listener and only when nonempty. The response is session
information, not completion of a model turn. See
[create](../crates/ev-server/src/api.rs) and
[session types](../crates/ev-protocol/src/lib.rs) for details.

For a local session with a configured default provider, the following example
creates a session, claims it, and submits a prompt. Replace both IDs with fresh
32-character lowercase hexadecimal IDs. Creation changes server state and input
can invoke a provider; run it only when those effects are intended. Use the same
client header for the claim, input, and event stream. The commands stop on a
reported failure. If the create response is lost, check the session state before
proceeding; do not assume creation failed or claim an unrelated session.

```sh
SESSION=0123456789abcdef0123456789abcdef
INPUT=abcdef0123456789abcdef0123456789
curl --fail-with-body --unix-socket "$EV_STATE/ev.sock" \
  -H 'X-Ev-Client: example-client' -H 'Content-Type: application/json' \
  -d "{\"id\":\"$SESSION\"}" http://localhost/v1/sessions &&
curl --fail-with-body --unix-socket "$EV_STATE/ev.sock" \
  -H 'X-Ev-Client: example-client' -X POST \
  "http://localhost/v1/sessions/$SESSION/claim" &&
curl --fail-with-body --unix-socket "$EV_STATE/ev.sock" \
  -H 'X-Ev-Client: example-client' -H 'Content-Type: application/json' \
  -d "{\"id\":\"$INPUT\",\"text\":\"Hello\"}" \
  "http://localhost/v1/sessions/$SESSION/input" &&
curl --no-buffer --unix-socket "$EV_STATE/ev.sock" \
  -H 'X-Ev-Client: example-client' \
  "http://localhost/v1/sessions/$SESSION/events?after=0"
```

The create response contains session information. Claim and input return `{}`
on acceptance; observe events for subsequent progress and completion. Stop the
stream client when finished; disconnecting it does not close the session.
