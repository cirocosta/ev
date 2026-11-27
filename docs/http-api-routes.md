# HTTP API routes

This page lists every route of the ev server's HTTP API, grouped by
resource. Read [HTTP API](http-api.md) first: it explains how to reach
the server, the `X-Ev-Client` header, the error format, and event
streams. To check that a server answers:

```sh
sock="${EV_STATE:-$HOME/.local/state/ev}/ev.sock"
curl --unix-socket "$sock" http://localhost/v1/info
```

The table of record is `table()` in
[routes.rs](../crates/ev-server/src/routes.rs). The first matching route
wins, and a request is matched and admitted before its body is read.

## How to read the tables

`{id}` and similar names are path parameters. The **Access** column uses
these values:

| Access | `X-Ev-Client` required | Listeners |
| --- | --- | --- |
| open | No | All |
| open, local | No | Unix socket only |
| client | Yes | All |
| local | Yes | Unix socket only |

A local route called over TCP or the tailnet answers `403` with
`perform this operation on the executing machine`. Local routes read or
change things that belong to the server's own machine and account:
provider credentials, SSH configuration, cluster listings, and Model
Context Protocol (MCP) server definitions.

Unless a row says otherwise, a route with a body takes a JSON object of at most
2 MiB and refuses unknown fields, and a route without a body ignores one. The
server runs at most 256 blocking handlers at once; more requests wait.

## Server

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/info` | open | API version (`api`), `build`, machine `name`, default settings, `capabilities`, `sessions_directory`, `owner_domain`, provider configuration, and a `host` report. [HTTP API](http-api.md) lists the fields. |
| `GET /v1/pairing` | local | Phone pairing target as `address` and optional `token`, or `null` without a network listener. Prefers the active tailnet address without a token; otherwise reports the TCP bind and includes its token only for a concrete non-loopback address. With `?override=true`, prefers the TCP bind and includes its active token so a caller can use a separately validated destination. The response is not cacheable. |
| `POST /v1/shutdown` | open, local | Stops the server. `ev stop` calls it. |
| `GET /v1/server/machine` | client | Health report of the server's machine. |
| `GET /v1/server/timing` | client | Duration histograms of journal syncs, contended lock waits and requests by route, each turn thread's time by regime, and subscriber counts (`fanout`), per loaded session with each of its subscribers and in total, since the server started. [Timing metrics](#timing-metrics) lists them. |
| `GET /v1/machines` | local | Servers found on the tailnet and over SSH. `?refresh=true` skips the cache. |
| `GET /v1/directories` | local | Names of the immediate folders at `?path=`, an absolute path or one under `~/`: `names` (at most 2,000, no symbolic links) and `truncated`. Two reads run at once; the next gets `503` with code `directory_busy` and may be sent again. |
| `GET /v1/compute-pools` | local | Configured compute pools, as `{"pools": [...]}`. `?refresh=true` skips the cache. |
| `GET /v1/activity` | client | Per-session activity since a time. `?since=` takes an RFC 3339 time or a duration such as `90m` (units `ms`, `s`, `m`, `h`); the default is one hour. |

### Timing metrics

`GET /v1/server/timing` reports the metrics below, since the server started. A
histogram is an object: `counts` holds one count per bucket, `upper_ns` the
exclusive upper edge of every bucket but the last, `count` their sum, and
`sum_ns` the sum of the durations. Its 24 buckets double from 1 us; the last
starts at 2^32 ns (about 4.3 s). The regime totals (`*_ns` counters) sit under
`turn`, and the subscriber counts under `fanout`. Both appear for the whole
server and in each row of `sessions`, which lists loaded sessions by `id`. A
session row counts the regime its turn thread is in up to the reading, so a long
model call or tool shows as it runs; the server-wide `turn` counts a regime when
it ends. Each session row also holds `worst_sync_ns` and lists its `subscribers`
by `id`, with a `passive` flag and their own `fanout`, where `removed` is 1 once
the session removed it. Clients ignore fields they do not know, and a missing
field reads as empty: a server that predates `worst_sync_ns` leaves it out.

`requests` is a list of `{"route", "time"}` objects, each `time` a histogram:
one per route that has served a request, in route table order, named by method
and the router's pattern, such as `GET /v1/sessions/{}`, never by the raw path.
The last, `other`, holds requests no route matched: an unknown path, a wrong
method, or a caller refused before routing. Each time starts when the server has
read the request head, before it reads the body, and ends when the handler's
response is ready. It measures the server's processing, so it leaves out what
measures the client and the network more: compression on the network listeners,
whether done before the head or as the body is sent, and any socket write or
backpressure. A stream, such as an event follow, counts once, when its handler
returns it. A request whose caller leaves before then is not counted.

| Metric | Kind | Unit | Meaning |
| --- | --- | --- | --- |
| `journal_sync` | histogram | ns | The duration of each journal sync. |
| `worst_sync_ns` | maximum | ns | A session's longest sync of its written records since it loaded. |
| `lock_wait` | histogram | ns | Time a thread blocked on a contended lock taken through the session crate's `lock` helper, including each session's own. |
| `requests` | histogram | ns | Time to answer each HTTP request, as a histogram per route: the server's processing time, from reading the request head to the handler's response being ready, before compression and any socket write. |
| `other_ns` | counter | ns | Turn-thread time outside the other regimes. |
| `model_ns` | counter | ns | Turn-thread time in provider calls (model turns, compaction, diagram repair) and the hosted Claude Code runtime's run. |
| `tools_ns` | counter | ns | Turn-thread time in tool calls, including a subagent wait inside one. |
| `human_ns` | counter | ns | Turn-thread time waiting for a person's approval or answer. |
| `journal_ns` | counter | ns | Turn-thread time writing and syncing journal records. |
| `lock_ns` | counter | ns | Turn-thread time blocked on a contended lock in the session code. |
| `dropped` | counter | count | Transient frames a full subscriber queue could not take. |
| `removed` | counter | count | Subscribers removed because their full queue could not take a record, a `live` frame, or a passive subscriber's text delta. |
| `reattached` | counter | count | Event streams that attached again to a loaded session after their subscription ended, within the same response. |

## Jira

See [Jira ticket browsing](jira.md) for the server-owned credential, response
shapes, and error codes. Both routes require `X-Ev-Client` and the usual
listener admission; they do not take a Jira credential from the client.

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/jira/mine` | client | Up to 50 assigned tickets, including recently resolved ones. Pass `next_cursor` as `?cursor=` to read the next page. |
| `GET /v1/jira/issues/{key}` | client | Ticket detail with Markdown description, parent, and up to 100 direct children. |

## Providers and models

See [Providers](providers.md) for what the settings mean.

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/models` | client | The provider catalog: providers, their models, and efforts. |
| `GET /v1/providers/metrics` | client | Provider request metrics. `?window=` is `15m` (default) or `1h`. |
| `GET /v1/providers/settings` | client | Provider settings with a `revision`. `can_manage` is true only on the Unix socket. |
| `PUT /v1/providers/settings` | local | Replaces the provider configuration. Body: `revision`, `config`. |
| `PUT /v1/providers/defaults` | client | Replaces the default role assignments. Body: `revision`, `defaults`. |
| `PUT /v1/providers/{name}/credentials` | local | Sets a provider's credential. Body: `revision`, `source`, `key`. |
| `DELETE /v1/providers/{name}/credentials` | local | Logs the provider out. Body: `revision`. |

The settings writes are compare-and-swap: send the `revision` that you
read, and a stale one answers `409`. A malformed body answers `400` with
`invalid provider settings request` and no detail, so that an error
never echoes a credential.

## Sessions

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/sessions` | client | All sessions, as one JSON array. Returns an `ETag`; `If-None-Match` answers `304`. |
| `POST /v1/sessions` | client | Creates a session, or returns the one that `id` already names. Answers the session entry. See below. |
| `GET /v1/sessions/{id}` | client | One session's entry of the list, with an `ETag`. Does not load the session. [HTTP API](http-api.md) lists the entry's fields. |
| `DELETE /v1/sessions/{id}` | client | Deletes an archived session. An open one answers `409` with `archive the session before deleting it`. A repeat succeeds. |
| `GET /v1/sessions/{id}/events` | client | NDJSON event stream. `after=N` is the cursor; `view=compact` opts into [smaller message records](http-api.md#event-streams). |
| `POST /v1/sessions/{id}/commands` | client | Runs one command. See [Session commands](http-api-commands.md). |
| `PUT /v1/sessions/{id}/archive` | client | Archives (closes) the session: its turn stops and it takes no more input. Optional body: `keep_workspace`, `force`, `review`, [`expected_turn`, `expected_incarnation`, and `stop_children`](http-api.md#conditional-archive). A repeat without a precondition succeeds if the archive decisions agree and cleanup completes. |
| `DELETE /v1/sessions/{id}/archive/workspace` | client | Confirms removal of an archived session's workspace, as the archive decided. |
| `POST /v1/sessions/{id}/forks` | client | Creates session `id` (body) as a fork of this one at record `seq` (body, at least 1). A repeat with the same body returns the fork. |
| `POST /v1/sessions/{id}/label` | client | Regenerates the generated title and summary with a model call. Can take minutes. |
| `GET /v1/sessions/{id}/verdicts` | client | Audit verdicts recorded for the session, as `{"verdicts": [...]}`. Does not load the session. |
| `GET /v1/sessions/{id}/changes` | client | Files the session changed, as `{"files": [...]}`. |
| `POST /v1/sessions/{id}/coordination` | client | Subagent coordination between a parent session and its children; used by servers, not meant for scripts. Body at most 64 KiB. |

### Archiving a session

Without `expected_turn`, archive can stop whichever turn is active. Send `""`
for no active turn, or the confirmed turn ID (a turn waiting for approval or an
answer is still active). A mismatch returns `409 archive_turn_mismatch`.

Send `expected_incarnation` with the nonempty `incarnation` from the selected
session entry to guard against ID reuse. A mismatch or a journal without an
incarnation yields `409 archive_incarnation_mismatch` before child preflight
or cascade work. An empty `expected_incarnation` yields `400`.
Clients that need this guarantee should not archive if the server lacks the
capability or the session entry lacks an incarnation. Omit the field for legacy
behavior. Neither precondition accepts `null` or can be bypassed with `force`.

If directly owned subagents block archive, the server returns `409` with
`code: "child_blockers"` and a `children` array of `{id, machine, status,
unverified}` objects. An empty `machine` means local. `unverified` marks a
child whose running state or terminal outcome could not be confirmed.

To stop children and archive, include `expected_turn` and a `stop_children`
object with `incarnation` from the parent session entry and `children` set to
an array of confirmed child ids. This is independent of `force`, which
controls workspace cleanup. The server checks the parent and the child list
before stopping anything. A confirmed child that already finished is left
alone. No new parent turn or delegation starts from confirmation through
close. The server waits for terminal outcomes and does not recurse into
another parent's children. If it cannot confirm the outcomes, it leaves the
parent unarchived, but stops already sent can still take effect.

For older session entries without `incarnation`, do not offer either
batch stop action. Stop each child through its immediate parent, then
archive without `stop_children`. The server rejects empty incarnations;
refreshing an older entry will not supply one.

After an archive error, refresh the session: only a closed session of the
selected incarnation confirms it. If it is open, check its turn and get a new
confirmation if needed; do not retry by dropping the precondition. Cleanup
errors after close add `reason: "archive_closed"`. When the conditional close
committed, retry the same request to finish cleanup: the server checks the
recorded `expected_turn` and workspace choice, even after a restart. A nonempty
value cannot match an already closed session without that receipt.

### Creating a session

`POST /v1/sessions` body fields, all optional except `id`:

| Field | Meaning |
| --- | --- |
| `id` | Client-chosen session id: 32 lowercase hexadecimal characters. |
| `cwd` | Working directory on the server. Defaults to the server's own. A leading `~` expands to the server account's home. |
| `provider`, `model`, `effort` | Override the server defaults. |
| `permissions` | `full-access`, `ask`, or `read-only`. |
| `general` | `true` for a session without a directory of its own; `cwd` and `parent` are then refused. |
| `project_id` | The work project to group the session under. |
| `env` | Environment as `NAME=value` strings. Honored only on the Unix socket; other callers get the server's environment. |
| `parent` | Links a child session to its parent: `session`, `machine`, `call`. |

**`permissions` defaults to `full-access`: the session runs commands and
changes files without asking. Pass `"permissions": "ask"` if the session
must ask first, or `"permissions": "read-only"` if it must change
nothing; see [Read-only sessions](tools.md#read-only-sessions).** No
command changes the mode after creation.

An existing `id` returns that session when `cwd` and `parent` match it,
and `409` with `session id belongs to a different creation request`
when they do not. The server does not compare `provider`, `model`,
`effort`, or `permissions`: the session keeps the settings it was
created with, and the answer shows them. One case is refused: a request
for `read-only` whose `id` names a session in another mode answers `409`
with `session id belongs to a session that is not read-only`, here and
on `POST /v1/volume-sessions`, so that a caller that asked for read-only
is never handed a session that can write. The opposite request is
answered: `full-access` or `ask` with the `id` of a `read-only` session
returns that session with `200`, still `read-only`. The caller gets less
than it asked for, which is safe; read `permissions` in the answer.

A `parent` with no `machine`, or with this server's own name, is a
session on this server, and the server checks the child against it: a
child of a `read-only` parent must be `read-only`, or the request
answers `400` with `a child of a read-only session must be read-only`.
A `parent` on another machine cannot be read here, so that request is
trusted: the server that holds the parent sends the mode, and any other
client that names such a parent chooses the child's mode itself.

`cwd` must be an existing absolute directory. Other refusals answer
`400`:
`permissions must be full-access, ask or read-only`,
`unknown provider "<name>"`,
`general sessions cannot specify cwd or parent`, and, for `project_id`
with `parent`, `a child inherits its project association`.

## Session files

These routes read and write the session's working directory. `path` is a
query parameter, relative to that directory. The skill variants take a
second query parameter, `skill`, the location of an installed skill, and
operate on that skill's directory instead.

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/sessions/{id}/file` | client | A text file's content and `version`, with optional `git_head`. Use `git_head=defer` for working text without Git. |
| `GET /v1/sessions/{id}/file/head` | client | The deferred Git baseline. Pass `path` and the earlier `head_version` as the `version` query parameter. |
| `PUT /v1/sessions/{id}/file` | client | Saves a text file. Body: `path`, `content`, `version`, `git_head`; at most 6 MiB plus 64 KiB. A `version` that is no longer current answers `409`. |
| `GET /v1/sessions/{id}/files` | client | One directory's entries (`name`, `directory`). At most 2000 entries; `truncated` says when more exist. |
| `GET /v1/sessions/{id}/files/status` | client | Git status of one directory's entries. |
| `GET /v1/sessions/{id}/files/all` | client | Every file path in the working directory, up to 50,000. |
| `GET /v1/sessions/{id}/image` | client | A PNG, JPEG, GIF, or WebP image file, at most 8 MiB, as raw bytes. |
| `POST /v1/sessions/{id}/blobs` | client | Uploads an image attachment for `input.submit`. The body is the raw bytes of a PNG, JPEG, or GIF image, at most 16 MiB and 8192 pixels on each side. The response has `ref` (the SHA-256 of the bytes), `mime`, `size`, `width`, and `height`. A session stores at most 128 MiB of attachments; past that the route answers `409`. |
| `GET /v1/sessions/{id}/blobs/{ref}` | client | The attachment's bytes. Immutable, so the response is cacheable for a year. |
| `GET /v1/sessions/{id}/skill/file` | client | As `file`, inside a skill. |
| `PUT /v1/sessions/{id}/skill/file` | client | As `file`, inside a skill. |
| `GET /v1/sessions/{id}/skill/files` | client | As `files`, inside a skill. |
| `GET /v1/sessions/{id}/skill/files/status` | client | As `files/status`, inside a skill. |
| `GET /v1/sessions/{id}/skill/image` | client | As `image`, inside a skill. |

If `GET /v1/info` advertises `file-head-defer-v1`, request
`GET /v1/sessions/{id}/file?path=note.txt&git_head=defer`, then
`GET /v1/sessions/{id}/file/head?path=note.txt&version={head_version}`.
Use the returned `head_version`, not the save `version`. It binds the working
version and resolved path, not the commit; the follow-up reads current HEAD.
`git_head: ""` means known empty, `null` means unavailable or stale, and `404`
means deleted. A mismatch or deletion runs no Git. Keep the working draft on
failure and apply a baseline only to the load generation that requested it.

## Session visual previews

`GET /v1/sessions/{id}/visual-preview` (client access) returns `image/png`
for a closed Mermaid or SVG fence in a recorded `message`. Supply `seq`
(the message sequence) and exactly one of:

- `block`: the one-based ordinal among closed visual fences, as counted by
  [validation](diagrams.md#validation). Ordinary and unclosed fences do not
  count; closed fences with invalid visual content do.
- `offset`: the zero-based UTF-8 byte offset of the opening fence marker in
  the recorded message text. A client that does not display every fence
  can use this selector without trying to reconstruct the server's ordinal.

A repair's replacement has its own sequence; address its shared ordinal
as `seq=<replacement_seq>&block=1`. The original keeps its original fence.
`size=feed` (default) fits a 512-pixel square and `size=detail` fits a
1,024-pixel square, preserving aspect ratio and respecting SVG pixel limits.
`theme=dark` (default) or `theme=light` sets the Mermaid palette; SVG keeps
its source colors. Successful responses are `no-store`; the server caches
by source and rendition after checking access. Unknown messages or fences
return `404` and undrawable visuals return `422`. A full preview queue
returns `503` with code `visual_preview_busy`; the client may offer a retry.
A dormant session also returns `503` with code
`visual_preview_dormant`: clients should show source. This route never
loads or recovers a dormant journal just to draw a preview.

## GitHub Mermaid previews

`POST /v1/mermaid-preview` (client access) renders raw, unfenced UTF-8
Mermaid text of at most 16,384 bytes. Send `X-Ev-Client` and use standard
server authentication. `Content-Type: text/plain; charset=utf-8` is recommended
but not required. No session, GitHub credentials, or repository is needed.
Servers advertise `github-mermaid-previews-v1` in `/v1/info`.

Use `size=feed` (512 px longest side) or `size=detail` (1024 px), and
`theme=dark` or `theme=light`. Omitted or empty options default to `feed`
and `dark`. Success returns `200`, `Content-Type: image/png`, and
`Cache-Control: no-store`. Rendering uses only ev's supported Mermaid
syntax and makes no outbound requests.

Beyond standard admission errors, the JSON error envelope returns `400 invalid`
for invalid UTF-8, invalid options, or an unreadable body; `413 invalid` for
oversize bodies; `408 invalid` on body-read timeout (30 seconds);
`422 invalid_visual` for empty, malformed, unsupported, or undrawable diagrams;
and `503 visual_preview_busy` when the shared preview queue is full. This route
shares the journal preview worker and in-memory cache.

## Git review

| Method and path | Access | Purpose |
| --- | --- | --- |
| `POST /v1/git/review` | client | Reads a Git worktree on this server. Body contains an absolute `root` and a tagged `operation`. |

The `checkouts` operation suggests directories with Git markers at the
requested directory and among its direct children. It reports whether the
list reached its scan limit. Discovery resolves a candidate to its canonical
worktree and returns the refs and their commit IDs. Review operations read
history, commit metadata, changed files and one file patch at a time. Use
the discovered root and full commit IDs for subsequent reads. The endpoint
reads committed Git objects without fetching or changing repository state.

## Terminals

A terminal is a shell that the server runs in a session's working
directory. See [Terminal tab](ev-view/terminal.md).

| Method and path | Access | Purpose |
| --- | --- | --- |
| `POST /v1/terminals` | client | Starts a terminal. Body: `id`, `session`, `size` (`cols`, `rows`). Optional query `appearance`: `light` or `dark`. A closed session answers `410`. |
| `GET /v1/terminals` | client | Live terminals, as `{"terminals": [...]}`. |
| `GET /v1/terminals/{id}` | client | One terminal: `id`, `session`, `cwd`, `exited`. |
| `GET /v1/terminals/{id}/attach` | client | Upgrades the connection to a WebSocket that carries the terminal's input and output. Requires an HTTP/1.1 upgrade. Optional query `appearance`: `light` or `dark`. |
| `DELETE /v1/terminals/{id}` | client | Closes the terminal and ends its shell. |

The `appearance` query selects the terminal's default colors and ANSI
palette. Any value other than `light`, or no value, means `dark`. On
create, it sets the colors before the shell starts. A repeated create
with the same `id` returns the existing terminal and ignores the query:
the appearance is not part of the terminal's identity. On attach, the
new controller's appearance replaces the current one. The upgrade
response carries `x-ev-terminal-appearance: 1`. Only after that header
may the attachment send the appearance input, which changes the colors
of a running terminal. A server without the header does not decode that
input and ends the attachment, so a client that does not see the header
must not send it. An appearance input from an attachment that no longer
controls the terminal is ignored. A change sends only a new palette to
the viewer; the rows are not sent again.

The server holds at most 32 terminals and 128 attachments at once; past
either limit it answers `409`. Terminals do not survive a server restart.
The binary frame format is defined in
[terminal.rs](../crates/ev-protocol/src/terminal.rs).

## Work projects

A work project groups sessions. It is a label, independent of any
directory or repository.

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/projects` | client | The project catalog. |
| `PUT /v1/projects/{id}` | client | Creates or updates a project. Body: `definition` (`id`, `name`, optional `description`, `archived`) and `previous`, the definition that you read, or `null` to create. |
| `DELETE /v1/projects/{id}` | client | Removes a project. Body: `previous`. |

`previous` makes both writes compare-and-swap. The `id` in the body must
match the path.

## Memory

Memory holds durable facts at three levels: `session`, `project`, and
`machine`. See [Memory](memory.md). Every route in this table answers
`404` with `memory is off on this server` when memory is disabled.

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/memory/facts` | client | Facts. Give `?session=ID` for everything a session sees, or `?level=project` or `machine` with `?scope=`. `?all=1` includes forgotten facts. |
| `POST /v1/memory/facts` | client | Adds a fact. Body: `level`, `scope`, `text`, `tags`, `pinned`, `force`. |
| `PATCH /v1/memory/facts/{id}` | client | Edits, moves, or forgets a fact. Body: any of `text`, `tags`, `pinned`, `forgotten`, `level`, `scope`, `verify`, `reason`, `session`. |
| `POST /v1/memory/facts/{id}/revert` | client | Returns a fact to its version at time `to`. Body: `to`, `session`, `reason`. |
| `GET /v1/memory/facts/{id}/history` | client | The fact's versions. `?session=ID` adds the versions that the session keeps. |
| `GET /v1/memory/proposals` | client | Open proposals to forget or promote a fact. |
| `PUT /v1/memory/proposals/{id}/decision` | client | Accepts or rejects a proposal. Body: `accept`. The same decision again returns the recorded one; the opposite answers `409`. Accepting also answers `409`, and changes nothing, when the fact's text changed after the proposal or when the fact to forget is now pinned. |
| `GET /v1/memory/digest` | client | Per-project digests. |
| `GET /v1/memory/versions` | client | Versions of one project's facts. `?project=`. |
| `GET /v1/memory/watch` | client | NDJSON stream of fact versions after `?after=N`, then live changes. |

## Peers

Peer routes let sessions find and message each other. They read
committed logs without loading or waking a session.

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/peers` | client | A page of sessions as peers. `?after=`, `?limit=` (1 to 20, default 10). |
| `GET /v1/peers/{id}` | client | A page of one session's records. `?after=`, `?limit=` (0 to 20, default 10). |
| `POST /v1/peers/{id}/mail` | client | Delivers mail to session `id`. Body: `id`, `key`, `from`, `to`, `text`, `evidence`. `to.session` must equal the path. |

## Volumes

A volume is a server-owned session directory. Its handle is 32 or 64 lowercase
hexadecimal characters. See [Volumes](volumes.md).

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/volumes` | client | All volumes, as `{"volumes": [...]}`. |
| `GET /v1/volumes/{handle}` | client | One volume. |
| `PUT /v1/volumes/{handle}` | client | Creates the volume from a tar stream in the request body. At most 16 GiB; fails if no bytes arrive for one minute. Uploading a handle that already exists returns it. |
| `DELETE /v1/volumes/{handle}` | client | Removes the volume. |
| `GET /v1/volumes/{handle}/archive` | client | The volume as a tar stream (`application/x-tar`). A failure after the first byte aborts the response. |
| `POST /v1/volumes/pull` | local | Copies a volume from another machine's server. Body: `machine`, `volume`. Streams progress; the limit is one hour. |
| `POST /v1/volume-sessions` | client | Creates a session whose directory is composed from inputs. Body: `id`, `project_id`, `inputs`, `settings`, `env`, `pod`; at most 64 KiB. Streams progress; the limit is 20 minutes. |

Omit `branch` to use the remote default. Preparation records the resolved
branch and commit. An input that supplies `commit` must name a branch.

An input `{"name":"issue-42","github_issue":"https://github.com/OWNER/REPO/issues/42"}` writes `issue-42/issue.json`.
Use one named input per issue and a separate Git input for a checkout. See `github-issue-input-v1` in `GET /v1/info`.

Over the network, `POST /v1/volume-sessions` ignores `env` and returns `403`
for local file inputs (`directory`, absolute `repository`, or `file://`).
The final NDJSON frame reports the outcome for both streaming routes.
At most 64 such jobs and volume transfers run at once.

## GitHub

These routes act with the server's GitHub credential on the
repositories that `$EV_HOME/github.json` lists; see [GitHub](github.md).
Without that file they answer `503`; for an unlisted repository, `403`.

| Route | Access | Does |
| --- | --- | --- |
| `GET /v1/github` | client | The account and the configured repositories. |
| `GET /v1/github/repos/{owner}/{name}` | client | The account's permission in the repository and separate `open_issues` and `open_pulls` totals when GitHub provides them. A draft pull request counts as open. An unknown total is null. With capability `github-repository-views-v1`, use `view=viewer` for account and branch metadata or `view=counts` for totals alone. |
| `GET /v1/github/repos/{owner}/{name}/issues` | client | A page of issues. Query: `state` (`open`, `closed`, `all`), `page`. |
| `GET /v1/github/repos/{owner}/{name}/issues/{n}` | client | An issue with its comments and the actions the account may take. |
| `GET /v1/github/repos/{owner}/{name}/pulls` | client | A page of pull requests; the same query. Open pulls also support the opt-in [warm list](http-api.md#warm-github-pull-requests). |
| `GET /v1/github/repos/{owner}/{name}/pulls/{n}` | client | A pull request with comments, reviews, and inline threads. |
| `GET /v1/github/repos/{owner}/{name}/pulls/{n}/files` | client | Changed files with bounded patches and diff revisions. Query: `page`. |
| `GET /v1/github/repos/{owner}/{name}/pulls/{n}/checks` | client | Check runs and statuses of the head, with their coverage. |
| `GET /v1/github/repos/{owner}/{name}/jobs/{job}` | client | An Actions job: attempt, steps, annotations. |
| `GET /v1/github/repos/{owner}/{name}/jobs/{job}/log` | client | A segment of the job's log. Query: `offset`, `limit`. |
| `GET /v1/github/repos/{owner}/{name}/runs/{run}/jobs` | client | The jobs of one attempt. Query: `attempt`. |
| `POST /v1/github/repos/{owner}/{name}/operations` | client | Sends a write, or observes the one sent under its `id`; at most 256 KiB. |
| `POST /v1/github/repos/{owner}/{name}/images` | client | Uploads a PNG, JPEG or GIF as raw bytes and returns its GitHub asset URL. Requires GitHub.com and repository write access. At most 10 MiB. |
| `GET /v1/github/operations/{id}` | client | A write's status; an unknown one is looked for again. |

## Notifications and voice

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/notifications/events` | client | NDJSON stream: a `snapshot` of current notifications, then changes. |
| `POST /v1/notifications/read` | client | Marks notifications read. Body: `ids` and `all`. |
| `POST /v1/notifications/{id}/act` | client | Runs one of a notification's actions. Body: `state` and `action` as the notification shows them, a client-chosen `key` (32 lowercase hex), and optional `claim`. |
| `GET /v1/voice` | local | The voice service's state. |
| `PATCH /v1/voice` | local | Starts, stops, mutes, or unmutes voice. Body: exactly one of `active` or `muted` (booleans), plus optional `machine` and `session`. |
| `GET /v1/voice/events` | local | NDJSON stream: a `state` frame, then changes. |

The `key` of `act` makes a retry safe: the same key for the same action
succeeds without running it twice, and the same key for another action
answers `409`. If the notification's `state` changed since you read it,
the server answers `409` with
`the notification changed; act on its current state`.

## MCP servers

These routes manage MCP server definitions; see [MCP servers](mcp.md).
Each takes an optional `?cwd=` that names the workspace whose
configuration to use; the default is the server's working directory.

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/mcp-servers` | client | Usable servers. A network caller sees no fingerprints and no error detail. |
| `POST /v1/mcp-servers/probe` | local | The same list plus `health`, from connecting to each server, within 20 seconds. |
| `GET /v1/mcp-servers/{name}` | local | One server's entry and definition. |
| `PUT /v1/mcp-servers/{name}` | local | Adds a server. The body is its definition. |
| `PATCH /v1/mcp-servers/{name}` | local | Enables or disables it. Body: `enabled`. |
| `DELETE /v1/mcp-servers/{name}` | local | Removes it. |
| `PUT /v1/mcp-servers/{name}/trust` | local | Approves or rejects a project server's exact definition. Body: `fingerprint`, `approved`. |

## SSH

These routes set up servers on machines reached over SSH; see
[Remote work](remote.md).

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/ssh/aliases` | local | Host aliases from `~/.ssh/config` and `/etc/ssh/ssh_config`. |
| `POST /v1/ssh/operations` | local | Begins an operation and answers `202`. Body: `id`, `host`, `config`, `socket`, `action`, `previous`. An `id` reused for another request answers `409`. |
| `GET /v1/ssh/operations/{id}` | local | The operation's current state. |
| `DELETE /v1/ssh/operations/{id}` | local | Cancels the operation. |

## Other NDJSON streams

Three other NDJSON streams send a first frame, then changes, with a `ping`
every 15 seconds and the same initial jitter as [session events](http-api.md#event-streams):

| Route | First frames | Cursor |
| --- | --- | --- |
| `GET /v1/notifications/events` | One `snapshot` with `version` and `notifications` | None |
| `GET /v1/memory/watch?after=N` | The versions after `N`, then `{"type":"ready"}`. On replay failure, the JSON string `"memory_replay_failed"` follows any successfully replayed versions and ends the stream without `ready`. Older clients see the stream end as a disconnect. | `after` |
| `GET /v1/voice/events` | One `state` with `state` | None |

After its snapshot, the notification stream sends `upsert` and `remove`
frames. Each frame's `version` is higher than the one before, but the
numbers can skip, so compare versions rather than count them.

## Related

- [HTTP API](http-api.md)
- [Session commands](http-api-commands.md)
- [GitHub](github.md)
- The official client, which calls each of these routes:
  [ev-client](../crates/ev-client/src/lib.rs)
