# HTTP API routes

This is the route inventory for the server in this checkout. Start with the
[HTTP API overview](http-api.md) for transport, authentication, limits, errors,
and stream semantics. Paths below are relative to `/v1`. All session routes
require `X-Ev-Client`. Request field lists identify accepted top-level fields;
consult the linked handlers and wire types for nested values, required fields,
validation, and response shapes. A listed field is not necessarily required.

## Session actions

All paths in this table start with `/sessions/{id}`. A session controller is
needed for operations that change controlled session state; claim explicitly or
use `claim=1` when attaching to the event stream. A successful action is not
necessarily a completed turn. See [session dispatch](../crates/ev-server/src/api.rs)
and [ev-protocol](../crates/ev-protocol/src/lib.rs).

| Method and suffix | Purpose; JSON fields |
| --- | --- |
| `GET /events` | replay and follow events; `after` and `claim` query parameters |
| `POST /claim` | claim control |
| `POST /input` | submit `{id, text, mode, review, attachments, voice, resume}` |
| `POST /discard` | discard queued `{input}` |
| `POST /interrupt` | interrupt `{turn}` |
| `POST /decide` | decide approval `{approval, approved, reason}` |
| `POST /answer` | answer question `{question, answers, reason}` |
| `POST /settings` | change `{provider, model, effort}` |
| `POST /meta` | change `{title, description, if_title}`; body `client` is accepted but ignored in favor of the header |
| `POST /project-association` | change `{request_id, expected_revision, project_id}` |
| `POST /close` | archive; optional body `{keep_workspace, force, review}` |
| `POST /archive-cleanup` | confirm archive cleanup; body `{}` |
| `POST /delete` | delete a session |
| `POST /fork` | fork at `{id, seq}`; returns new session info |
| `POST /side-question` | ask `{question}` |
| `POST /voice` | record `{action, role, text, by}` |
| `POST /label` | refresh label |
| `GET /verdicts` | retrieve verdicts |
| `POST /goal` | manage `{action, objective, budget}` |
| `POST /planning` | set `{enabled}` |
| `GET /changes` | retrieve workspace changes |

## Session files and blobs

These routes also start with `/sessions/{id}`. File and image routes verify the
session workspace. `path` is a query parameter for reads; `git=defer` on file
listings defers Git status. File writes use `{path, content, version, git_head}`.
Inspect [files.rs](../crates/ev-server/src/files.rs) and the session file
handlers for path restrictions and conflict handling before writing a client.

| Method and suffix | Purpose |
| --- | --- |
| `GET /file`, `POST /file` | read or save a file |
| `GET /files`, `GET /files/status`, `GET /files/all` | list files, retrieve status, or list all |
| `GET /image` | read an image as bytes |
| `POST /blobs` | upload raw blob bytes |
| `GET /blobs/{reference}` | retrieve blob bytes |
| `GET /skill/file`, `POST /skill/file` | read or save a skill file |
| `GET /skill/image`, `/skill/files`, `/skill/files/status` | image, listing, or status for an installed skill |

Skill routes require the `skill` query parameter with the installed skill
location; their `path` query parameter is relative to that skill root. The
skill write uses the same fields as a session file write.

## Projects, memory, and peers

These routes require the client header. See
[stores.rs](../crates/ev-server/src/stores.rs) and
[peers.rs](../crates/ev-server/src/peers.rs) for request and response types.

| Method and path | Purpose; JSON fields or query |
| --- | --- |
| `GET /project-catalog`, `GET /project-catalog/{id}` | list or get work projects |
| `PUT /project-catalog/{id}` | save `{definition, previous}`; `previous` must be present and may be null |
| `DELETE /project-catalog/{id}` | remove with `{previous}` |
| `GET /memory` | list facts; filters include `level`, `scope`, `session`, `all` |
| `POST /memory/facts` | add `{level, scope, text, tags, pinned, force}` |
| `POST /memory/facts/{id}` | change `{text, tags, pinned, forgotten, level, scope, verify, reason, session, revert}` |
| `GET /memory/facts/{id}/history` | history; optional `session` query |
| `GET /memory/proposals`, `POST /memory/proposals/{id}` | list or decide with `{accept}` |
| `GET /memory/digest`, `GET /memory/versions` | project digests or versions; versions accepts `project` |
| `GET /memory/watch` | follow memory changes; `after` cursor |
| `GET /peers`, `GET /peers/{id}` | passive session listing or public records; `after` and `limit` paginate |
| `POST /peers/{id}/mail` | send `{id, key, from, to, text, evidence}`; recipient must match path |

Peer reads and mail do not load, recover, claim, or wake a session. Memory routes
are unavailable when memory is disabled. Project catalog updates use `previous`
for conflict detection. See the source for the applicable identity and retry
rules; do not blindly retry an uncertain mutation.

## Volumes, voice, MCP, and notifications

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /volumes`, `GET /volumes/{handle}` | authenticated | list or describe volumes |
| `POST /volumes/pull` | client, local | copy `{machine, volume}`; returns a preparation stream |
| `DELETE /volumes/{handle}` | client | destroy a volume |
| `GET /volumes/{handle}/stream` | client | export a tar stream |
| `PUT /volumes/{handle}` | client | stream an upload |
| `POST /volume-sessions` | client | create a volume-backed session; returns a preparation stream |
| `GET /voice`, `POST /voice`, `GET /voice/events` | client, local | voice state, control, and event stream |
| `GET /mcp` | authenticated | list usable MCP servers; `cwd` selects workspace; `connect=1` probes locally |
| `GET /mcp/{name}`, `POST /mcp` | local | inspect or modify MCP configuration |
| `GET /notifications`, `GET /notifications/events` | client | list or follow notifications |
| `POST /notifications/read` | client | mark `{ids, all}` read |
| `POST /notifications/dismiss` | client | dismiss `{id}` |
| `POST /notifications/act` | client | invoke `{id, action, claim}` |

`POST /volume-sessions` accepts `{id, project_id, inputs, settings, env, pod}`.
Network callers cannot use inputs that read server directories or local Git
repositories. See the [request type and defaults](../crates/ev-session/src/volumes.rs)
and [request admission](../crates/ev-server/src/api.rs) for nested types and
restrictions.

See [volumes.rs](../crates/ev-server/src/volumes.rs),
[voice.rs](../crates/ev-server/src/voice.rs),
[mcp.rs](../crates/ev-server/src/mcp.rs), and
[notifications.rs](../crates/ev-server/src/notifications.rs) for the
operation-specific contracts and restrictions. A volume destroy or upload can
change persistent data; verify the handle and state before sending a request.
