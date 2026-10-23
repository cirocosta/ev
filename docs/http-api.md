# HTTP API

`ev serve` exposes the same `/v1` API over a private Unix socket, Tailscale,
and an optional TCP listener. This page covers the core session workflow.

## Connect

The local socket is `$EV_STATE/ev.sock`; it requires no bearer token.
See [configuration](configuration.md) for the default state directory.
For a separate local server, run:

```sh
EV_STATE=/tmp/ev-api EV_HOME=/tmp/ev-api/home ev serve --tailscale=false
```

In another terminal:

```sh
curl --unix-socket /tmp/ev-api/ev.sock http://localhost/v1/info
```

Check the response's `api` version (currently `7`) and `capabilities` before
using optional features. The `/v1` path alone does not establish compatibility.
Send a stable, distinct `X-Ev-Client` header for each client; session actions
and event streams require it. Send JSON bodies with `Content-Type: application/json`.

`ev serve --listen HOST:PORT` uses plain HTTP and requires
`Authorization: Bearer TOKEN`, with the token stored in `$EV_STATE/server-token`.
Network listeners reject requests with an `Origin` header. See
[remote machines](remote.md) for Tailscale access and network trust boundaries.

## Sessions

All paths below start with `/v1`. Use full session IDs in `{id}`.
Session and input IDs are client-generated strings of 32 lowercase hex digits.

| Method and path | Request or result |
| --- | --- |
| `GET /info` | API version, build, defaults, capabilities. |
| `GET /models` | Providers, models, reasoning efforts. |
| `GET /sessions` | Array of session summaries; supports `ETag` / `If-None-Match`. |
| `POST /sessions` | `{"id":"...","cwd":"/absolute/server/path","permissions":"ask"}`; returns a session summary. Omitted settings use server defaults. |
| `GET /sessions/{id}/events?after=0&claim=1` | Follow events and take control as `X-Ev-Client`. Omit `claim=1` to observe. |
| `POST /sessions/{id}/claim` | Take control without opening a stream; no body. |
| `POST /sessions/{id}/input` | `{"id":"...","text":"Explain this project","mode":"queue"}`. Use `steer` to redirect an active turn. |
| `POST /sessions/{id}/interrupt` | `{"turn":"..."}`; interrupt the named turn. |
| `POST /sessions/{id}/discard` | `{"input":"..."}`; remove pending input. |
| `POST /sessions/{id}/decide` | `{"approval":"...","approved":true}`; resolve a tool approval. |
| `POST /sessions/{id}/answer` | `{"question":"...","answers":[{"text":"Use Go"}]}`; answer a question. |
| `POST /sessions/{id}/settings` | Change provider, model, or effort; see model-selection rules below. |
| `POST /sessions/{id}/close` | Archive; `{"keep_workspace":true}` retains a managed workspace. |

Claim control before submitting input or changing turn state. A new claim takes
control from the previous client. Successful actions return `200` with `{}`;
input acceptance does not mean the turn has finished. Observe its events.
Retrying an accepted input ID has no effect; use a new ID for new input.

Empty settings fields keep their current values, except that supplying
`provider` without `model` selects that provider's default model. If it has no
default, supply `model` or the request fails.

## Passive session tools and peer mail

The `session-tools` capability advertises `POST /v1/session-query`. It uses the
normal authenticated account/device boundary and requires `X-Ev-Client`. Native
model tools apply task-tree and mandatory wider-access approvals before calling
this transport; a client header is not an authenticated model-session principal.

Read a finite page without loading, recovering, claiming, or waking a session:

```json
{"action":"read","target":{"session":"FULL_SESSION_ID"},"after":0,"limit":10}
```

`FULL_SESSION_ID` is a placeholder for 32 lowercase hex digits. Actions:

| Action | Contract |
| --- | --- |
| `identify` | Resolve stable machine identity without exposing session metadata. |
| `list` | Passive summaries, stable ID order; `after` is an offset, `limit` is 1-20 (default 10). The live listing can change between pages. |
| `describe` | One passive identity/status summary and up to 64 recent launch edges; requires `target.session`. |
| `read` | Public records after a source sequence; `next_after` advances over omitted/private events too. `has_more` and per-record `truncated` distinguish incomplete pages. |
| `receipt` | Look up a sender/key/recipient receipt using `mail.id`, `mail.from`, `mail.to`, and `mail.key`; no recovery or runtime load. |
| `send` | Accept the complete canonical `mail` envelope, not ordinary human input. No idle wake or controller claim. |

A model-facing address includes `machine`, `session`, and optional `via`: the
stable executing-machine identity and the caller-local discovery route. Remote
routing uses existing trusted discovery, never arbitrary URLs. Once an identity
is resolved, transport requests carrying `via` must match that machine on the
receiving server. Repointing an alias cannot broaden a pending approval.

Records contain `ref` (`machine`, `session`, `seq`, `digest`), timestamp, role,
origin, bounded text, tool name when known, and failure/truncation indicators.
The digest pins the public projection excluding caller-local routing metadata,
not raw provider state or a Git revision. Pages are bounded by both item count
and JSON-encoded bytes. Torn final lines are left untouched by reads.

The mail contract is defined in `internal/event/mail.go`: sender, recipient,
turn/call provenance, retry key, body, frozen evidence excerpts, and canonical
attributed model context. Native tools supply provenance; arbitrary trusted API
clients are not cryptographically distinguished from the harness. Receipt IDs
are derived from stable sender identity, key, and stable recipient identity.
Retries compare canonical content, excluding attempt IDs and caller-local routes.
Fan-out is not transactional; native tools report per-recipient acceptance,
rejection, or unknown delivery. Keep the same envelope when a response is lost.

`session.mail` persists receipt state. A later `message` with its `mail` ID must
match that pending envelope exactly; it is not a human `input`. `model.context`
persists a bounded native request manifest, sharing unchanged instruction/tool
snapshots through the fold. `approval.required=true` requires a human decision
even in full-access and remains mandatory through child approval relays.

See [session coordination](sessions.md#coordinate-from-a-native-session) for
limits, authorization, attention, and effective-context behavior.

## Event stream and errors

Events use `application/x-ndjson`: one JSON object per line, not SSE.
The stream replays persisted events after `after` (default `0`), sends a `live`
frame, then follows new events. Use `curl -N` to display frames as they arrive.
Persisted events carry a positive `seq`; transient frames such as `live`, `text`,
`control`, and the 15-second `ping` have no sequence. Reconnect with the last
persisted `seq` as `after`. A cursor beyond the log returns `409` / `cursor`.

API errors contain `{"error":"explanation","code":"machine_readable_code"}`.
Common statuses are `400` (invalid request), `401` (token), `403` (forbidden),
`404` (not found), `409` (conflict, including `not_controller`), and `410` (closed).

For the full route list and request types, see
[`internal/server`](../internal/server/server.go); event payloads are defined in
[`internal/event`](../internal/event/event.go). Additional routes cover projects,
files, attachments, providers, MCP, memory, routines, notifications, and voice.
