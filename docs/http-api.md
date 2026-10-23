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

## Event stream and errors

Events use `application/x-ndjson`: one JSON object per line, not SSE.
The stream replays persisted events after `after` (default `0`), sends a `live`
frame, then follows new events. Use `curl -N` to display frames as they arrive.
Persisted events carry a positive `seq`; transient frames such as `live`, `text`,
`control`, and the 15-second `ping` have no sequence. Reconnect with the last
persisted `seq` as `after`. A cursor beyond the log returns `409` / `cursor`.

The durable `prompt` event records `turn`, `instructions`, `scope`, and optional
`tools` before a turn's provider request. Native requests use scope `system`;
Claude Code uses `append`, containing only ev's additions, not Claude's hidden
system prompt or native tool definitions. Identical prompts are omitted within a
turn; the first prompt is always recorded each turn, and changed MCP tool sets
produce another event. A persistence failure prevents the request. The fold
retains the latest prompt, including after the turn ends. This records preparation
for dispatch, not proof of delivery. Auxiliary compaction and companion requests
are outside this event's scope; recalled memory, planning guidance and skill bodies
are separately recorded conversation context, not system instruction text.

Session headers and `workspace_ready` may include `instruction_sources`, an
ordered list of `{path,text}` for successfully loaded instruction files. Text is
normalized exactly as embedded in the recorded project instructions. Missing or
rejected files are not sources. Forks and asides retain this frozen metadata;
legacy logs may have instructions without structured sources.

API errors contain `{"error":"explanation","code":"machine_readable_code"}`.
Common statuses are `400` (invalid request), `401` (token), `403` (forbidden),
`404` (not found), `409` (conflict, including `not_controller`), and `410` (closed).

For the full route list and request types, see
[`ev-server`](../crates/ev-server/src/api.rs); event payloads are defined in
[`ev-protocol`](../crates/ev-protocol/src/event.rs). Additional routes cover projects,
files, attachments, providers, MCP, memory, routines, notifications, and voice.
