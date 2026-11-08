# HTTP API routes

The ev server exposes HTTP API routes to clients: the command-line
interface (CLI), the viewer (the macOS app), and other servers. Use this
reference for access rules, fields, and limits. Read [HTTP API](http-api.md)
first for connections, identity, errors, retries, and stream formats.

## Reading the tables

Paths are relative to `/v1` and cover all 91 routes of API version 8 (the
version `GET /info` reports) in [routes.rs](../crates/ev-server/src/routes.rs).
Braces in the Purpose column list JSON body fields, not all required.

A session is one unit of agent work; the server owns it, and it outlives
every client. Exactly one client, the controller, controls it at a time;
others observe. Use `POST /sessions/{id}/claim` to take control.

| Access | Meaning |
| --- | --- |
| client | Requires a nonempty `X-Ev-Client` header; a missing one returns 400 `invalid`. |
| local | Requires that header and the trusted Unix socket; network callers receive 403 `forbidden`. |
| ctl | Requires that header and checks session control; another controller causes 409 `not_controller`. An unclaimed session permits the action. |
| any build | Needs no `X-Ev-Client`; clients of another API version can call it. The listener's authentication still applies; see [Reach the server](http-api.md#reach-the-server). |

JSON request bodies default to 2 MiB; excess buffered bodies return
413 `invalid`. Exceptions: file saves (6 MiB + 64 KiB for JSON escaping of
1 MiB content), coordination and volume-session creation (64 KiB), and
blobs (16 MiB). The tables' content limits also apply. Buffered bodies time
out after 30 s with 408 `invalid`. Volume tar uploads stream instead, with a
16 GiB ceiling and 60 s idle limit.

## Server, providers, and machines

Read [Providers and settings](providers.md) for model configuration and
[Remote machines and pods](remote.md) for machines (hosts that run an ev
server) and compute pools (named entries under `compute` in `settings.json`).

| Route | Access | Purpose |
| --- | --- | --- |
| `GET /info` | any build | API version, build, server name, defaults, `owner_domain` (see [Owner identity](http-api.md#owner-identity)), `capabilities` (`goals` when configured), providers, and host report. |
| `POST /shutdown` | local, any build | Stop the server; no client header required. |
| `GET /models` | client | Provider and model catalog. |
| `GET /providers/metrics?window=15m\|1h` | client | Provider call metrics; default `15m`. |
| `GET /providers/settings` | client | Settings snapshot with `revision`. |
| `PUT /providers/settings` | local | Save `{revision, config}`. |
| `PUT /providers/defaults` | client | Save `{revision, defaults}`. |
| `PUT /providers/{id}/credentials` | local | Set `{revision, source, key}`. |
| `DELETE /providers/{id}/credentials` | local | Log out with `{revision}`. |
| `GET /server/machine` | client | Report on the executing machine, a host running an ev server. |
| `GET /machines?refresh=1` | local | List machines: the local machine, Tailscale devices, and configured Secure Shell (SSH) machines; `refresh=1` requests fresh Tailscale discovery. |
| `GET /compute-pools?refresh=1` | local | List compute pools from settings. |
| `GET /activity?since=1h` | client | Session activity since an RFC 3339 timestamp or duration; default `1h`. |
| `GET /ssh/aliases` | local | SSH aliases from `~/.ssh/config` and `/etc/ssh/ssh_config`. |
| `POST /ssh/operations` | local | Check for, start, or install an ev server on an SSH host: `action` is `check`, `start`, or `install`; `start` and `install` require `previous`: the `id` of an unused `check` operation with the same `host`, `config`, and `socket` that ended in `needs_start` or `needs_install`, respectively. Each check permits one setup action. Body `{id, host, config, socket, action, previous}`; returns 202 Accepted. |
| `GET /ssh/operations/{id}` | local | Read an operation. |
| `DELETE /ssh/operations/{id}` | local | Cancel an operation. |

Implementation: [api.rs](../crates/ev-server/src/api.rs),
[providers.rs](../crates/ev-server/src/providers.rs), and
[ssh.rs](../crates/ev-server/src/ssh.rs).

## Sessions

Read [Sessions](sessions.md) for the lifecycle. A pod session runs its core
tools in an isolated place, a pod; read [Remote machines and pods](remote.md).

| Route | Access | Purpose |
| --- | --- | --- |
| `GET /sessions` | client | List summaries; `ETag` with matching `If-None-Match` returns 304 Not Modified. |
| `POST /sessions` | client | Create `{id, cwd, general, project_id, env, provider, model, effort, permissions, parent}`. |
| `DELETE /sessions/{id}` | client | Permanently delete an archived session; an open session returns 409 `conflict`. A remaining child, a session linked to or working in the archived session's managed workspace (the Git checkout ev provisions from a Git input), or a session working in the archived session's volume (a server-owned directory holding the session's files; read [Volumes](volumes.md)) returns 400 `invalid`; delete dependents first. Deleting an absent session succeeds. |

`cwd` must name an existing absolute directory after `~` expansion; empty
uses the server's working directory. `permissions` selects permission mode
`ask` or `full-access`; omitted settings use provider defaults. A `general`
session gets a server-allocated private directory and accepts no `cwd` or
`parent`. A child (`parent`) accepts no `project_id`. Only Unix socket
callers can supply `env`; network callers get the server's environment.
Reusing `id` must match creation kind, directory, parent, and project
association or returns 409 `conflict`. An ordinary create cannot reuse the
ID of a session with a managed workspace, a volume, or a fork.

The following paths start with `/sessions/{id}`. Invalid session IDs return
400 `invalid`, and unknown sessions return 404 `not_found`, except for the
idempotent deletion route above.

| Route | Access | Purpose |
| --- | --- | --- |
| `GET /events?after=N` | client | Replay (send the events so far) and follow the live event stream; see [Session events](http-api.md#session-events). |
| `POST /claim` | client | Take control; the server ignores the body. |
| `POST /inputs` | ctl | Submit `{id, text, mode, review, attachments, voice, resume, implementation}`; `mode` is required: `steer` delivers input into a running turn; `queue` holds it until that turn ends. Either can start a turn when none runs. Other values return 400 `invalid`. Text has a 1 MiB ceiling, or 16 KiB with `voice` (human transcript `voice.human`: 8 KiB); `voice.request` requires 1 to 256 bytes. At most 8 attachments; invalid voice metadata returns 400 `invalid`. |
| `DELETE /inputs/{input}` | ctl | Withdraw a queued input; already delivered or withdrawn succeeds. |
| `POST /interrupt` | ctl | Cancel the running turn (one model turn from input to final reply). Requires `{turn}`; empty cancels whichever runs, otherwise a mismatch returns 409 `conflict`. |
| `PUT /approvals/{approval}` | ctl | Decide `{approved, reason}` for a pending tool call. |
| `PUT /questions/{question}` | ctl | Answer the questions the model asked with the `ask` tool: `{answers}`, one reply per question and an empty `reason`, or withdraw with empty `answers` and a nonblank `{reason}`; other combinations return 400 `invalid`. |
| `PATCH /settings` | ctl | Change `{provider, model, effort}` for later turns. |
| `PATCH /meta` | ctl | Change `{title, description, if_title}`. `title` holds at most 200 characters and `description` at most 16 KiB; longer values return 400 `invalid`. A non-null `if_title` must match the current title record `{text, client, time}` or the request returns 409 `conflict`. |
| `PUT /planning` | ctl | Turn [Plan mode](ev-view/planning.md) on or off with `{enabled}`. In Plan mode the model drafts an implementation plan for review before it works. Changing the mode requires an idle session: an active turn, queued input, unfinished or undelivered child delegation, goal in `working` or `auditing` status, or pending file save returns 409 `conflict`. |
| `PUT /goal` | ctl | Set a goal, an objective the model works toward until Jev, ev's judge, verifies it: `{id, objective, budget}`. `budget` counts turns, defaults to 8 when omitted or 0, and has a ceiling of 100. The trimmed objective must contain 1 byte to 16 KiB of UTF-8 text. Without a completion auditor (Jev, enabled by the Decisions role; see [Decisions in scripts](decide.md#enable-jev)), set and resume return 503 `unavailable`; the `goals` capability in `GET /info` reports whether one is configured. Plan mode must be off to set or resume a goal (409 `conflict`). |
| `PATCH /goal` | ctl | Edit `{objective, budget}`, or pause or resume with `{paused}`; one operation per request. Resume needs a completion auditor (503 `unavailable`) and Plan mode off (409 `conflict`). |
| `DELETE /goal` | ctl | Clear the goal. |
| `PUT /project` | ctl | Move the session to project `project_id`: `{request_id, expected_revision, project_id}`. `expected_revision` is the current project association revision; a stale value returns 409 `conflict`. |
| `POST /voice-events` | client | Record `{action, role, text}`; `action` is `start`, `end`, or `utterance`. An utterance needs role `user` or `assistant` and nonblank text; text has a 4 KiB ceiling. The server sets `by` to `X-Ev-Client`. |
| `POST /close` | ctl | Archive; optional `{keep_workspace, force, review}`. |
| `DELETE /archive/workspace` | client | Release the resources of a completed archive; returns 409 `conflict` until the session is archived and the archive completes. |
| `POST /fork` | client | Create `{id, seq}`: a fork, an independent continuation of this session (the origin) through the recorded message at nonzero sequence `seq`; returns the fork's info. Retrying with the same origin, `id`, and `seq` returns the existing fork. The target `id` must differ from the origin's (400 `invalid`) and must not name another creation request (409 `conflict`). It shares the origin's working directory, not an isolated copy of its files. Refuses an invalid boundary or a missing origin working directory with 400 `invalid`. A pod session's live files are in its pod, so forking one returns 409 `conflict` until its archive completes. A volume being copied or exported also returns 409 `conflict`; retry after the transfer finishes. |
| `POST /coordination` | client | Server-to-server supervision of delegated child sessions across machines. Servers use it to reserve a child under the shared active-child budget, check that budget, read a child's identity or parent-child link, check task acceptance and outcome, list a root session's descendants, or resume supervision of a child. Body ceiling 64 KiB; see [Subagents](subagents.md). |
| `POST /label` | client | Regenerate the session's summary label with the `background` role (see [Providers and settings](providers.md#connections-and-roles)); waits for that model call. |
| `GET /verdicts` | client | Read Jev's verdicts on the session's turns; see [Decisions in scripts](decide.md). |
| `GET /changes` | client | Read workspace changes made in the session. |

For `POST /inputs`, valid ordinary input with blank text, no attachments,
and no `voice` returns `{}` without action or a control check. Blank voice
input returns 400 `invalid`; implementation input validates separately.

An implementation input to `POST /inputs` hands off the saved plan from
[Plan mode](ev-view/planning.md) to work. It carries the `implementation`
object `{version, content, goal}`. Fields return 400 `invalid` unless:

- `mode` is `"steer"`, and `text` is exactly `Implement the saved plan.`.
- `version` is nonempty. The input has no review, voice, resume, or attachments.
- Plan content is nonblank, has no NUL bytes, and fits in 256 KiB, or 16 KiB
  when `goal` is `true`.

For a new handoff (not a retry of the same input `id`), prerequisites return
409 `conflict` unless:

- `goal` is `true`, [Plan mode](ev-view/planning.md) is on, and `version` and
  `content` match the presented, saved plan.
- No active turn, queued inputs, unfinished or undelivered child delegations,
  or active or paused goal remains.
- The session has native file access (files on the server, not in a pod),
  no pending save, and a completion auditor.

A new handoff to an archived session returns 410 `closed`, not 409 `conflict`.

Implementation: [sessions.rs](../crates/ev-server/src/sessions.rs),
[lifecycle.rs](../crates/ev-session/src/lifecycle.rs),
[planning.rs](../crates/ev-session/src/planning.rs), and
[event.rs](../crates/ev-protocol/src/event.rs).

## Session files and blobs

These paths also start with `/sessions/{id}`. File, directory, image, and
skill routes return 503 `unavailable` until a managed workspace or volume is
ready; blob routes skip that check. A blob is a stored image attachment.

For sessions with files on the server, not in a pod, `GET /file` and
`PUT /file` accept existing accessible paths: absolute paths, `..`, `.git`,
and symlinks. Relative paths use the session's working directory. Saves
update link targets, not links. These routes are not a sandbox. Files must
be regular UTF-8 text up to 1 MiB, with no NUL bytes or special permission bits.
For pod sessions, `GET /file` reads only the server's saved copy of the
files. While the session is open, `PUT /file` returns 409 `conflict` because
the live files reside in the pod.

Directory, image, and skill routes refuse absolute paths, `.`, `..`, empty
components, `.git`, and symlinks. An empty `path` on a directory route
selects the workspace or skill root. A skill is a directory with a
`SKILL.md` file that a session can load; read [Session tools](tools.md).

| Route | Access | Purpose |
| --- | --- | --- |
| `GET /file?path=` | client | Read text with `version` and optional `git_head`: the file's text at Git HEAD, empty when absent from HEAD. Unavailable baselines omit `git_head`. |
| `PUT /file` | ctl | Versioned save `{path, content, version}` to an existing file, including during an active turn. |
| `GET /files?path=` | client | List a directory's entries, at most 2,000, without Git status. |
| `GET /files/status?path=` | client | Git status of a directory's entries. |
| `GET /files/all` | client | Workspace paths, at most 50,000. |
| `GET /image?path=` | client | PNG, JPEG, GIF, or WebP bytes, at most 8 MiB. |
| `POST /blobs` | client | Store raw PNG, JPEG, or GIF bytes, each at most 16 MiB and 1 to 8192 px per side; exceeding 128 MiB per session returns 409 `conflict`. Returns a content hash `ref`. |
| `GET /blobs/{ref}` | client | Read stored bytes. |
| `GET /skill/file?skill=&path=` | client | Read text inside an installed skill, with the same content and baseline rules as `GET /file`. |
| `PUT /skill/file?skill=` | ctl | Versioned save `{path, content, version}` inside an installed skill. |
| `GET /skill/files?skill=&path=` | client | List a skill directory's entries, at most 2,000. |
| `GET /skill/files/status?skill=&path=` | client | Git status of a skill directory's entries. |
| `GET /skill/image?skill=&path=` | client | Read a skill image, with the same formats and 8 MiB ceiling as `GET /image`. |

Saves send the read's `version`; changes since return 409 `conflict`.
The server ignores `git_head` in saves. Skill routes resolve `path` in the
skill's directory; `skill` must name a location from the session's catalog.

Implementation: [ev-server/src/files.rs](../crates/ev-server/src/files.rs),
[ev-session/src/files.rs](../crates/ev-session/src/files.rs), and
[blobs.rs](../crates/ev-session/src/blobs.rs).

## Projects and memory

A project is an organizational label: a name and optional description,
with no repository or directory; read [Workspace](ev-view/workspace.md).
Read [Memory](memory.md) for facts at machine, project, and session levels.

| Route | Access | Purpose |
| --- | --- | --- |
| `GET /projects` | client | List projects. |
| `PUT /projects/{id}` | client | Save `{definition, previous}`; `previous` is required and may be `null`. |
| `DELETE /projects/{id}` | client | Remove `{previous}`; returns `{"removed": true}`. |
| `GET /memory/facts?session=` or `?level=&scope=` | client | `session=` returns session, associated project, and machine facts; `level=session\|project\|machine` selects one level. One form is required; `all=1` adds forgotten facts. |
| `POST /memory/facts` | client; ctl for session level | Add `{level, scope, text, tags, pinned, force}`. |
| `PATCH /memory/facts/{id}` | client; ctl for session level | Change `{text, tags, pinned, forgotten, level, scope, verify, reason, session}`. |
| `POST /memory/facts/{id}/revert` | client; ctl for session level | Return to version at `{to}`; `{session, reason}` as for a change. |
| `GET /memory/facts/{id}/history?session=` | client | Read versions of a fact. |
| `GET /memory/proposals` | client | Read open consolidation proposals, suggestions to forget facts or promote them to a broader scope; see [Memory](memory.md). |
| `PUT /memory/proposals/{id}/decision` | client; ctl for session changes | Accept or reject `{accept}`. |
| `GET /memory/digest` | client | Per-project count and checksum of fact versions. |
| `GET /memory/versions?project=` | client | Read every version of one project's facts. |
| `GET /memory/watch?after=N` | client | Stream changes; see [Other streams](http-api.md#other-streams). |

Memory routes return 404 `not_found` when off (`"memory": false` in settings
or `EV_MEMORY=off`). Session-level fact additions, changes, and reversions
check control, as do accepted proposals that change session facts: another
controller causes 409 `not_controller`.

Implementation: [stores.rs](../crates/ev-server/src/stores.rs).

## Peers

A peer is another session on the same server. These routes list peers,
read public records, and deliver mail without loading, taking control of, or
waking sessions. Listener authentication is the access boundary; routes do
not filter by caller. A task tree is a root session and all its descendants.
The model's peer tools check access first: reads or mail outside the
caller's tree follow the `approvals.sessions` setting; see
[Subagents](subagents.md#passive-peer-access).

| Route | Access | Purpose |
| --- | --- | --- |
| `GET /peers?after=&limit=` | client | Page of sessions; default `after=0`, `limit=10`, limit range 1 to 20. |
| `GET /peers/{id}?after=&limit=` | client | Page of public records: message text and tool-result excerpts without tool arguments or attachment bytes. Default `after=0`, `limit=10`, limit range 0 to 20. |
| `POST /peers/{id}/mail` | client | Deliver `{id, key, from, to, text, evidence}`; `to.session` must equal route `{id}`. |

Implementation: [peers.rs](../crates/ev-server/src/peers.rs).

## Volumes

Read [Volumes](volumes.md) for server-owned session directories, preparation,
and transfer behavior. A volume handle is the ID naming one such directory.

| Route | Access | Purpose |
| --- | --- | --- |
| `GET /volumes` | client | List volumes. |
| `GET /volumes/{handle}` | client | Describe a volume. |
| `GET /volumes/{handle}/archive` | client | Export `application/x-tar`; returns 409 `conflict` while a session uses it. |
| `PUT /volumes/{handle}` | client | Create from a tar body, at most 16 GiB; fails after 60 s idle. An existing live handle returns its volume without replacement. |
| `DELETE /volumes/{handle}` | client | Destroy a volume; returns 409 `conflict` if a session owns or works in it. |
| `POST /volumes/pull` | local | Copy `{machine, volume}` from another server; preparation stream. |
| `POST /volume-sessions` | client | Create `{id, project_id, inputs, settings, env, pod}`; 64 KiB body ceiling; preparation stream. |

An input is a named source copied into the session's working directory.
Each input needs a unique name of 1 to 64 ASCII letters, digits, dots,
underscores, or dashes, starting with a letter or digit. The server copies
it into a subdirectory with that name; the working directory remains the
outer workspace, even with one input. Network callers cannot use
`directory` inputs or repository inputs with absolute paths or `file://`
URLs; the server ignores their `env` and places pods only in listed pools.
Pull and volume-session creation respond with a preparation stream of
progress frames; see [Other streams](http-api.md#other-streams).

Implementation: [volumes.rs](../crates/ev-server/src/volumes.rs).

## Notifications and voice

Notifications flag session events such as approvals or Jev verdicts; read
[Panels](ev-view/panels.md#notifications). Voice is a spoken conversation
with one session; read [Composer](ev-view/composer.md#voice-and-sound).
[Dictation](ev-view/dictation.md) is separate computer-wide speech-to-text
in the viewer. Stream formats: [Other streams](http-api.md#other-streams).

| Route | Access | Purpose |
| --- | --- | --- |
| `GET /notifications/events` | client | Stream notifications. |
| `POST /notifications/read` | client | Mark `{ids, all}` read. |
| `POST /notifications/{id}/act` | client; ctl for session actions | Run `{state, action, key, claim}`; `claim` takes control of the target session first. |
| `GET /voice` | local | Read voice state. |
| `GET /voice/events` | local | Stream voice state and events. |
| `PATCH /voice` | local | Start or stop with `{active, machine, session}`, or mute with `{muted}`; one operation per request. |

A notification action names its `state`; a newer state returns
409 `conflict`. Choose a `key` of 32 lowercase hex characters per action
attempt and retain it for retries of that same action.

Implementation: [notifications.rs](../crates/ev-server/src/notifications.rs)
and [voice.rs](../crates/ev-server/src/voice.rs).

## MCP servers

Read [MCP servers](mcp.md) for Model Context Protocol (MCP) configuration and
trust. The optional `cwd` query selects a workspace; omitted or empty uses
the server's working directory.

| Route | Access | Purpose |
| --- | --- | --- |
| `GET /mcp-servers?cwd=` | client | Usable MCP servers; network callers see no fingerprints or detailed configuration failures. |
| `POST /mcp-servers/probe?cwd=` | local | List servers and connect to check health; cancellation starts after 20 s. |
| `GET /mcp-servers/{name}?cwd=` | local | Read one entry and definition. |
| `PUT /mcp-servers/{name}?cwd=` | local | Add or replace from `{server}` or the definition at `{file}`. |
| `PATCH /mcp-servers/{name}?cwd=` | local | Set `{enabled}`. |
| `DELETE /mcp-servers/{name}?cwd=` | local | Remove a server. |
| `PUT /mcp-servers/{name}/trust?cwd=` | local | Approve or reject `{fingerprint, approved}`. |

Implementation: [mcp.rs](../crates/ev-server/src/mcp.rs).
