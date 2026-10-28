# Server HTTP API

`ev serve` exposes one HTTP/1.1 API under `/v1`. The CLI, the viewer, remote
servers, and child sessions on other machines all use it. This page describes
the code in this checkout: `GET /v1/info` reports it as `"api": 7`. Routes live
in [api.rs](../crates/ev-server/src/api.rs), wire types in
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

Admitted network callers are still untrusted. Routes marked **local** below
return 403 `forbidden` to them, and a few routes narrow what they accept.
Every caller acts with the server account's access to files and credentials.

Send a stable, nonempty `X-Ev-Client` header; routes marked **client** return
400 without it. It names the caller for session control but is not a
credential. Listeners: [lib.rs](../crates/ev-server/src/lib.rs).

## Conventions

**Bodies.** Requests and responses are JSON unless a route says otherwise.
Most handlers decode a JSON object and return 400 for an unknown top-level
field; provider settings routes use their own decoder. Session and input IDs,
including a fork's new ID, are 32 lowercase hex characters chosen by the
client, which makes creation retryable. Many mutations return `{}`.

**Limits.** Headers must arrive within 10 s. Bodies must arrive within 30 s
(408) and fit a size limit (413): 20 MiB for paths ending in `/blobs`,
6 MiB + 64 KiB for paths ending in `/file`, 2 MiB otherwise. Handlers can be
stricter with a 400: blobs at most 8 MB, file text at most 1 MB,
volume-session requests at most 64 KiB. Volume uploads stream instead. A
socket write that stalls for 30 s ends the connection.

**Compression.** With `Accept-Encoding: gzip`, network listeners (never the
Unix socket) gzip 200 JSON or NDJSON responses of 1400 bytes or more.

**Errors.** Failures return `{"error": "message", "code": "code"}`; branch on `code`.

| Status | Codes | Meaning |
| --- | --- | --- |
| 400 | `invalid`, `forbidden`, `cancelled` | bad request; session policy refused it |
| 401 | `unauthorized` | missing or wrong token, not an owner device |
| 403 | `forbidden` | browser origin, or a **local** route or restricted input from the network |
| 404 | `not_found` | unknown route, session, or resource; memory turned off |
| 408, 413 | `invalid` | body too slow or too large |
| 409 | `conflict`, `not_controller`, `cursor` | stale state, another controller, cursor past the log |
| 410 | `closed` | session closed or server stopping |
| 500 | `internal`, `saved_uncertain` | server fault; after `saved_uncertain` the change may be saved, so reload |
| 503 | `unavailable` | a dependency is unavailable, such as provider settings |

Unknown routes and methods return 404; `HEAD` and `OPTIONS` are not
served. A missing file returns 404; other filesystem failures surface as
500 or 503, so do not rely on a specific status for them. Mappings: `ServerError` in [api.rs](../crates/ev-server/src/api.rs).

**Control.** Each session has at most one controller, a client ID. Actions
marked **ctl** return 409 `not_controller` when another client controls the
session; with no controller, any client may act. `POST /claim` takes control
from whoever holds it, so control coordinates clients but locks no one out.

**Acceptance is not completion.** A 200 from `/input` or `/goal`, or a 202
from `/ssh/operations`, means the server accepted the work; `/interrupt` only
requests cancellation. Follow the session event stream or poll the operation
for the outcome. A lost response does not prove failure; retry only where the
identity makes it safe:

| Operation | Retry behavior |
| --- | --- |
| `POST /sessions` | same `id` returns the existing session |
| `POST /sessions/{id}/input` | an input `id` the session has seen returns `{}` without a second turn |
| `POST /sessions/{id}/discard` | input already delivered or discarded succeeds |
| `POST /sessions/{id}/decide` | repeating a recorded decision succeeds; a different one is 409 |
| `POST /sessions/{id}/fork` | same target, source, and `seq` return the fork; else 400 |
| `POST /sessions/{id}/delete` | a missing session succeeds |
| `POST /sessions/{id}/project-association` | same `request_id` returns the recorded result |
| `POST /peers/{id}/mail` | same `id` returns `"duplicate": true`; changed content is 409 |
| `PUT /volumes/{handle}` | uploading to a live handle returns that volume |
| `POST /volume-sessions` | the same request resumes the preparation |

Catalog `PUT`/`DELETE` compare `previous`, and `notifications/act` clears the
actions it ran, so repeating a success fails. For these and other mutations,
such as `close`, read state before retrying.

## Streams

Streams are `application/x-ndjson`, one JSON object per line. A 200 only means
the stream started. Expect heartbeats and reconnects; a consumer that stops
reading for 30 s loses the stream.

### Session events

`GET /sessions/{id}/events?after=N` replays the session log after record `N`,
then follows it. A frame with `seq > 0` is a durable record: sequences start
at 1, increase by 1, the first has `type: "session"`, and all follow
[`Event`](../crates/ev-protocol/src/event.rs). Frames without `seq` are
transient and never replay. Each has its payload under a key named like its
type: `live` `{controller, status: {activity}, text}` after each replay,
`text` `{turn, offset, delta}` for streamed model text, `status` `{activity}`,
`control` `{client}` after a claim, `child.activity` (key `child_activity`),
and `ping`, a heartbeat every 15 s.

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
`X-Ev-Client` value, and keeps it loaded while connected. Each subscriber
queues up to 1024 frames. When the queue is full, transient frames are
dropped. A durable frame that does not fit ends a claimed stream; a passive
stream re-attaches from its cursor. See [stream.rs](../crates/ev-server/src/stream.rs).

### Other streams

| Route | First frames | Live frames | Heartbeat |
| --- | --- | --- | --- |
| `GET /memory/watch?after=N` | memory versions after index `N`, then `{"seq":0}` | new versions | `{"seq":0}`, 15 s |
| `GET /notifications/events` | `{"type":"snapshot","version","notifications"}` | notification changes | `{"type":"ping"}`, 15 s |
| `GET /voice/events` (local) | `{"type":"state","state"}` | voice frames | `{"type":"ping"}`, 15 s |

Memory watch replays nothing for a cursor past the end. Notifications and voice
have no cursor: reconnect and take the new snapshot.

### Preparation streams

`POST /volume-sessions` and `POST /volumes/pull` decode the request and check
caller restrictions, then answer 200 and stream while the work runs; most
validation errors, such as a malformed ID, arrive in the stream. Frames are
`{"type":"progress","message"}`, `{"type":"heartbeat"}` every 5 s, and a
terminal `{"type":"result","result"}` or `{"type":"error","message","code"}`.
Only `result` is success. Disconnecting or shutdown cancels the work, and
shutdown sends no terminal frame. Volume sessions time out after 20 minutes,
pulls after 1 hour. A missing terminal frame proves neither rollback nor
absence of a result: send the same request again to resume.

## Route reference

Paths are relative to `/v1`. **client** requires `X-Ev-Client`, **local** the
Unix socket. Braces list JSON body fields, not all of them required.

### Server, sessions, providers, machines

| Route | Access | Purpose |
| --- | --- | --- |
| `GET /sessions` | client | list summaries; `ETag` with `If-None-Match` returns 304 |
| `POST /sessions` | client | create `{id, cwd, general, project_id, env, provider, model, effort, permissions, parent}` |
| `GET /info` | | API version, build, name, defaults, `capabilities` (`goals`), providers, host report |
| `GET /models` | | provider and model catalog |
| `GET /provider-metrics?window=15m\|1h` | | provider call metrics; default `15m` |
| `GET`, `PUT /provider-settings` | PUT local | snapshot with `revision`; save `{revision, config}` |
| `PUT /provider-defaults` | | save `{revision, defaults}` |
| `POST`, `DELETE /provider-settings/{id}/key` | local | set `{revision, source, key}`; DELETE logs out |
| `POST /shutdown` | local | stop the server |
| `GET /machine` | client | executing machine report |
| `GET /machines`, `/compute` | client, local | tailnet machines, or compute pools from settings; `refresh=1` |
| `GET /activity?since=1h` | client | session activity since an RFC 3339 time or duration; default 1h |
| `GET /ssh/aliases` | client, local | aliases from `~/.ssh/config` and `/etc/ssh/ssh_config` |
| `POST /ssh/operations` | client, local | start `{id, host, config, socket, action, previous}`; 202; `GET`/`DELETE .../{id}` reads or cancels |

For `POST /sessions`, `cwd` must be an existing absolute directory after `~`
expansion (empty: the server's cwd). `permissions` is `ask` or `full-access`;
omitted settings come from provider defaults. A `general` session takes no
`cwd` or `parent`; a child (`parent`) takes no `project_id`. `env` applies only
on the Unix socket; otherwise the session gets the server's environment.

### Session actions

All routes below require **client** and start with `/sessions/{id}`. An
invalid ID returns 400; an unknown one 404. Rows marked **ctl** check control.

| Route | Purpose |
| --- | --- |
| `GET /events?after=N&claim=1` | replay and follow; see [Session events](#session-events) |
| `POST /claim` | take control; body ignored |
| `POST /input` | ctl; submit `{id, text, mode, review, attachments, voice, resume}`; `mode` is `steer` or `queue` |
| `POST /discard` | ctl; withdraw queued `{input}` |
| `POST /interrupt` | ctl; cancel the running turn; `{turn}` must match it when nonempty |
| `POST /decide`, `/answer` | ctl; approval `{approval, approved, reason}`, question `{question, answers, reason}` |
| `POST /settings`, `/meta` | ctl; `{provider, model, effort}` for later turns; `{title, description, if_title}` |
| `POST /goal`, `/planning` | ctl; goal `{action, objective, budget}`; planning `{enabled}` |
| `POST /voice` | record a voice event `{action, role, text, by}` |
| `POST /project-association` | ctl; move `{request_id, expected_revision, project_id}` |
| `POST /close` | ctl; archive; optional `{keep_workspace, force, review}` |
| `POST /archive-cleanup` | confirm cleanup of an archive; body `{}` |
| `POST /delete` | delete the session permanently |
| `POST /fork` | copy records up to `{seq}` into new session `{id}`; returns its info |
| `POST /side-question` | ask `{question}`; blocks until the model answers |
| `POST /label` | regenerate the label; blocks on a background model call |
| `GET /verdicts`, `/changes` | background check verdicts; workspace changes made in the session |

Input with empty text and no attachments returns `{}` and does nothing when its
`id` and `mode` are valid and it has no `voice`; otherwise it returns 400.

### Session files and blobs

These routes also start with `/sessions/{id}` and first verify the session
workspace. `path` is a relative query parameter; absolute paths, `.`, `..`,
empty components, `.git`, and symlinks are refused. See
[files.rs](../crates/ev-server/src/files.rs).

| Route | Purpose |
| --- | --- |
| `GET /file?path=` | read text (at most 1 MB) with `version` and, in Git, `git_head` |
| `POST /file` | ctl; save `{path, content, version}`; idle session and existing file only |
| `GET /files?path=&git=defer`, `/files/status?path=` | a directory's entries (at most 2000), or their Git status; `defer` skips it |
| `GET /files/all` | workspace paths, at most 50,000 |
| `GET /image?path=` | PNG, JPEG, GIF, or WebP bytes, at most 8 MiB |
| `POST /blobs`, `GET /blobs/{ref}` | store raw PNG, JPEG, or GIF bytes (128 MiB per session), returning a content hash `ref`; read them |
| `/skill/file`, `/skill/image`, `/skill/files`, `/skill/files/status` | the same routes inside an installed skill |

A save sends back the `version` from the read; any change since returns 409.
`git_head` in a save body is ignored. Skill routes require `skill`, a location
from the session's skill catalog, and resolve `path` in its directory.

### Projects, memory, peers (all **client**)

| Route | Purpose |
| --- | --- |
| `GET /project-catalog`, `GET /project-catalog/{id}` | list or read work projects |
| `PUT /project-catalog/{id}` | save `{definition, previous}`; `previous` is required and may be `null` |
| `DELETE /project-catalog/{id}` | remove `{previous}`; returns `{"removed": true}` |
| `GET /memory?session=` or `?level=&scope=` | facts for a session, or for level `project` or `machine`; one is required; `all=1` adds forgotten ones |
| `POST /memory/facts` | add `{level, scope, text, tags, pinned, force}` |
| `POST /memory/facts/{id}` | change `{text, tags, pinned, forgotten, level, scope, verify, reason, session, revert}` |
| `GET /memory/facts/{id}/history?session=` | versions of a fact |
| `GET /memory/proposals`, `POST /memory/proposals/{id}` | list proposals or decide `{accept}` |
| `GET /memory/digest`, `GET /memory/versions?project=` | project digests or versions |
| `GET /memory/watch?after=N` | stream; see [Other streams](#other-streams) |
| `GET /peers`, `GET /peers/{id}` | page of sessions, or one's public record; `after`, `limit` (max 20, default 10) |
| `POST /peers/{id}/mail` | deliver `{id, key, from, to, text, evidence}`; `to.session` must equal `{id}` |

Memory routes return 404 when memory is off (`"memory": false` in settings or
`EV_MEMORY=off`). Peer routes never load, claim, or wake a session; task-tree
policy for peer tools is enforced by the native tools, not here.

### Volumes, notifications, voice, MCP

| Route | Access | Purpose |
| --- | --- | --- |
| `GET /volumes`, `GET /volumes/{handle}` | | list or describe volumes |
| `GET /volumes/{handle}/stream` | client | export as `application/x-tar`; 409 while a session uses it |
| `PUT /volumes/{handle}` | client | create from a tar body, at most 16 GiB, failing after 1 minute idle |
| `DELETE /volumes/{handle}` | client | destroy a volume |
| `POST /volumes/pull` | client, local | copy `{machine, volume}` from another server; preparation stream |
| `POST /volume-sessions` | client | create `{id, project_id, inputs, settings, env, pod}`; preparation stream |
| `GET /notifications`, `GET /notifications/events` | client | list, or stream |
| `POST /notifications/read`, `/dismiss` | client | mark `{ids, all}` read; dismiss `{id}` |
| `POST /notifications/act` | client | run action `{id, action, claim}`; `claim` claims the target session first |
| `GET /voice`, `POST /voice`, `GET /voice/events` | client, local | voice state, control `{action, machine, session}`, stream |
| `GET /mcp?cwd=&connect=1` | | usable MCP servers; `connect=1` probes them (local, 20 s) |
| `GET /mcp/{name}`, `POST /mcp` | local | read an entry, or apply `{action, name, ...}` |

For network callers, `POST /volume-sessions` refuses `directory` inputs and
repository inputs given as an absolute path or `file://` URL, ignores `env`,
and places pods only in pools listed in settings. `GET /mcp` hides server
fingerprints. See [volumes.rs](../crates/ev-server/src/volumes.rs),
[notifications.rs](../crates/ev-server/src/notifications.rs),
[voice.rs](../crates/ev-server/src/voice.rs), [mcp.rs](../crates/ev-server/src/mcp.rs).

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
  "http://localhost/v1/sessions/$SESSION/input" &&
curl -sN --unix-socket "$SOCK" -H "$C" \
  "http://localhost/v1/sessions/$SESSION/events?after=0"
```
