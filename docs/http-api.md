# HTTP API

The ev server exposes an HTTP/1.1 API for its command-line interface (CLI), viewer (a macOS app; [Viewer overview](ev-view/README.md)), and other clients.
Script ev or write a client: create sessions, submit work, and stream events. A session is a unit of server-owned agent work that outlives clients. Read [Getting started](getting-started.md) and [Sessions](sessions.md) first.

## Reach the server

`$EV_STATE` names the state directory (default `~/.local/state/ev`), and `$EV_HOME` the configuration directory (default `~/.ev`). The `ev serve` command starts the server, which accepts requests on these listeners:

| Listener | Address | Admission | Trusted |
| --- | --- | --- | --- |
| Unix socket | `$EV_STATE/ev.sock`, mode `0600` | file permissions | yes |
| TCP | `ev serve --listen ADDR`, where `ADDR` is `IP:PORT` | `Authorization: Bearer TOKEN` | no |
| Tailscale | this machine's IP on its tailnet (the private Tailscale network), first free port of 7448-7457 | bearer token, or a device signed in to the same Tailscale user as the server's machine (an owner device) | no |

Only trusted callers can use routes with the `local` access rule in
[HTTP API routes](http-api-routes.md#reading-the-tables). Network callers
receive 403 `forbidden` on those routes. The server also ignores environment
variables (`env`) they pass when creating a session and refuses
[inputs](sessions.md#inputs) that copy its own files (a directory or local
Git repository) with 403 `forbidden`. It also omits Model Context Protocol
(MCP) server fingerprints and detailed errors. Admitted requests use the
server account's access to files and credentials.

The server serves plain HTTP, without Transport Layer Security (TLS).
Tailscale encrypts tailnet traffic; direct TCP sends tokens in cleartext.
Use direct TCP only on a trusted network. To save a server's address and
token as a remote, read [Remote servers](remote.md#remote-servers).

The Tailscale listener is on unless you pass `--tailscale=false` or set
`"tailscale": false` in `$EV_HOME/settings.json`. If binding fails, the
server runs without it. Only `--listen` turns on TCP; `tailscale` is the only
listener-related setting. Read [Settings file](providers.md#settings-file).

With `--listen`, the server loads `$EV_STATE/server-token`, creating the
file privately from 32 random bytes if missing. The token works on both TCP
and Tailscale listeners. Without `--listen`, the server loads no token, so
only owner devices can connect over Tailscale, even if a token file exists.

Network checks run in order: a browser request, which carries a nonempty
`Origin` header or a `Sec-Fetch-Site` header, gets 403 `forbidden`;
otherwise an exact bearer token admits the request.
Failing that, Tailscale admits owner devices and caches success for 60 s.
Other requests get 401 `unauthorized`, even for `GET /v1/info`.

```mermaid
flowchart TD
    N["Network request"] --> O{"Origin or Sec-Fetch-Site?"}
    O -->|yes| F["403 forbidden"]
    O -->|no| B{"Exact Bearer TOKEN?"}
    B -->|yes| A["Admitted, untrusted"]
    B -->|no| T{"Tailscale listener and owner device?"}
    T -->|"yes, cached for 60 s"| A
    T -->|no| U["401 unauthorized"]
```

Send a stable, nonempty `X-Ev-Client` header of at most 256 visible ASCII
characters. Every route except `GET /v1/info` and `POST /v1/shutdown`
requires it, returning 400 `invalid` when absent or malformed. It names the client for [session control](#errors-and-control),
where one client at a time controls a session; it is not authentication.
`POST /v1/shutdown` requires the Unix socket. Implementation:
[lib.rs](../crates/ev-server/src/lib.rs),
[auth.rs](../crates/ev-server/src/auth.rs), and
[mcp.rs](../crates/ev-server/src/mcp.rs).

## Versions

`GET /v1/info` reports `"api": 9`. The CLI, viewer, and other servers use
the `ev-client` crate. These clients and server discovery reject a different
API version; local client errors name both versions. A session can delegate
work to a child session on another machine ([Subagents](subagents.md)).
Let child sessions finish before upgrading those machines together. `ev stop`
uses `GET /v1/info` and `POST /v1/shutdown` across versions. Implementation:
[ev-client/discovery.rs](../crates/ev-client/src/discovery.rs) and
[ev-remote/discovery.rs](../crates/ev-remote/src/discovery.rs).

## Owner identity

`GET /v1/info` returns `owner_domain`, an opaque pair of `server_id` and
`account_id`, each 32 lowercase hexadecimal characters from 16 random bytes.
The pair identifies the state stored in `$EV_STATE` under an operating-system
(OS) account.
Use it to recognize an installation across addresses: Unix, bearer-token, and
owner device connections see the same pair. No header, including `X-Ev-Client`,
sets it. The response exposes no private account binding, grants no filesystem
permission, and changes no control policy.

The server loads `$EV_STATE/server-identity.json` before listeners or
background work start, under a lock that prevents a second server from
using the state directory. It creates a record only when no file or link
exists there, writes a temporary file, and renames it into place. Any write
failure aborts startup, even after rename. The next start reads any record
left behind.

| Identity lifecycle | Contract |
| --- | --- |
| Private record | Version `1`, both IDs, and `account_binding` with integer user ID (UID) and exact OS account-database name. The server uses no environment or home-path fallback. |
| File validation | The server requires an owned, ordinary, single-link file with no group or other permission bits. It reads the validated descriptor with a 4 KiB ceiling. |
| Record validation | Symlinks, duplicate keys, unknown fields, unsupported versions, malformed IDs, and changed bindings refuse startup without regeneration. |
| Account lookup | Real and effective UIDs must match. Failed lookups, empty names, and names containing U+FFFD refuse startup. |
| Continuity | Restart, token rotation, and home relocation preserve identity. Copying state to matching UID and name also preserves it; there is no clone detection. |
| UID reuse | If another account reuses the UID under a different name, startup refuses. If it reuses both the UID and the name, the server cannot tell. The IDs identify installation state and an account, not a machine, device, or person. |
| Account rename | Startup refuses the changed binding. There is no migration command: restore the original account, or remove `server-identity.json` so the next start creates a new `owner_domain` pair, which ends identity continuity. |
| Same-account processes | Any process running as the account can edit, copy, or remove the file. |

`owner_domain` is optional. The `ev-client` crate treats a missing field
as unavailable identity and rejects a null, incomplete, or malformed pair. It uses no hostname, URL, token, or session fallback.
Clients can ignore unknown response fields. Implementation:
[identity.rs](../crates/ev-server/src/identity.rs) and
[bodies.rs](../crates/ev-client/src/bodies.rs).

## Conventions and limits

| Request convention | Rule |
| --- | --- |
| Paths | Every request path starts with `/v1`. This page and [HTTP API routes](http-api-routes.md) leave that prefix out unless they write a path in full. Percent-encode each path parameter value: a value `a/b` becomes `a%2Fb`. File paths and skill locations use queries because URL clients collapse `.` and `..` path segments. |
| Methods | `GET` reads. `POST` creates in a collection, such as a session, a fork, or a [session command](http-api-commands.md); a few named actions also use it (`label`, `act`, `read`, `revert`, `pull`, `probe`, `coordination`, `shutdown`). `PUT` creates or replaces the resource the path names, `PATCH` changes selected fields, and `DELETE` removes. Wrong methods on known paths return 405 `invalid` with `Allow`. |
| JSON | Bodies use JSON objects unless specified otherwise. Unknown top-level fields return 400 `invalid`. Many mutations return `{}`. |
| Provider requests | Unknown fields and other decoding failures return 400 `invalid` with the fixed message "invalid provider settings request", without echoing a body that may contain keys. Implementation: [providers.rs](../crates/ev-server/src/providers.rs). |
| Client-chosen IDs | Session, input, goal, and action-key IDs are 32-character lowercase hexadecimal strings. |
| Preconditions | A body precondition prevents overwriting concurrent changes: file `version`, provider settings `revision`, catalog project `previous`, or a session command's `expect`. A mismatch returns 409 `conflict`; read current state before retrying. |

Headers have a 10 s deadline. Buffered bodies have a 30 s deadline
(408 `invalid`) and a size ceiling (413 `invalid`):

| Body | Ceiling |
| --- | --- |
| Blob upload | 16 MiB |
| File save | 6 MiB + 64 KiB |
| `POST /volume-sessions` and coordination | 64 KiB |
| Other JSON | 2 MiB; limits in [routes.rs](../crates/ev-server/src/routes.rs) |

A `GET` body is never read. Handlers can impose stricter limits, including
a 1 MiB file-text ceiling, with 400 `invalid`. Volume uploads stream instead.
A socket write stalled for 30 s ends the connection.

With `Accept-Encoding: gzip`, network listeners compress 200 JSON responses
of at least 1400 bytes, plus session, memory, and notification streams whose
first HTTP body frame (possibly several JSON objects) meets that threshold.
Responses on the Unix socket, voice event stream, and volume preparation
streams are not compressed; read [Other streams](#other-streams).
Implementation: [gzip.rs](../crates/ev-server/src/gzip.rs).

## Errors and control

Failures return `{"error":"message","code":"code"}`. Branch on `code`.

| Status | Codes | Meaning (`ServerError` mappings in [error.rs](../crates/ev-server/src/error.rs)) |
| --- | --- | --- |
| 400 | `invalid`, `cancelled` | invalid request or canceled work |
| 401 | `unauthorized` | failed network admission |
| 403 | `forbidden` | browser origin, local-only route, restricted input, or session policy |
| 404 | `not_found` | missing route, resource, or file, or memory disabled |
| 409 | `conflict`, `not_controller`, `cursor` | stale state or conflicting ID, another controller, or cursor past stored records |
| 410 | `closed` | archived session or server stopping |
| 500 | `internal`, `saved_uncertain` | server or filesystem fault; `saved_uncertain` means a change may be saved, so reload |
| 503, 504 | `unavailable` | unavailable dependency or filesystem; 504 for bounded reads such as Git status or the process table timing out |

One client (the controller) controls a session at a time; the others observe.
Routes marked `ctl` in [HTTP API routes](http-api-routes.md), and commands
marked `ctl` in [Session commands](http-api-commands.md), return
409 `not_controller` when another client has control. Any admitted client
can act on an unclaimed session; a `control.claim` command takes control.
Clients steer a session with commands: `POST /sessions/{id}/commands` takes
one JSON object whose `type` names the command and returns `{"seq": N}`, the
length of the session's log once the server accepted it.

## Acceptance and retries

An `input.submit` or `goal.set` command returns 200 when the server accepts
work, not when a turn (from the model's input to its final reply) finishes.
`POST /ssh/operations` checks for, starts, or installs an ev server on a
Secure Shell (SSH) host and returns 202 Accepted; poll
`GET /ssh/operations/{id}` for its outcome. A `turn.interrupt` command only
requests cancellation; follow session events to see the turn end.

A lost response does not prove failure. Retry the operations in the table with the same client-chosen IDs and body. Authorization, control, resource state, retention, or storage errors can still reject a repeat. Do not assume that every `PUT` or `DELETE` is safe to repeat: another client can change the resource between your attempts. Rely on the table's repeat behavior.

| Operation | Repeat behavior |
| --- | --- |
| `POST /sessions` | returns the existing session when ID and creation fields match; it does not compare every setting |
| `POST /sessions/{id}/forks` | same target ID, source, and sequence return the fork |
| `POST /sessions/{id}/commands` | depends on the command; read [Repeating a command](http-api-commands.md#repeating-a-command) |
| `PUT /sessions/{id}/archive` | succeeds for the controller if already archived |
| `DELETE /sessions/{id}` | succeeds if already deleted |
| `PUT /memory/proposals/{id}/decision` | same decision returns the proposal; opposite decision conflicts |
| `POST /peers/{id}/mail` | recorded duplicate returns `"duplicate":true` |
| `POST /notifications/{id}/act` | retained matching `key` returns `{}` after completing any pending action; only the latest 256 action records are retained |
| `POST /ssh/operations` | same request returns the operation while its record is retained |
| `PUT /volumes/{handle}` | returns a live volume only with matching `origin: upload` labels; different labels conflict; archive content is not compared |
| `POST /volume-sessions` | matching ID and creation fields resume preparation |

The server saves a notification action's `key` before running its command.
A retry can finish a pending action after restart; restart alone does not.
A precondition can fail on retry with 409 `conflict` after the first write
succeeds; read current state before calling it a failed write. Implementation:
[notifications.rs](../crates/ev-server/src/notifications.rs).

## Streams

Streams use newline-delimited JSON (NDJSON), `application/x-ndjson`, one
object per line. A 200 status means only that the stream opened; read later
frames for the outcome. Pings run at fixed intervals regardless of activity.
A 30 s delivery stall ends the stream.

### Session events

`GET /sessions/{id}/events?after=N` replays recorded events after `N`, then
follows (streams) new ones. Durable `seq` starts at 1 and increases by 1.
Record `seq` 1 always has `type: "session"`. Fold (apply) events to build
state. Wire type: `Event` in [event.rs](../crates/ev-protocol/src/event.rs).

Frames without `seq` are transient and never replay:

| Type | Payload |
| --- | --- |
| `live` | `live: {controller, status: {activity}, text}` replaces current live state after replay and when a provider retry discards partial text |
| `text` | `text: {turn, offset, delta}` carries streamed model text |
| `status` | `status: {activity}` |
| `control` | `control: {client}` after a claim |
| `child.activity` | `child_activity` carries child-session activity |
| `ping` | top-level `type` and `time`, every 15 s |

Reset partial text on `live`, even when empty. Start at `after=0`. During
reconnect replay, skip durable records with `seq <= after`. Otherwise require
`seq == after + 1`; treat gaps as errors. After applying a durable record,
set `after` to its `seq`. Reconnect with backoff. On 409 `cursor`, rebuild
derived client state from 0. Stop on durable `close`, the record written
when archiving. Implementation:
[raw_follow.rs](../crates/ev-client/src/raw_follow.rs).

A loaded session is held in memory. The default unload threshold is 10 min
of inactivity, with no request using it and no work or retained resources.
Running shells and open browsers can keep it loaded. Following reads an
unloaded session's journal, its append-only durable record, without keeping
it loaded, switching source on load or unload with another `live` frame.
Queues hold at most 1024 frames; when full they drop transients except `live`.
If a durable record or `live` cannot fit, the server reattaches on the same
HTTP response from its last sent `seq`, sending missed records and a new `live`.
Implementation: [stream.rs](../crates/ev-server/src/stream.rs) and
[unload.rs](../crates/ev-session/src/unload.rs).

### Other streams

| Route | Initial data | Following data |
| --- | --- | --- |
| `GET /memory/watch?after=N` | versions after index `N`, then `{"type":"ready"}` | new versions |
| `GET /notifications/events` | `snapshot` with `version` and `notifications` | notification changes |
| `GET /voice/events` (local) | `state` with `state` | voice frames |

Memory watch replays nothing for a cursor past the end. Notifications and
voice have no cursor: reconnect for a fresh snapshot. All three ping every 15 s.

`POST /volume-sessions` creates a session whose inputs the server prepares
into a [volume](volumes.md). Both this route and `POST /volumes/pull` return
preparation streams: `progress` with `message`, `ping` every 5 s, then one
terminal frame. Success is `result` with `result`; failure is `error` with
`message`, `code`, and the `status` an HTTP error would have had.
Session preparation times out after 20 min, and a pull after 1 h. Both check
caller restrictions before streaming; pulls also validate the volume handle.
Other validation errors arrive in-stream; read [Volumes](volumes.md).

Disconnect or shutdown cancels preparation; shutdown sends no terminal frame.
A missing terminal frame proves neither rollback nor absence of a result.
Retry the same request; a pull can restart transfer.

## Terminals

Terminals run as the reached server's OS user, without SSH or a viewer-local
fallback. Create, list, describe, and close them through the
[terminal routes](http-api-routes.md#terminals); attach with a binary WebSocket,
not NDJSON. Detaching preserves the shell; server restart loses it. Read the
[terminal API contract](ev-view/terminal.md#http-api-contract) for IDs, retries,
admission, render revisions, input uncertainty, and limits.

## Example: create, prompt, and follow

Use [Getting started](getting-started.md) to start the server and configure
a provider. This curl and OpenSSL example omits `cwd`, so the session runs
where `ev serve` started. An explicit `cwd` must name a directory on the
server's machine, not the client's. For TCP, drop `--unix-socket "$SOCK"`,
use `http://ADDR/v1/...`, and add `-H "Authorization: Bearer TOKEN"` with
`TOKEN` read from the server's `$EV_STATE/server-token`. Stopping curl ends
only the stream.
`mode` is required here: `queue` waits for a running turn to end, while `steer`
delivers into it. Read [Session commands](http-api-commands.md) for other fields.

```sh
SOCK="${EV_STATE:-$HOME/.local/state/ev}/ev.sock"
C='X-Ev-Client: example' J='Content-Type: application/json'
SESSION=$(openssl rand -hex 16) INPUT=$(openssl rand -hex 16)
curl -sS --fail-with-body --unix-socket "$SOCK" -H "$C" -H "$J" \
  -d "{\"id\":\"$SESSION\"}" http://localhost/v1/sessions &&
curl -sS --fail-with-body --unix-socket "$SOCK" -H "$C" -H "$J" \
  -d "{\"type\":\"input.submit\",\"id\":\"$INPUT\",\"text\":\"Hello\",\"mode\":\"queue\"}" \
  "http://localhost/v1/sessions/$SESSION/commands" &&
curl -sSN --fail-with-body --unix-socket "$SOCK" -H "$C" \
  "http://localhost/v1/sessions/$SESSION/events?after=0"
```
