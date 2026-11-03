# HTTP API routes

Every route of API 8, as [routes.rs](../crates/ev-server/src/routes.rs)
declares it. Read the [API overview](http-api.md) first for connecting,
errors, retries, and streams. Paths are relative to `/v1`. **local** routes
take only the Unix socket; **ctl** routes check session control. Braces list
JSON body fields, not all of them required.

## Server, providers, machines

| Route | Access | Purpose |
| --- | --- | --- |
| `GET /info` | any build | API version, build, name, defaults, `owner_domain`, `capabilities` (`goals`), providers, host report |
| `POST /shutdown` | local, any build | stop the server |
| `GET /models` | | provider and model catalog |
| `GET /providers/metrics?window=15m\|1h` | | provider call metrics; default `15m` |
| `GET /providers/settings` | | snapshot with `revision` |
| `PUT /providers/settings` | local | save `{revision, config}` |
| `PUT /providers/defaults` | | save `{revision, defaults}` |
| `PUT /providers/{id}/credentials` | local | set `{revision, source, key}` |
| `DELETE /providers/{id}/credentials` | local | log out `{revision}` |
| `GET /server/machine` | | executing machine report |
| `GET /machines?refresh=1` | local | tailnet machines |
| `GET /compute-pools?refresh=1` | local | compute pools from settings |
| `GET /activity?since=1h` | | session activity since an RFC 3339 time or duration; default 1h |
| `GET /ssh/aliases` | local | aliases from `~/.ssh/config` and `/etc/ssh/ssh_config` |
| `POST /ssh/operations` | local | start `{id, host, config, socket, action, previous}`; 202 |
| `GET`, `DELETE /ssh/operations/{id}` | local | read or cancel an operation |

## Sessions

| Route | Purpose |
| --- | --- |
| `GET /sessions` | list summaries; `ETag` with `If-None-Match` returns 304 |
| `POST /sessions` | create `{id, cwd, general, project_id, env, provider, model, effort, permissions, parent}` |
| `DELETE /sessions/{id}` | delete the session permanently |

For `POST /sessions`, `cwd` must be an existing absolute directory after `~`
expansion (empty: the server's cwd). `permissions` is `ask` or `full-access`;
omitted settings come from provider defaults. A `general` session takes no
`cwd` or `parent`; a child (`parent`) takes no `project_id`. `env` applies only
on the Unix socket; otherwise the session gets the server's environment. A
repeat must name the same directory, parent, project, and mode, or it is 409.

These routes start with `/sessions/{id}`. An invalid ID returns 400; an
unknown one 404.

| Route | Purpose |
| --- | --- |
| `GET /events?after=N&claim=1` | replay and follow; see [Session events](http-api.md#session-events) |
| `POST /claim` | take control; body ignored |
| `POST /inputs` | ctl; submit `{id, text, mode, review, attachments, voice, resume}`; `mode` is `steer` or `queue` |
| `DELETE /inputs/{input}` | ctl; withdraw a queued input |
| `POST /interrupt` | ctl; cancel the running turn; `{turn}` must match it when nonempty |
| `PUT /approvals/{approval}` | ctl; decide `{approved, reason}` |
| `PUT /questions/{question}` | ctl; answer `{answers, reason}`; no answers withdraws it |
| `PATCH /settings` | ctl; `{provider, model, effort}` for later turns |
| `PATCH /meta` | ctl; `{title, description, if_title}` |
| `PUT /planning` | ctl; `{enabled}` |
| `PUT /goal` | ctl; set `{id, objective, budget}` |
| `PATCH /goal` | ctl; edit `{objective, budget}`, or pause or resume `{paused}`, one per request |
| `DELETE /goal` | ctl; clear the goal |
| `PUT /project` | ctl; move `{request_id, expected_revision, project_id}` |
| `POST /voice-events` | record a voice event `{action, role, text, by}` |
| `POST /close` | ctl; archive; optional `{keep_workspace, force, review}` |
| `DELETE /archive/workspace` | confirm cleanup of an archive as archive decided |
| `POST /fork` | copy records up to `{seq}` into new session `{id}`; returns its info |
| `POST /side-question` | ask `{question}`; blocks until the model answers |
| `POST /coordination` | account-trusted typed tree coordination; passive identity/binding/task/members, validated reservation/status/resume; see [Subagents](subagents.md) |
| `POST /label` | regenerate the label; blocks on a background model call |
| `GET /verdicts`, `GET /changes` | background check verdicts; workspace changes made in the session |

Input with empty text and no attachments returns `{}` and does nothing when its
`id` and `mode` are valid and it has no `voice`; otherwise it returns 400.

## Session files and blobs

These routes also start with `/sessions/{id}` and first verify the session
workspace. Native `GET /file` and `PUT /file` accept existing server-accessible
paths, including absolute paths, `..`, `.git`, and symlinks. Relative paths use
the session cwd. Symlink saves update the resolved target, not the link. These
routes are not a workspace sandbox; they still require regular UTF-8 text with
no NUL bytes, at most 1 MB, and no special permission bits. Pod reads stay
confined to snapshot-relative paths; saves to open pods are refused.

Directory, image, and skill routes remain confined: absolute paths, `.`, `..`,
empty components, `.git`, and symlinks are refused. See
[files.rs](../crates/ev-server/src/files.rs).

| Route | Purpose |
| --- | --- |
| `GET /file?path=` | read text (at most 1 MB) with `version` and, in Git, `git_head` |
| `PUT /file` | ctl; versioned save `{path, content, version}` to an existing file, including during an active turn |
| `GET /files?path=&git=defer` | a directory's entries (at most 2000); `defer` skips Git status |
| `GET /files/status?path=` | Git status of a directory's entries |
| `GET /files/all` | workspace paths, at most 50,000 |
| `GET /image?path=` | PNG, JPEG, GIF, or WebP bytes, at most 8 MiB |
| `POST /blobs` | store raw PNG, JPEG, or GIF bytes (128 MiB per session); returns a content hash `ref` |
| `GET /blobs/{ref}` | read stored bytes |
| `/skill/file`, `/skill/image`, `/skill/files`, `/skill/files/status` | the same routes inside an installed skill |

A save sends back the `version` from the read; any change since returns 409.
`git_head` in a save body is ignored. Skill routes require `skill`, a location
from the session's skill catalog, and resolve `path` in its directory.

## Projects, memory, peers

| Route | Purpose |
| --- | --- |
| `GET /projects`, `GET /projects/{id}` | list or read work projects |
| `PUT /projects/{id}` | save `{definition, previous}`; `previous` is required and may be `null` |
| `DELETE /projects/{id}` | remove `{previous}`; returns `{"removed": true}` |
| `GET /memory/facts?session=` or `?level=&scope=` | facts for a session, or for level `project` or `machine`; one is required; `all=1` adds forgotten ones |
| `POST /memory/facts` | add `{level, scope, text, tags, pinned, force}` |
| `PATCH /memory/facts/{id}` | change `{text, tags, pinned, forgotten, level, scope, verify, reason, session}` |
| `POST /memory/facts/{id}/revert` | return to the version at `{to}`; `{session, reason}` as for a change |
| `GET /memory/facts/{id}/history?session=` | versions of a fact |
| `GET /memory/proposals` | open consolidation proposals |
| `PUT /memory/proposals/{id}/decision` | accept or reject `{accept}` |
| `GET /memory/digest`, `GET /memory/versions?project=` | project digests or versions |
| `GET /memory/watch?after=N` | stream; see [Other streams](http-api.md#other-streams) |
| `GET /peers`, `GET /peers/{id}` | page of sessions, or one's public record; `after`, `limit` (max 20, default 10) |
| `POST /peers/{id}/mail` | deliver `{id, key, from, to, text, evidence}`; `to.session` must equal `{id}` |

Memory routes return 404 when memory is off (`"memory": false` in settings or
`EV_MEMORY=off`). Peer routes never load, claim, or wake a session; task-tree
policy for peer tools is enforced by the native tools, not here.

## Volumes, notifications, voice, MCP

| Route | Access | Purpose |
| --- | --- | --- |
| `GET /volumes`, `GET /volumes/{handle}` | | list or describe volumes |
| `GET /volumes/{handle}/archive` | | export as `application/x-tar`; 409 while a session uses it |
| `PUT /volumes/{handle}` | | create from a tar body, at most 16 GiB, failing after 1 minute idle |
| `DELETE /volumes/{handle}` | | destroy a volume |
| `POST /volumes/pull` | local | copy `{machine, volume}` from another server; preparation stream |
| `POST /volume-sessions` | | create `{id, project_id, inputs, settings, env, pod}`; preparation stream |
| `GET /notifications` | | list notifications |
| `GET /notifications/events` | | stream |
| `POST /notifications/read` | | mark `{ids, all}` read |
| `PATCH /notifications/{id}` | | mark one `{read: true}` |
| `DELETE /notifications/{id}` | | dismiss one |
| `POST /notifications/{id}/act` | | run action `{state, action, key, claim}`; `claim` claims the target session first |
| `GET /voice`, `GET /voice/events` | local | voice state, stream |
| `PATCH /voice` | local | start or stop `{active, machine, session}`, or mute `{muted}`, one per request |
| `GET /mcp-servers?cwd=` | | usable MCP servers of a workspace |
| `POST /mcp-servers/probe?cwd=` | local | the same, with each server's health from connecting to it (20 s) |
| `GET /mcp-servers/{name}?cwd=` | local | one server's entry and definition |
| `PUT /mcp-servers/{name}?cwd=` | local | add or replace from `{server}`, or from the definition at `{file}` |
| `PATCH /mcp-servers/{name}?cwd=` | local | `{enabled}` |
| `DELETE /mcp-servers/{name}?cwd=` | local | remove |
| `PUT /mcp-servers/{name}/trust?cwd=` | local | approve or reject `{fingerprint, approved}` |

An action names the notification `state` it acts on; a newer state of the same
notification returns 409, since it may offer the same action for something
else. `key` is 32 lowercase hex characters, chosen per attempt.

New `POST /volume-sessions` requests require unique named input subdirectories;
`.` is reserved for replay and same-ID retries of historical root layouts.
The session cwd remains the outer workspace, even for a single named input.
See [raw volume preparation and transfer](volumes.md) for storage behavior,
resource bounds, and measured platform tradeoffs.

For network callers, `POST /volume-sessions` refuses `directory` inputs and
repository inputs given as an absolute path or `file://` URL, ignores `env`,
and places pods only in pools listed in settings. `GET /mcp-servers` hides
server fingerprints and reports any failure without its details. See
[volumes.rs](../crates/ev-server/src/volumes.rs),
[notifications.rs](../crates/ev-server/src/notifications.rs),
[voice.rs](../crates/ev-server/src/voice.rs), [mcp.rs](../crates/ev-server/src/mcp.rs).
