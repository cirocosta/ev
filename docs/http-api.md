# Server HTTP API

`ev serve` exposes one HTTP/1.1 API under `/v1`. The CLI, the viewer, remote
servers, and child sessions on other machines all use it. This page describes
the code in this checkout: `GET /v1/info` reports it as `"api": 8`. Every
route is one line in [routes.rs](../crates/ev-server/src/routes.rs); the
[route reference](http-api-routes.md) lists them. Wire types live in
[ev-protocol](../crates/ev-protocol/src/lib.rs), and
[ev-client](../crates/ev-client/src/lib.rs) is the maintained Rust client.

## Reach the server

| Listener | Address | Admission | Trusted |
| --- | --- | --- | --- |
| Unix socket | `$EV_STATE/ev.sock`, default `~/.local/state/ev/ev.sock`, mode `0600` | file permissions | yes |
| TCP | `ev serve --listen IP:PORT` | `Authorization: Bearer TOKEN` | no |
| Tailscale | this machine's tailnet IP, first free port of 7448-7457 | bearer token, or a device of the server owner's account | no |

Tailscale is on unless `--tailscale=false` or `"tailscale": false` in
`$EV_HOME/settings.json`; if it cannot bind, the server runs without it. Only
with `--listen` is a token read from `$EV_STATE/server-token` (created with 32
random bytes when missing), so a tailnet-only server admits owner devices alone.

On network listeners, a nonempty `Origin` header returns 403, so browsers
cannot call the API. Then an exact `Bearer TOKEN` match admits the request.
Otherwise the tailnet listener asks Tailscale who owns the caller's IP and
caches a positive answer for 60 s; anyone else gets 401.

Admitted network callers are still untrusted. Routes marked **local** return
403 `forbidden` to them, and a few routes narrow what they accept. Every
caller acts with the server account's access to files and credentials.

Send a stable, nonempty `X-Ev-Client` header. Every route except
`GET /v1/info` and `POST /v1/shutdown` returns 400 without it. It names the
caller for session control but is not a credential. Listeners:
[lib.rs](../crates/ev-server/src/lib.rs).

## Versions

Clients refuse a server whose `api` differs from their own, so the machines
that talk to each other upgrade together: drain remote child sessions, then
upgrade every machine. `GET /v1/info` and `POST /v1/shutdown` remain bootstrap
compatible across versions, so `ev stop` can stop a server of another build.

## Owner identity

`GET /v1/info` includes `owner_domain` with opaque `server_id` and `account_id`,
each 32 lowercase hexadecimal characters. All admitted owner clients see the
same domain through Unix, bearer and owner-device transports. `X-Ev-Client`
is attribution, not a source of identity. This field grants no new filesystem
access and is not a physical-machine, device or distinct-human identity.

The server persists the pair in private `$EV_STATE/server-identity.json`,
bound to its effective UID and OS account-database name. Restart and token
rotation preserve it. Invalid records, unsafe file permissions, changed account
bindings or differing real/effective UIDs refuse startup before listeners bind.
Names containing U+FFFD are refused because the account lookup decodes lossily.

Copying state to matching account facts retains the domain; no clone detection
is provided. Removing the identity record creates a new domain on next start.
Account rename requires explicit identity-migration resolution; it does not
automatically rebind. Same-account code can change private state.

Older API-8 servers may omit this additive field. The maintained client treats
absence as unavailable identity, but rejects a present null or malformed pair;
it never substitutes a hostname, URL or token. Implementation:
[identity.rs](../crates/ev-server/src/identity.rs).

## Conventions

**Resources.** A path names a resource and its query filters it; a body
carries state. Path parameters are percent-decoded: a notification ID such as
`session/ID` travels as `session%2FID`. File paths and skill locations stay
query parameters, because URL clients collapse `.` and `..` segments before
the server could refuse them.

**Methods.** `GET` reads. `POST` to a collection creates with a client-chosen
ID, or runs one of the few actions with no natural noun (`claim`, `interrupt`,
`close`, `fork`, `side-question`, `label`, `act`, `pull`, `probe`). `PUT`
replaces a value, `PATCH` changes some fields of one resource and applies
whole or not at all, and `DELETE` removes. A known path with another method
returns 405 with `Allow`.

**Bodies.** Requests and responses are JSON unless a route says otherwise.
Handlers decode a JSON object and return 400 for an unknown top-level field;
provider settings routes use their own decoder. Session, input, goal, and
action-key IDs are 32 lowercase hex characters chosen by the client, which
makes creation retryable. Many mutations return `{}`.

**Preconditions.** A write that must not overwrite a newer change carries what
the client last saw in its body: `version` for a file, `revision` for provider
settings, `previous` for a catalog project, `expected_revision` for a session's
project, `if_title` for a title. A mismatch returns 409 `conflict`; reload and
retry.

**Limits.** Headers must arrive within 10 s. Bodies must arrive within 30 s
(408) and fit the route's limit (413): 16 MiB for blobs, 6 MiB + 64 KiB for
file saves, 64 KiB for volume sessions, 2 MiB for other JSON. A `GET` body is
never read. Handlers can be stricter with a 400: file text at most 1 MB.
Volume uploads stream instead. A socket write that stalls for 30 s ends the
connection.

**Compression.** With `Accept-Encoding: gzip`, network listeners (never the
Unix socket) gzip 200 JSON or NDJSON responses of 1400 bytes or more.

**Errors.** Failures return `{"error": "message", "code": "code"}`; branch on `code`.

| Status | Codes | Meaning |
| --- | --- | --- |
| 400 | `invalid`, `cancelled` | bad request |
| 401 | `unauthorized` | missing or wrong token, not an owner device |
| 403 | `forbidden` | browser origin, a **local** route or restricted input from the network, or session policy |
| 404 | `not_found` | unknown route, session, or resource; memory turned off |
| 405 | `invalid` | the path takes other methods; see `Allow` |
| 408, 413 | `invalid` | body too slow or too large |
| 409 | `conflict`, `not_controller`, `cursor` | stale state or reused ID, another controller, cursor past the log |
| 410 | `closed` | session closed or server stopping |
| 500 | `internal`, `saved_uncertain` | server fault; after `saved_uncertain` the change may be saved, so reload |
| 503 | `unavailable` | a dependency is unavailable, such as provider settings |

A missing file returns 404; other filesystem failures surface as 500 or 503,
so do not rely on a specific status for them. Mappings: `ServerError` in
[api.rs](../crates/ev-server/src/api.rs).

**Control.** Each session has at most one controller, a client ID. Actions
marked **ctl** in the reference return 409 `not_controller` when another
client controls the session; with no controller, any client may act.
`POST /claim` takes control from whoever holds it, so control coordinates
clients but locks no one out.

## Acceptance and retries

A 200 from `POST /inputs` or a goal route, or a 202 from `/ssh/operations`,
means the server accepted the work; `/interrupt` only requests cancellation.
Follow the session event stream or poll the operation for the outcome.

A lost response does not prove failure. Send the same request again: each
operation below answers a repeat as it answered the first, and reusing an ID
for different content returns 409 `conflict`. Any other `PUT` or `DELETE`
has no second effect, but a `DELETE` of what is already gone answers 404.

| Operation | A repeat |
| --- | --- |
| `POST /sessions` | returns the session the `id` names |
| `POST /sessions/{id}/inputs` | returns `{}` without a second turn |
| `POST /sessions/{id}/fork` | returns the fork |
| `PUT /sessions/{id}/approvals/{a}`, `/questions/{q}` | succeeds once the decision or answer is recorded |
| `PUT /sessions/{id}/goal` | with the same goal `id` starts no second goal |
| `PATCH /sessions/{id}/goal` | pausing a paused goal, or resuming one at work, changes nothing |
| `DELETE /sessions/{id}`, `/inputs/{i}`, `/goal` | succeeds when already gone or delivered |
| `PUT /memory/proposals/{id}/decision` | returns the decided proposal; the other decision is 409 |
| `PUT /sessions/{id}/project` | with the same `request_id` returns the recorded result |
| `POST /peers/{id}/mail` | returns `"duplicate": true` |
| `POST /notifications/{id}/act` | with the same `key` returns `{}` even after the notification moved on; the server keeps the key before the session command runs, so a repeat after a restart finishes the action |
| `POST /ssh/operations` | with the same `id` returns the operation |
| `PUT /volumes/{handle}` | to a live handle returns that volume |
| `POST /volume-sessions` | resumes the preparation |

Body preconditions fail on a repeat once the first write succeeded: read the
resource before retrying those.

## Streams

Streams are `application/x-ndjson`, one JSON object per line. A 200 only means
the stream started. Every stream sends `{"type":"ping"}` (session pings add a
`time`) while quiet; a consumer that stops reading for 30 s loses the stream.

### Session events

`GET /sessions/{id}/events?after=N` replays the session log after record `N`,
then follows it. A frame with `seq > 0` is a durable record: sequences start
at 1, increase by 1, the first has `type: "session"`, and all follow
[`Event`](../crates/ev-protocol/src/event.rs). Frames without `seq` are
transient and never replay. Each has its payload under a key named like its
type: `live` `{controller, status: {activity}, text}` after each replay,
`text` `{turn, offset, delta}` for streamed model text, `status` `{activity}`,
`control` `{client}` after a claim, `child.activity` (key `child_activity`),
and `ping` every 15 s.

To follow a session:

1. Keep `after` as the last durable `seq` you processed, starting at 0.
2. On a frame with `seq`, require `seq == after + 1`, then set `after = seq`.
3. On disconnect, reconnect with `?after=<after>` after a backoff.
4. On 409 `cursor`, the log is shorter than `after`: drop state, restart at 0.
5. Stop after a durable `close` record.

Without `claim`, the stream attaches passively and does not keep the session
loaded. While the session is unloaded it reads the journal; when the session
loads or unloads, it attaches again from the cursor and sends another `live`
frame. With `claim=1`, the stream loads the session, claims control for the
`X-Ev-Client` value, and keeps it loaded while connected: the one `GET` with
an effect, because control lasts exactly as long as the stream. Each
subscriber queues up to 1024 frames. When the queue is full, transient frames
are dropped. A durable frame that does not fit ends a claimed stream; a
passive stream re-attaches from its cursor. See
[stream.rs](../crates/ev-server/src/stream.rs).

### Other streams

| Route | First frames | Live frames |
| --- | --- | --- |
| `GET /memory/watch?after=N` | memory versions after index `N`, then `{"type":"ready"}` | new versions |
| `GET /notifications/events` | `{"type":"snapshot","version","notifications"}` | notification changes |
| `GET /voice/events` (local) | `{"type":"state","state"}` | voice frames |

Memory watch replays nothing for a cursor past the end. Notifications and voice
have no cursor: reconnect and take the new snapshot. All three ping every 15 s.

### Preparation streams

`POST /volume-sessions` and `POST /volumes/pull` decode the request and check
caller restrictions, then answer 200 and stream while the work runs; most
validation errors, such as a malformed ID, arrive in the stream. Frames are
`{"type":"progress","message"}`, `{"type":"ping"}` every 5 s, and a terminal
`{"type":"result","result"}` or `{"type":"error","message","code"}`. Only
`result` is success. Disconnecting or shutdown cancels the work, and shutdown
sends no terminal frame. Volume sessions time out after 20 minutes, pulls after
1 hour. A missing terminal frame proves neither rollback nor absence of a
result: send the same request again to resume. Matching recorded volume-session
requests can resume historical root-input layouts; new requests must place every
input in a named subdirectory, not at the workspace root.

## Example: create, prompt, follow

This creates a session in the current directory over the local socket, submits
a prompt to the configured default provider, and follows the reply. Resending
either request with the same ID is safe. Over the network, use the server URL
and add `-H "Authorization: Bearer $TOKEN"`. Stopping the last command ends
only the stream; the session keeps running on the server until closed.

```sh
SOCK="$EV_STATE/ev.sock" C='X-Ev-Client: example' J='Content-Type: application/json'
SESSION=$(openssl rand -hex 16) INPUT=$(openssl rand -hex 16)
curl -s --fail-with-body --unix-socket "$SOCK" -H "$C" -H "$J" \
  -d "{\"id\":\"$SESSION\",\"cwd\":\"$PWD\"}" http://localhost/v1/sessions &&
curl -s --fail-with-body --unix-socket "$SOCK" -H "$C" -H "$J" \
  -d "{\"id\":\"$INPUT\",\"text\":\"Hello\",\"mode\":\"queue\"}" \
  "http://localhost/v1/sessions/$SESSION/inputs" &&
curl -sN --unix-socket "$SOCK" -H "$C" \
  "http://localhost/v1/sessions/$SESSION/events?after=0"
```
