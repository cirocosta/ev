# HTTP API routes

The [HTTP API guide](http-api.md) shows how to connect and run a session. The server's ordered [dispatch table](../crates/ev-server/src/routes.rs) is the source of truth: the first matching route wins, and admission precedes reading the body.

## How to read the tables
`{id}` and similar names are path parameters.

| Access | `X-Ev-Client` required | Listeners |
| --- | --- | --- |
| open | No | All |
| open, local | No | Unix socket only |
| client | Yes | All |
| local | Yes | Unix socket only |

A local route called over TCP or the tailnet returns `403` with `perform this operation on the executing machine`. Unless stated otherwise, a body is a JSON
object of at most 2 MiB with no unknown fields; a route without a body ignores one. The server runs at most 256 blocking handlers at once.

## Server
| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/info` | open | API version (`api`), `build`, machine `name`, default settings, `capabilities`, `sessions_directory`, `owner_domain`, provider configuration, and a `host` report. [Server info](http-api.md#server-info) lists the fields. |
| `GET /v1/pairing` | local | Phone pairing target as `address` and optional `token`, or `null` without a network listener. Prefers the active tailnet address without a token; otherwise reports the TCP bind and includes its token only for a concrete non-loopback address. With `?override=true`, prefers the TCP bind and includes its active token so a caller can use a separately validated destination. The response is not cacheable. |
| `POST /v1/shutdown` | open, local | Stops the server. `ev stop` calls it. |
| `GET /v1/server/machine` | client | Health report of the server's machine. |
| `GET /v1/server/timing` | client | Duration histograms of journal syncs, contended lock waits and requests by route, each turn thread's time by regime, and subscriber counts (`fanout`), per loaded session with each of its subscribers and in total, since the server started. [Timing metrics](http-api.md#inspect-server-timings) lists them. |
| `GET /v1/machines` | local | Servers found on the tailnet and over SSH. `?refresh=true` skips the cache. |
| `GET /v1/directories` | local | Names of the immediate folders at `?path=`, an absolute path or one under `~/`: `names` (at most 2,000, no symbolic links) and `truncated`. Two reads run at once; the next gets `503` with code `directory_busy` and may be sent again. |
| `GET /v1/compute-pools` | local | Configured compute pools, as `{"pools": [...]}`. `?refresh=true` skips the cache. |
| `GET /v1/activity` | client | Per-session activity since a time. `?since=` takes an RFC 3339 time or a duration such as `90m` (units `ms`, `s`, `m`, `h`); the default is one hour. |

## Jira
See [Jira route implementation](../crates/ev-server/src/jira.rs) for response shapes and errors. Both routes use the server's credential, not a caller's.

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/jira/mine` | client | Up to 50 assigned tickets, including recently resolved ones. Pass `next_cursor` as `?cursor=` to read the next page. |
| `GET /v1/jira/issues/{key}` | client | Ticket detail with Markdown description, parent, and up to 100 direct children. |

## Providers and models
See the [provider configuration source](../crates/ev-server/src/providers.rs) for what the settings mean.

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/models` | client | The provider catalog: providers, their models, and efforts. |
| `GET /v1/providers/metrics` | client | Provider request metrics. `?window=` is `15m` (default) or `1h`. |
| `GET /v1/providers/settings` | client | Provider settings with a `revision`. `can_manage` is true only on the Unix socket. |
| `PUT /v1/providers/settings` | local | Replaces the provider configuration. Body: `revision`, `config`. |
| `PUT /v1/providers/defaults` | client | Replaces the default role assignments. Body: `revision`, `defaults`. |
| `PUT /v1/providers/{name}/credentials` | local | Sets a provider's credential. Body: `revision`, `source`, `key`. |
| `DELETE /v1/providers/{name}/credentials` | local | Logs the provider out. Body: `revision`. |

Settings writes compare `revision` (`409` if stale); malformed bodies return `400 invalid provider settings request` without echoing credentials.

## Sessions
| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/sessions` | client | One session array with an `ETag`. Optional `status`, `top_level` and `last` (1–64) hints can reduce the response. Reapply filters and the limit on the client. |
| `GET /v1/session-page` | client | A bounded [page of session entries](#page-sessions), with an opaque continuation cursor. |
| `POST /v1/sessions` | client | Creates a session, or returns the one that `id` already names. Answers the session entry. See below. |
| `PUT /v1/assistant` | client | The server's [Default assistant](#assistant), created on first use. Send `{}`. Answers the session entry. |
| `GET /v1/assistants` | client | Read the [named assistant catalog](#named-assistants). Does not open or roll a chapter. |
| `POST /v1/assistants` | client | Create a named assistant configuration without opening a chapter. |
| `PUT /v1/assistants/{id}/open` | client | Open the named assistant's current chapter, creating or rolling it when needed. Answers the session entry. |
| `PUT /v1/assistants/{id}/name` | client | Rename the named assistant at the supplied revision. Answers the saved configuration. |
| `PUT /v1/assistants/{id}/instructions` | client | Replace the named assistant's instructions at the supplied revision. Answers the saved configuration. |
| `GET /v1/sessions/{id}` | client | One session's entry of the list, with an `ETag`. Does not load the session. See [the session entry](http-api.md#the-session-entry). |
| `DELETE /v1/sessions/{id}` | client | Deletes an archived session. An open one answers `409` with `archive the session before deleting it`. A repeat succeeds. |
| `GET /v1/sessions/{id}/incarnations/{incarnation}/linked-status` | client | [Sample loaded local child workers](#linked-session-status), without loading or reading journals. |
| `GET /v1/sessions/{id}/events` | client | NDJSON event stream. `after=N` is the cursor; `view=compact` opts into [smaller message records](http-api.md#event-streams). |
| `POST /v1/sessions/{id}/commands` | client | Runs one [session command](#session-commands). For question cards and typed actions, see the separate [async question routes](#nonblocking-session-questions). |
| `GET /v1/sessions/{id}/inputs/{input}` | client | [Admission and resolution status](#recover-input) for one input, without its text. |
| `GET /v1/sessions/{id}/questions` | client | List [async question cards](#read-the-card) in posting order. |
| `GET /v1/sessions/{id}/questions/{question}` | client | Read one [async question card](#read-the-card). |
| `POST /v1/sessions/{id}/questions/{question}/{action}` | client | [Reply, resume, or close](#mutate-once) a card; body at most 128 KiB. |
| `PUT /v1/sessions/{id}/archive` | client | Archives (closes) the session: its turn stops and it takes no more input. Optional body: `keep_workspace`, `force`, `review`, [`expected_turn`, `expected_incarnation`, and `stop_children`](#archiving-a-session). A repeat without a precondition succeeds if the archive decisions agree and cleanup completes. |
| `DELETE /v1/sessions/{id}/archive/workspace` | client | Confirms removal of an archived session's workspace, as the archive decided. |
| `POST /v1/sessions/{id}/forks` | client | Forks this session at `seq` (at least 1) into `id`. Set `expected_incarnation` to guard the [source session](#fork-a-session). |
| `POST /v1/sessions/{id}/label` | client | Regenerates the generated title and summary with a model call. Can take minutes. |
| `PUT /v1/sessions/{id}/labels` | client | Replaces [organizational labels](#session-labels) without waking the session. |
| `GET /v1/sessions/{id}/verdicts` | client | Audit verdicts recorded for the session, as `{"verdicts": [...]}`. Does not load the session. |
| `GET /v1/sessions/{id}/changes` | client | Files the session changed, in first-edit order, as `{"files": [...]}`. The default includes a `net` diff when available. With `?view=summary`, rows omit `net` and include `net_available`. When true, `added` and `removed` give the net line counts, including zero for a reverted edit. Older servers may return the full rows. |
| `GET /v1/sessions/{id}/changes/file?path=PATH` | client | Observers can read an absolute recorded path or one relative to the session’s working directory. Returns one full change row in `{"files":[...]}`, or `{"files":[]}` for an unrecorded path. Equivalent recorded spellings such as `dir/file` and `dir/./file` fold into one row in journal order. An empty or missing path returns 400. |
| `POST /v1/sessions/{id}/coordination` | client | Subagent coordination between a parent session and its children; used by servers, not meant for scripts. Body at most 64 KiB. |

### Archiving a session
`expected_turn: ""` requires idle; a turn ID includes approval/question waits. Omit it to allow stopping whichever turn is active. Mismatch: `409 archive_turn_mismatch`. Bind `expected_incarnation` to the displayed session: empty is `400`; mismatch or a journal without one is `409 archive_incarnation_mismatch` before any child work. Neither guard allows `null` or can be bypassed by `force`.

`409 child_blockers` lists direct children as `{id,machine,status,unverified}` (empty machine is local; `unverified` means state/outcome is unconfirmed). Send `expected_turn` and `stop_children: {incarnation,children}` with confirmed IDs to stop them and archive. The server validates before stopping, fences new parent work until close, skips finished children, and does not recurse. If outcomes are uncertain, the parent stays open but stops sent may still take effect. Without incarnation, stop children individually. `force` controls workspace cleanup, not child stops.

After an error, refresh: only closure of the selected incarnation confirms archive; some cleanup errors report `reason: "archive_closed"`, but absence is not proof of an open session. If still open, recheck the turn and reconfirm; never drop guards. For retry after restart, use the original incarnation, turn and workspace choice recorded by the durable close receipt. An idle retry may recover a failed close in the still-loaded session; it does not rewrite the originally confirmed turn in that receipt.

### Assistant
Each server has a standing Default assistant. `PUT /v1/assistant` returns its open session, whose entry has `assistant: {chapter, previous, title}`; check the `assistant-v1` capability first. Closing or archiving that session answers `409` with reason `assistant`.

A journal has a size limit, so the conversation is kept in chapters. When an idle chapter passes 48 MiB, the next request creates chapter N+1 with the same settings and directory, closes the one before, and names it in `previous`. While an `ask_async` card waits for an answer, the chapter goes on up to 56 MiB, as closing it closes the card. `title` is the name a person gave the assistant in an earlier chapter. Closed chapters stay readable. Ask again when a client opens the assistant, or when the session it shows closes, and use the ID in the answer. Do not ask while a person reads the last answer: the next chapter starts empty.

### Named assistants

Check the `named-assistants-v1` capability before using these routes. `GET /v1/assistants` returns `[{config, current}]`. `current` is the latest open chapter's session entry, or `null`. A supported catalog can be empty. An assistant whose stored files cannot be read is left out, and the server logs why. The legacy session array, hints, and pages do not include named chapters. Show and follow a known named chapter through the ordinary by-ID routes.

Create with `{id, name, project, instructions}`. Choose a 32-character lowercase hexadecimal `id` once. Retry the exact same request with that ID after a lost reply; the server returns the current config without undoing later edits. `project` is optional; if set, it must be an existing absolute directory on the server. The server pins that directory at creation and refuses to use it if it disappears or is replaced. This is a normal working directory, not a sandbox.

Configurations contain `{id, name, project, instructions, revision}`. Use the catalog name for display even if an older chapter still has its original title. Rename with `{revision, name}` or save with `{revision, instructions}`. The revision covers both fields and the project binding; a stale save returns `409` with reason `assistant_revision_mismatch`. Reload the current configuration without discarding the local draft. Names are 1 to 128 UTF-8 bytes after trimming, with no control characters; instructions are at most 64 KiB of UTF-8.

A named chapter has `assistant.owner` set to its stable assistant ID. Legacy Default headers omit `owner`. Keep the chapter's session ID and incarnation for following and submitting input. After rollover, open the same assistant ID, not `/v1/assistant`. Named assistants cannot run schedules or use standing-assistant authority. Instructions saved during a running turn take effect on its next turn; the journal's `prompt` record identifies the captured sources.

### Creating a session
`POST /v1/sessions` returns `200` with the [session entry](http-api.md#the-session-entry) after the first journal record is durable. It does not send a prompt or start a turn. Only `id` is required.

| Field | Meaning |
| --- | --- |
| `id` | Client-chosen session ID: 32 lowercase hexadecimal characters. |
| `cwd` | Existing absolute directory on the server, or a path under `~/`. Omit or leave empty for the server's working directory. |
| `general` | Allocate a persistent private directory without a selected working directory. If true, leave `cwd` blank and omit `parent`. |
| `labels` | Optional array of [organizational labels](#session-labels), stored at creation. Omission snapshots a local parent's labels if there is one. `[]` overrides inheritance. |
| `provider`, `model`, `effort` | Override the server defaults. |
| `permissions` | `full-access` (default), `ask`, or `read-only`. Cannot change after creation. |
| `env` | Array of `NAME=value` strings. Only honored on the Unix socket; otherwise the server supplies its own environment. |
| `parent` | Child's parent: `session`, `machine`, and `call`. |

Retry with the same ID and creation identity (directory or General, parent, and original label selection). A matching retry returns the current session entry without changing settings; a different identity yields `409`. If provider settings cannot be resolved, any nonempty `provider`, `model`, or `effort` in the retry must match the creation journal record, not the current settings, or the server returns `409`.

On both create routes, asking for read-only yields `409` if that ID is already writable. The reverse returns the existing read-only session. Always read the returned permission.

For a parent on this server, a child of a read-only session must also be read-only (`400` otherwise). For a parent on another server, the caller supplies the child's mode; the serving machine cannot read that parent. An invalid working directory, permissions, or provider, and General with a directory or parent are `400`.

Work projects are retired: a create request on either route that still has `project_id` is `400`. Organize sessions with `labels`.

## Schedules

A schedule is a timer, which runs once, or a ticker, which runs at an interval. Schedules run on the owner server in one session, not on a client connection.

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/schedules` | client | List stored schedules in ID order. Response: `{schedules, next_after}`, with rows [described below](#schedule-status-and-limits). Without `session`, return up to 64 rows per page and omit `history`. Pass `after=<next_after>` for the next page; null means no further page. With `session=<id>`, return all matching rows after `after`, with `history` and a null `next_after`. An [assistant](#assistant) chapter matches all its chapters. Listing does not create storage or advance cursors. |
| `GET /v1/schedules/{id}` | client | Read `{id, kind, state, instruction, session, expires, interval, bound, budget, next_run, put_off, history}`. See [status and limits](#schedule-status-and-limits). Returns 404 if absent. This does not advance cursors, load sessions, or create storage. |
| `DELETE /v1/schedules/{id}` | client | Remove a schedule that is cancelled, expired, exhausted or done; its ID cannot be reused. Returns `{id}`, 404 if absent, or 409 while it is active or paused. |
| `POST /v1/schedules/{id}/cancel` | client | Revoke the schedule grant. Body: `{revision}`. Returns `{id}`, 404 if absent, or 409 if the revision or stored schedule changed. |
| `POST /v1/schedules/{id}/pause` | client | Pause future admissions and clear the pending occurrence. Body: `{revision}`. Returns `{id}`, 404 if absent, or 409 for a timer or if the revision or stored schedule changed. Already admitted work is not cancelled. |
| `POST /v1/schedules/{id}/resume` | client | Resume an actively granted schedule, skipping elapsed paused ticks. Body: `{revision}`. Returns `{id}`, 404 if absent, or 409 if the grant is inactive or the revision or stored schedule changed. |
| `POST /v1/schedules/{id}/revise` | client | Authorize replacement of future instruction and timing. Body: observed `revision`, `first_due`, `interval`, `expires`, and `instruction`. Returns `{id, revision}`. A new edit refuses stale revisions, expired or revoked grants, exhausted budgets, unresolved bindings, or a change between timer and ticker. An identical retry of the latest edit recovers the receipt without renewing revoked consent. Admitted turns, history, budget, and pause state are unchanged. |
| `POST /v1/schedules` | client | Create a granted schedule. Body: `id`, `session` and its observed `incarnation`, `first_due`, `interval` (absent or 0 for a timer), `revision`, `instruction`, and `expires`. Returns `{id}`, 400 for terms outside the [limits](#schedule-status-and-limits), 404 for an unknown session, or 409 when it is closed, its incarnation differs, or 32 schedules are already active. For a schedule that has not been deleted, an exact retry returns the same receipt even if the schedule or session has since changed; reusing an ID with a different creation payload or a deleted ID returns 409. The server starts the schedule worker. |

### Schedule status and limits

Times are UTC epoch seconds. `interval` is the stored cursor `{interval, next_due, pending, revision, paused}`. For a timer, `interval.interval` is `0`, and `interval.next_due` is null after the cursor has advanced past its only tick. Reads leave the cursor unchanged, so `interval.next_due` can lag the clock. `pending` is null or `{due, expires}`. Its `expires` is exclusive: the next tick for a ticker, or null for a timer. Send `interval.revision` with pause, resume, cancel, and revise. `kind` is `timer` or `ticker`. `state` is `active`, `paused`, `cancelled`, `expired`, `exhausted`, `done` for a timer that ran, or `unreadable`. `instruction`, `session`, and `expires` are what was last consented to; a cancel keeps them for reading.
`next_run` is the eligible occurrence's due time, not a promise of admission. It can be in the past if that occurrence is waiting or in flight. It is null when there is no eligible next run, including when a schedule is paused or has ended. `bound` indicates an occurrence is in flight. An unreadable record does not fail the list. An unfiltered list includes it as `{id, state, error}`. A list filtered by session omits it because its owner is unknown. A schedule also has an `error` when the server cancelled it, as its session was archived or deleted.

A run is admitted only when the session is idle, and missed occurrences coalesce instead of queueing behind human work. A viewer holding control of the session does not hold a run back. `put_off` is `{at, reason}` for the last attempt that did not run, or null once one runs or while the schedule is not active. It is kept in memory: after a restart the next attempt finds the reason again. Repeated failures are retried less often, up to once a minute. An expired grant admits no runs; an already-running worker checks again with backoff in case the server's wall clock is corrected. Startup skips expired schedules without an outstanding binding.

The model receives each run under a header naming the schedule and saying the person is not speaking now. The journaled input keeps the bare instruction.

Creating or revising a schedule needs an interval of at least 60 seconds, or none for a timer, and an expiry at most 366 days away. The first run must be due before the expiry. At most 32 schedules can be active, paused ones included. New tickers stop at expiry or 256 admitted runs, whichever comes first. Admissions count even if the turn fails or needs approval. `history` contains up to 32 recent runs in admission order, oldest first, with separate journal-derived delivery and turn outcomes. A missing or replaced journal is unknown, and delivery alone is not completion.

Session shells carry no marker that says a model is running them, so the server cannot tell a `create` or `revise` made by a run from one made by the person.

## Linked session status

`GET /v1/sessions/{parent}/incarnations/{incarnation}/linked-status?lineage={lineage}&children={id1},{id2}`
samples already-loaded workers for the parent's current local delegations. The
parent incarnation comes from the first journal record and the lineage from
the event stream. All identities must be 32 lowercase hexadecimal characters;
supply one to 20 distinct comma-separated child IDs. Invalid requests answer
`400`.

The uncached (`Cache-Control: no-store`) response is an object with
`parent`, `incarnation`, `lineage` (the request identities), and
`children`, one `{"session":"…","status":"…"}` per requested ID in that
order. Status is one of:

- `observed_running`: a current recorded turn owns an uncancelled worker.
- `waiting_approval` or `waiting_question`: such a worker is waiting for
  a blocking tool approval or recorded question. Native child runtimes
  refuse direct user questions; the latter status defensively describes
  a valid recorded question, not a new permission to ask.
- `unknown`: the observation is unavailable or ambiguous, including a
  mismatched or unavailable parent, absent, busy, cancelled, uncertain or
  non-local child, a terminal or stopped delegation, or an unusable binding
  (including a call ID over 255 bytes).

This is a sampled observation, not an atomic snapshot, a claim of CPU
activity or an admission fence. It neither loads sessions nor reads journals,
does not wait for owner locks, and performs no recovery, writes or remote
calls. The parent's durable delegation events remain the source of finished
outcomes. Expire observations promptly, and treat missing or unsupported
responses as unknown; an ordinary session entry's recorded running status is
not a substitute.

## Session commands

Send one JSON object tagged by `type` to `POST /v1/sessions/{id}/commands` (maximum 2 MiB). The owner resolves the session first (`404 no such session`). An unknown type or field gives `400 invalid command: …`. The Rust [request and response types](../crates/ev-protocol/src/command.rs), [handler](../crates/ev-server/src/sessions.rs), and [owner implementation](../crates/ev-session/src/lib.rs) define the full wire contract.

Except for `control.claim`, `control.release` and `voice.record`, commands check that the session is open and not stopping (`410 closed`), the `X-Ev-Client` controls it or it is unclaimed (`409 not_controller`), and any managed workspace is ready (`503 unavailable`). Fresh guarded input, interrupt, decision and goal actions may request `take_control: true`; refusal or replay is not a new takeover. Control is live and starts unclaimed after restart. A fresh client-chosen ID is 32 lowercase hex characters; reuse it for an exact retry, never a different payload. `expect` conditions protect newer state (`409` on mismatch). A response `seq` is usually the high-water mark, not proof of admission or completion; see [Recover input](#recover-input).

### `control.claim`

Optional `expected_incarnation`. Replaces the controller and emits a live `control` frame. Closed sessions return `410` except a closed pod session awaiting workspace copy-back, which may be claimed to retry archive.

### `control.release`

Optional `expected_incarnation`. Gives control back and emits a live `control` frame with an empty `client`. A `200` no-op when the caller does not hold control. Send it when a client is done with a session, so the next one needs no takeover.

### `input.submit`

Required `id` and `mode` (`queue` or `steer`); text up to 1 MiB, or up to eight `attachments` (PNG/JPEG/GIF, uploaded `ref`, optional `name`). The owner fills in attachment metadata. Blank input without attachments is a `200` no-op, unless requesting compaction; blank takeover is invalid. An idle ordinary submission can start a turn. While busy, queue waits; steer reaches the next model step and skips tool calls of that step that have not started.

| Optional member | Preconditions / effect |
| --- | --- |
| `expected_incarnation` | Nonempty observed incarnation; mismatch `409 input_incarnation_mismatch`. |
| `take_control` | Requires incarnation and ordinary nonblank text/attachment. Use queue without `turn` or steer naming the running `turn`; remote parents cannot take over. Admission then transfer occur under one lock; storage repair, refusal and replay transfer nothing. |
| `turn` | Targeted steer only; incompatible with `compact`, `resume` or `implementation`. Never starts a turn. A fresh stale target can return `409 steer_turn_mismatch`; an exact replay of admitted input still succeeds after turn end. If not read before turn end, a `discard` precedes `turn.end`. |
| `resume` | ID of the turn still paused for compaction, otherwise `409`. |
| `review` / `voice` | Review supplies structured comments from which the owner builds text; voice marks delegated voice input. |
| `implementation` | Saved plan (at most 256 KiB), steer with text `Implement the saved plan.`, no other optional member except incarnation. |
| `plan_revision` | Nonblank queued comment on the displayed saved proposal; no other optional member except incarnation. A fresh comment conflicts if planning is off, busy, saving or the proposal changed; exact accepted retries survive clearing. |
| `compact` | `true`, queue and no text or other optional member except incarnation. Conflicts below four messages, with another compaction pending/running, or on the Claude adapter. Its turn consumes the input with a `compaction requested` discard, compacts once, then ends without a model request. |

Different content for a used ID gives `409`. Only treat an explicit `steer_turn_mismatch` as such on the pinned journal; a generic conflict or replacement journal does not prove the original turn ended. Offer the user a new queue action rather than converting a failed steer automatically.

### `input.submit_plan`

Send `lineage` beside nested `input` (ordinary nonblank input, with its incarnation/takeover inside). Optional `expected_planning` is also top-level and requires queue; `true` is Plan and `false` Go, including a pending mode selection. Omission requires active Plan. This checks a selection, not a specific activation of that mode. Another lineage conflicts even for an accepted ID; an exact retry on the same lineage may succeed after the selection changes without another append or takeover.

### `shell.run`

Shell accepts `id`, literal `command` (64 KiB UTF-8 max) and optional `expected_incarnation`. It does not start a model turn or offer takeover. Freeze ID, command and incarnation for retry; a recorded but unstarted command can return `409`.

### `input.discard`

Discard accepts `input` (queued input ID); already delivered/discarded is a no-op `200`, unseen ID is `400`.

### `turn.interrupt`

Without `expect`, interrupt the active turn or succeed idle. With `expected_incarnation`, `stop_children` or takeover, send `expect.turn`. Only `stop_children` allows `""` for a confirmed idle parent; its own confirmation names the parent incarnation and direct child IDs, so omit `expected_incarnation`. Optional `expect.last_input` requires both turn and incarnation and cannot be combined with takeover or stopping children. This is the most recent **delivered** input (not a queued row); a new delivery, shell or manual compaction yields `409 interrupt_input_changed`. A changed incarnation (`409 session_incarnation_mismatch`) or wrong turn does not cancel a replacement or transfer control. Takeover occurs only on first cancellation acceptance; a repeat during cancellation is `200` without another control frame. Follow `turn.end`. Child interruption fences new parent work and waits; `409 child_blockers` lists remaining IDs, may follow partial cancellation, and never archives the parent.

### `approval.decide`

Approval: `approval` waiting ID, `approved` Boolean, optional `reason`. Approval runs the tool as the server user; denial returns a failed tool result. Child approvals forward to the child first.

### `question.answer`

Question: `question` waiting ID, optional `answers` in query order (`options` zero-based indexes and/or `text`), or empty/omitted answers with nonblank `reason` to withdraw. An explicit human decline uses `reason: "The user declined to answer."` and no replies. When the owner advertises `guarded-answer-v1`, add `guard: {"expected_incarnation":"…","turn":"…"}` to require that the same session life, turn, and question are still waiting. A guarded answer cannot take control; repeating it after resolution conflicts without another write. These commands settle blocking questions, not [nonblocking cards](#nonblocking-session-questions).

### Take control with a decision

Optional `take_control` records a new valid local decision and then transfers control under the lock. Pending delegated approval requiring transfer conflicts; use an explicit claim only after user confirmation. Stale targets conflict unless the journal already records the same approval value or answers for the same target; the match ignores caller and reason; it returns `200` without another write or transfer, and is not validation of a new withdrawal. The historical outcome can survive a failed storage response even though no takeover occurred.

### `settings.change`

Settings accepts `provider`, `model`, `effort`, and `expected_incarnation`. Absent/empty settings keep their values; a new provider without a model picks its first listed model. An unknown provider or incompatible supplied or retained effort returns `400` without a record. Settings apply next turn and repeat appends again. `permissions` is not accepted.

### `meta.change`

Metadata accepts `title` (200 characters), `description` (16 KiB), optional `request_id` and nonempty `expect` containing any of `title` (last custom `{text,client,time}` or `null` for automatic), `title_revision` or `description_revision`. Omitted fields keep their values; an empty string clears. Revision is the last write's sequence (title `0` if never set); a revision only guards a field being written, even if the text was changed back. Stale title is `409 title_revision_mismatch`; stale description is `409`. Guarded title saves return `title_edit.title` (or `null`) and `title_edit.seq` for the next edit. An exact `request_id` retry returns the original sequence and receipt despite newer edits. Different content conflicts. A guarded retry without a request ID can conflict; an unguarded repeat appends another record.

### `planning.set`

Planning accepts `enabled` and optional `expected_incarnation`; needs an open session and a workspace, refuses a working goal. No turn starts. The current turn keeps its mode; the next uses the latest selection, including queued and child results. Repeating selection is a no-op; reselecting the active mode clears a pending switch. Returns `seq` and `lineage`. Implementing the presented plan requires idle.

### Session labels

Check for `session-labels-v1` on the selected server before sending `labels` to either create route or to `POST /v1/sessions/{id}/forks`. Labels are separate from workspace inputs, permissions, and the automatic title routine. Each entry is `{id,name}`. Use a stable lowercase 32-hex ID for a new label; `project:<id>` identifies a label migrated from a retired work project. Names need not be unique. A set holds at most 32 distinct IDs, with nonblank names of at most 256 UTF-8 bytes and no control characters. The server sorts sets by ID. Omission and an explicit empty array have different creation identities. Local children inherit a creation snapshot; remote children do not implicitly inherit. Forks snapshot labels at the selected message unless `labels` overrides them. Subsequent edits to either side do not propagate.

Read `labels`, `label_revision`, and `incarnation` from `GET /v1/sessions/{id}`. Send `PUT /v1/sessions/{id}/labels` with `{request_id,expected_incarnation,expected_revision,labels}` to replace the entire set. The request ID is a fresh lowercase 32-hex ID. Stale revisions, wrong incarnations, and reuse of a request ID with different content conflict (`409`). Exact retries return the original `{request_id,revision,labels}` and the current revision as `current_revision`. On an uncertain result retry with the same ID and content. The route does not require or transfer session control, prepare a workspace, or start a turn. Archived history can be labeled unless it's fenced for reclamation. A journal that predates incarnations has no `incarnation` to read: send an empty `expected_incarnation` for it.

Without an explicit set, a session recorded with a work project shows the last one as one label, at a revision that counts its recorded moves. Listings and detail reads use the name the retained project catalog has, otherwise the full project ID. A journal alone records only the ID, so an edit or a local child that names a migrated label by that ID is committed with the catalog name. Replays never materialize or duplicate the migration; an explicit set stays authoritative even if empty. No workspace data is changed. Do not serve label-enabled state with an older server: its write paths and fork handling don't preserve the new label contract. Never share a state directory between daemons.

### Goals

Discover `goals-v2` on the adapter/provider. Claude Code refuses set/resume. All goal commands accept `expected_incarnation`, `expect` and `take_control`. A matching witness is `{"kind":"matching","id":"…","objective":"…"}` (optional `"finished":true`); budget changes do not invalidate it. `goal.set` also accepts `{"kind":"absent"}`. Fresh takeover requires both incarnation and goal witness; a mismatch changes neither queue, goal nor control. Never remove the guards or claim as a fallback.

| Type | Fields and behavior |
| --- | --- |
| `goal.set` | Required `id` and `objective` (1–16384 bytes), optional `token_budget`. Plan off. Records the goal and queues its objective. Exact ID/objective/budget replay can succeed even after goal replacement. The server records `goal.initial_input` and requires the durable linked input: a legacy Set without that link or a torn prefix containing only the Goal yields `409 conflict` on retry. Old journals remain readable. Admission is not automatic execution after restart. |
| `goal.edit` | Optional `objective`/`token_budget`, goal required; preserves accumulated usage. Repeat can append again. |
| `goal.pause` / `goal.clear` | Pause needs a goal; clear does not. Repeating a settled pause or clear does nothing. |
| `goal.resume` | Goal required, Plan off and below cap; queues only if idle with no queued work. Check the journal after an uncertain resume; a new idle resume can enqueue again. |

Budget `0` removes the cap; omission starts unlimited or keeps existing cap on edit. `goal` events carry an action and ID, with optional objective, budget, origin and reason. A goal from `implementation.goal:true` is in the input record. Goal work ends with `goal` and `usage`, optionally `goal_stall` (`empty` or `command_failure`). Folded `goal` state (absent until present) has `id`, `objective`, `status`, `since` (set sequence), `audits` and optional budget, usage and reason. Statuses: `working`, `complete`, `blocked`, `paused`, `budget_limited`, `cleared`; historical audit verdicts are distinct. 

#### Goal tools

`get_goal` and `update_goal` are model tools, not HTTP commands. Read returns `{goal,revision}`; update requires a read of that same working ID/revision in this turn, a status (`complete`, `blocked`, `paused`, `milestone`), and a reason of 1–4096 bytes. See the [owner implementation](../crates/ev-session/src/goals.rs).

### `voice.record`

`action` is `start`, `end` or `utterance`; utterances require `role` (`user`/`assistant`) and `text` (4096 bytes maximum). Does not check or transfer control; closed returns `410` and every accepted call appends.

## Session pages and input recovery

### Page sessions

`GET /v1/session-page` (`session-page-v1`) sorts by descending update time, then ascending full ID. Optional `limit` 1–100 (default 50), comma-separated `status`, `top_level=true` to exclude children, `label` with an exact label ID or `unlabeled` (`session-labels-v1`), and prior opaque `cursor`. Unknown/repeated/invalid parameters get `400`. Pages cap at 2 MiB; a single oversized row returns `500 session_page_row_too_large`. Response: `{sessions,next_cursor?}`. Keep filters and limit fixed. Cursor is bound to the full decorated listing's content generation, including rows outside the filter; an unchanged refresh keeps it valid. Discard partial traversal on `409 session_page_changed`. Rust `session_listing` restarts once and exposes a useful prefix plus an oversized-row error; `list_with_recent_hint` is strict. `ev sessions --last N` without text search uses pages of up to 100 and stops after N matches per server. Conditional polls, search and full listings use `GET /v1/sessions`; reapply filters locally.

### Recover input

Check API 9 and `session-inputs-v3` on the selected owner. Freeze exact request, attachment refs, owner, route, session ID, input ID, incarnation and known lineage. Use the nonempty session `incarnation` as `expected_incarnation` for claim, settings, planning, shell, targeted interrupt, goal and input; the guard is nested for `input.submit_plan`. Incarnation survives restart; journal lineage can change on repair/restart. Empty/null is invalid; omitted wire guard is unfenced. Missing/mismatched incarnation answers `409 input_incarnation_mismatch` for input or `409 session_incarnation_mismatch` for the other guarded operations. If capability is absent, keep the draft and upgrade; an old journal without an incarnation stays readable/exportable, but start a new session to send. Upgrade the client before writing to a newer API.

Upload images to `POST /v1/sessions/{id}/incarnations/{incarnation}/blobs` (raw PNG/JPEG/GIF; 16 MiB, 8192 pixels on either side; 128 MiB session cap). Keep returned `ref`, `mime`, `size`, `width`, `height`; submit the `ref`. Stale or missing incarnation conflicts; never retry via an unguarded upload.

Successful admission returns `{seq,input:{id,seq},lineage}`, except a valid blank no-op. `input.seq` is the unchanged accepting record on exact replay; top-level `seq` may be later. Neither advances the stream cursor. Check a lost reply at `GET /v1/sessions/{id}/inputs/{input}` on the same owner. Response: `id`, accepting `seq`, `lineage`, `incarnation` (legacy `null`), `status`, optional `resolved_seq` and `turn`, no text.

| Status | Meaning |
| --- | --- |
| `queued` | Still waiting. |
| `delivered` | Taken by a journaled message; `resolved_seq` and, when known, `turn`. |
| `discarded` | Removed by a discard; `resolved_seq` identifies it. |
| `consumed` | Shell/compaction consumed it; `resolved_seq` names that discard. |

Compare ID, incarnation and pinned lineage. Receipts prove admission, not controller, provider delivery or success; follow `turn.end`. A `404` is current absence, not proof an in-flight request won't arrive. `input_id_conflict` means another payload/command owns the ID, so its lookup does not prove your admission. Retry only the exact frozen identity and payload, including original Plan lineage and guard; never replace lineage or automatically claim/add takeover. Rust `Info::require_session_inputs` and `SubmitOptions` guard sending; automatic transient retry requires an incarnation or Plan lineage fence and does not retry an ambiguous takeover. Swift exposes `EvClient.input` and `sessionPage`.

### Fork a session

`POST /v1/sessions/{source}/forks`: fresh target `id`, source message `seq` and source `expected_incarnation`. Exact retry can recover the recorded fork after the original source disappears; it cannot borrow the receipt of a replacement source. Pin returned **target** incarnation for uploads/input. Finding the target ID alone after a lost response does not prove ownership; preserve the draft and verify.

## Nonblocking session questions

### Read the card

Native root `ask_async` returns `{status:"posted",question_id}` when the owner commits a card, not an answer or approval. Use `ask` if work depends on the answer. `GET /v1/sessions/{session}/questions` lists at most eight outstanding cards in posting order; append `/{question}` to also read answered/closed cards. Reads require no control. Keep `{target,card}`; the target binds persisted `owner:{server_id,account_id}`, full `session`, durable journal `lineage` and `question`. It survives owner restart, unlike a stream cursor lineage. A fork does not inherit reply authority.

| `card.status` | Meaning |
| --- | --- |
| `open` | Waiting across turn ends and reconnects. |
| `reply_queued` | Accepted once. The running turn takes it at its next step, ahead of queued input; with no turn running it starts one. |
| `journaled` | Taken into a journaled user message, not proof the provider received it. `delivery_uncertain:true` is not safe to Resume. |
| `delivery_interrupted` | Recovery set aside an untaken reply; explicitly Resume it. |
| `closed` | Cannot queue work. Closing or discarding the queued input does not reopen it. |

### Mutate once

`POST /v1/sessions/{session}/questions/{question}/{reply|resume|close}` takes verbatim `target`, a fresh 32-lowercase-hex `operation_id`, and `action`: `{"action":"reply","answers":[{"text":"…"}]}`, `{"action":"resume","interrupted_input":"…"}` (card's current `attempt`), or `{"action":"close"}` (open/interrupted card; no turn). Reply sends one answer per query: nonblank text **or** distinct zero-based `options`, multiple selections only with `multiple:true`. On uncertainty repeat the exact request; the original receipt (`seq`, `question`, `operation_id`, and Reply/Resume `input`) returns without another input or control change, even after a later card state. A newer interruption needs a new operation ID and attempt. Never send the answer as generic input.

New writes require controller or unclaimed session; optional takeover only for fresh durable actions. Wrong target, reused operation ID with other data, second answer or stale Resume conflicts. Archived sessions reject even replays. Malformed answers/IDs are invalid. Limits: body 128 KiB, serialized answers 16 KiB, each text 4000 characters; `ask_async` allows 1–4 queries, zero or 2–5 suggestions each, 32 KiB serialized bundle and the blocking ask field limits. Eight outstanding cards block new posts; there is no expiry.

Full/compact streams carry `question.async` (`posted`/`operation`/`interrupted` under `async_question`). A taken reply carries `message.input` and `message.async_answer:{question,answer}`, where `answer` is the original Reply operation ID. CLI: `ev questions list`/`show`; save `target`, then `reply --target FILE --operation-id ID --answers FILE`, `resume --interrupted-input ATTEMPT_ID` or `close` with the same target/ID flags. Keep the same `--remote NAME` for reads and writes. No implicit claim.

## Session files
Resolve `path` from the session's working directory or, for skill routes, the installed skill named by `skill`.

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/sessions/{id}/file` | client | Up to 2.5 MiB of UTF-8 text, with `version` and optional `git_head`. Use `git_head=defer` for working text without Git. |
| `GET /v1/sessions/{id}/file/head` | client | The deferred Git baseline. Pass `path` and the earlier `head_version` as the `version` query parameter. |
| `PUT /v1/sessions/{id}/file` | client | Saves up to 2.5 MiB of UTF-8 text. Body: `path`, `content`, `version`, optional `git_head` (ignored); at most 15 MiB plus 64 KiB. A stale `version` answers `409`. |
| `GET /v1/sessions/{id}/files` | client | One directory's entries (`name`, `directory`). At most 2000 entries; `truncated` says when more exist. |
| `GET /v1/sessions/{id}/files/status` | client | Git status of one directory's entries. |
| `GET /v1/sessions/{id}/files/all` | client | Every file path in the working directory, up to 50,000. |
| `GET /v1/sessions/{id}/image` | client | A PNG, JPEG, GIF, or WebP image file, at most 8 MiB, as raw bytes. |
| `GET /v1/sessions/{id}/document/image` | client | Read a local document image by `path`, guarded by the document's captured `expected_root`. |
| `GET /v1/sessions/{id}/incarnations/{incarnation}/transcript` | client | Read the committed native journal as UTF-8 JSONL (up to 2.5 MiB, no NUL, no-store). This never recovers a dormant session or returns a partial capture. Use the displayed incarnation on its original route. Never fall back to `/file`. |
| `GET /v1/sessions/{id}/incarnations/{incarnation}/records` | client | The committed journal lines after sequence number `after` (default 0), byte for byte as stored, as UTF-8 JSONL. A page holds whole lines up to 8 MiB, or one longer line; an empty answer is the end of the journal. It works for every session, also a long one or one in a pod, and never loads a dormant session. A changed incarnation answers `409`. |
| `POST /v1/sessions/{id}/incarnations/{incarnation}/blobs` | client | Uploads an image only for the selected session incarnation. See [guarded uploads](#recover-input). |
| `POST /v1/sessions/{id}/blobs` | client | Legacy upload without an incarnation guard. |
| `GET /v1/sessions/{id}/blobs/{ref}` | client | The attachment's bytes. Immutable, so the response is cacheable for a year. |
| `GET /v1/sessions/{id}/skill/file` | client | As `file`, inside a skill. |
| `PUT /v1/sessions/{id}/skill/file` | client | As `file`, inside a skill. |
| `GET /v1/sessions/{id}/skill/files` | client | As `files`, inside a skill. |
| `GET /v1/sessions/{id}/skill/files/status` | client | As `files/status`, inside a skill. |
| `GET /v1/sessions/{id}/skill/image` | client | As `image`, inside a skill. |

To defer Git, send `GET /v1/sessions/{id}/file?path=note.txt&git_head=defer`, then `GET /v1/sessions/{id}/file/head?path=note.txt&version={head_version}`. The `head_version` binds the working version and resolved path. The second read uses the current commit. An empty `git_head` means known empty, `null` means stale or unavailable, and `404` means deleted. A mismatch or deletion skips Git. Keep the draft and apply a reply only to its original load.

With `conditional-file-read-v1`, add `known_version` to the deferred file read. A matching save version returns JSON `null`. Otherwise the file includes `conditional: true`, even for an empty `known_version`. Stop watching if the marker is missing. Older servers may ignore the parameter.

## Session visual previews
| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/sessions/{id}/visual-preview` | client | Render a recorded Mermaid or SVG fence as PNG. |
| `POST /v1/mermaid-preview` | client | Render raw Mermaid as PNG; body at most 16 KiB. |

Give `seq` and exactly one of `block` (one-based ordinal of closed Mermaid/SVG fences; invalid content still counts) or `offset` (zero-based UTF-8 byte offset of the opening fence). A replacement from a repair has its own sequence and starts at `block=1`; the original keeps its fence. See [the visual preview reference](#session-visual-previews).

`size=feed` (default) fits 512 pixels square, `detail` fits 1,024; both preserve aspect ratio and SVG limits. `theme=dark` (default) or `light` styles Mermaid; SVG keeps source colors. Success is `no-store` (server cache is consulted after authorization). Unknown selector: `404`; invalid visual: `422`; full queue: `503 visual_preview_busy`; dormant journal: `503 visual_preview_dormant` (show source).

## Git review
| Method and path | Access | Purpose |
| --- | --- | --- |
| `POST /v1/git/review` | client | Reads a Git worktree on this server. Body contains an absolute `root` and a tagged `operation`. |

The `checkouts` operation suggests directories with Git markers at the requested directory and among its direct children. It reports whether the list reached its scan limit. Discovery resolves a candidate to its canonical worktree and returns the refs and their commit IDs. Review operations read history, commit metadata, changed files and one file patch at a time. Use the discovered root and full commit IDs for subsequent commit reads.

`worktree_summary` counts staged, unstaged, and conflicted paths separately. Use `worktree_with_conflicts` for a list that reports each unresolved path once as `conflicted`. Older servers reject this operation. Servers that support it return the same `worktree` answer for both operations; do not fall back to the legacy `worktree` operation when conflict classification is required. `worktree_patch` returns the conflict status without ordinary two-tree hunks. These reads do not fetch or change the repository.

## Terminals
A terminal is a shell that the server runs in a session's working directory.

| Method and path | Access | Purpose |
| --- | --- | --- |
| `POST /v1/terminals` | client | Starts a terminal. Body: `id`, `session`, `size` (`cols`, `rows`). Optional query `appearance`: `light` or `dark`. A closed session answers `410`. |
| `GET /v1/terminals` | client | Live terminals, as `{"terminals": [...]}`. |
| `GET /v1/terminals/{id}` | client | One terminal: `id`, `session`, `cwd`, `exited`. |
| `GET /v1/terminals/{id}/attach` | client | Upgrades the connection to a WebSocket that carries the terminal's input and output. Requires an HTTP/1.1 upgrade. Optional query `appearance`: `light` or `dark`. |
| `DELETE /v1/terminals/{id}` | client | Closes the terminal and ends its shell. |

`appearance=light` selects the light palette; otherwise it is dark. It applies before shell start and is ignored on a repeated create. On attach the new controller's palette replaces the current one. Send palette changes only if the upgrade returned `x-ev-terminal-appearance: 1` (older servers close on unknown input); stale attachments cannot change it. A palette update does not resend rows. Limits: 32 live terminals, 128 attachments (`409` past either). Terminals do not survive restart. See the [binary frame format](../crates/ev-protocol/src/terminal.rs).

## Peers
Peer routes let sessions find and message each other. They read committed logs without loading or waking a session. The native `session_list` tool applies its filters to the returned candidate page; these routes do not take filter parameters.

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/peers` | client | A page of sessions as peers. `?after=`, `?limit=` (1 to 20, default 10). |
| `GET /v1/peers/{id}` | client | A page of one session's records. `?after=`, `?limit=` (0 to 20, default 10). |
| `POST /v1/peers/{id}/mail` | client | Delivers mail to session `id`. Body: `id`, `key`, `from`, `to`, `text`, `evidence`. `to.session` must equal the path. |

## Volumes
A volume is a server-owned session directory. Its handle is 32 or 64 lowercase hexadecimal characters.

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/volumes` | client | All volumes, as `{"volumes": [...]}`. |
| `GET /v1/volumes/{handle}` | client | One volume. |
| `PUT /v1/volumes/{handle}` | client | Creates the volume from a tar stream in the request body. At most 16 GiB; fails if no bytes arrive for one minute. Uploading a handle that already exists returns it. |
| `DELETE /v1/volumes/{handle}` | client | Removes the volume. |
| `GET /v1/volumes/{handle}/archive` | client | The volume as a tar stream (`application/x-tar`). A failure after the first byte aborts the response. |
| `POST /v1/volumes/pull` | local | Copies a volume from another machine's server. Body: `machine`, `volume`. Streams progress; the limit is one hour. |
| `POST /v1/volume-sessions` | client | Creates a session whose directory is composed from inputs. Body: `id`, `inputs`, `settings`, `env`, `pod`; at most 64 KiB. An explicit `pod.image` takes precedence over the best-effort checkout image in `pod.image_hint`. Streams progress; the limit is 20 minutes. |
| `POST /v1/sessions/{id}/workspace` | client | Prepares the sources of a session again after one failed. Returns once the attempt is recorded; the session's events report it. An attempt in progress is left alone. |

With `?early=true`, a session with sources from the network is recorded before they are resolved. One `progress` frame then also carries `session`, the recorded session. It queues input at once and runs its first turn when the sources are ready. If a source fails, the session and its queue stay. A pod session is always recorded last.

Omit `branch` to use the remote default. Preparation records the resolved branch and commit. An input that supplies `commit` must name a branch.

An input `{"name":"issue-42","github_issue":"https://github.com/OWNER/REPO/issues/42"}` writes `issue-42/issue.json`. Use one named input per issue and a separate Git input for a checkout.

Over the network, `POST /v1/volume-sessions` ignores `env` and returns `403` for local file inputs (`directory`, absolute `repository`, or `file://`). The final NDJSON frame reports the outcome for both streaming routes. At most 64 such jobs and volume transfers run at once.

## GitHub
These routes act with the server's GitHub credential on the repositories that `$EV_HOME/github.json` lists. Without that file they answer `503`; for an unlisted repository, `403`.

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/github` | client | The account and the configured repositories. |
| `GET /v1/github/repos/{owner}/{name}` | client | The account's permission in the repository and separate `open_issues` and `open_pulls` totals when GitHub provides them. A draft pull request counts as open. An unknown total is null. Use `view=viewer` for account and branch metadata or `view=counts` for totals alone. |
| `GET /v1/github/repos/{owner}/{name}/labels` | client | Read a page of the label catalog. |
| `GET /v1/github/repos/{owner}/{name}/issues` | client | A page of issues. Query: `state` (`open`, `closed`, `all`), `page`. |
| `GET /v1/github/repos/{owner}/{name}/issues/{n}` | client | An issue with its comments and the actions the account may take. |
| `GET /v1/github/repos/{owner}/{name}/pulls` | client | A page of pull requests; the same query. Open pulls also support the opt-in [warm list](http-api.md#warm-github-pull-requests). |
| `GET /v1/github/repos/{owner}/{name}/pulls/{n}` | client | A pull request with comments, reviews, and inline threads, and, when GitHub gives them, its commits and the head's checks. `item.actions` reports `comment`, `edit`, `close`, `reopen`, `approve`, and `merge` flags. `item.mergeable_state` is GitHub's merge standing or null. `merge_methods` lists the repository's available methods: `squash`, `merge`, or `rebase`. |
| `GET /v1/github/repos/{owner}/{name}/pulls/{n}/ready` | client | Check whether the account can mark the draft ready. |
| `GET /v1/github/repos/{owner}/{name}/pulls/{n}/files` | client | Changed files with bounded patches and diff revisions. Query: `page`. |
| `GET /v1/github/repos/{owner}/{name}/pulls/{n}/checks` | client | Check runs and statuses of the head, with their coverage. |
| `GET /v1/github/repos/{owner}/{name}/jobs/{job}` | client | An Actions job: attempt, steps, annotations. |
| `GET /v1/github/repos/{owner}/{name}/jobs/{job}/log` | client | A job log segment. Query: `offset` (forward) or `before` (backward), optional `limit`. |
| `GET /v1/github/repos/{owner}/{name}/runs/{run}/jobs` | client | The jobs of one attempt. Query: `attempt`. |
| `POST /v1/github/repos/{owner}/{name}/operations` | client | Submits a write or resumes the same `id`, which may dispatch queued work; at most 256 KiB. Includes review thread resolution and `pull.merge`, which needs the head (`commit_id`), the `base` branch and a `merge_method`. |
| `POST /v1/github/repos/{owner}/{name}/images` | client | Uploads a PNG, JPEG or GIF as raw bytes and returns its GitHub asset URL. Requires GitHub.com and repository write access. At most 10 MiB. |
| `POST /v1/github/repos/{owner}/{name}/image-previews` | client | Fetch a repository-scoped GitHub image preview; body at most 1 KiB. |
| `GET /v1/github/operations/{id}` | client | A write's status; queued work may be resumed and unknown outcomes reconciled. |
| `GET /v1/github/operations/{id}/ready-status` | client | Observe an uncertain mark-ready write without resending it. |
| `GET /v1/github/repos/{owner}/{repo}/operations/{id}` | client | Observe a write in that repository without dispatching anything; positive reconciliation evidence is returned as `observed_receipt` while the stored phase stays unchanged. |

For a readable job log, `segment.offset` and `segment.end` are byte offsets
in the original log, not character positions. Use the current `end` as
the next `offset`, or its `offset` as the previous page's exclusive
`before`. The two query fields are mutually exclusive. Pages stay within
the byte limit and keep UTF-8 boundaries; a very small limit can yield
an empty previous page. With neither cursor, the first error or tail
chooses the window. See [Tools](tools.md#github) for reader workflows.

## Notifications and voice
| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/notifications/events` | client | NDJSON stream: a `snapshot` of current notifications, then changes. |
| `POST /v1/notifications/read` | client | Marks notifications read. Body: `ids` and `all`. |
| `POST /v1/notifications/{id}/act` | client | Runs one of a notification's actions. Body: `state` and `action` as the notification shows them, a client-chosen `key` (32 lowercase hex), and optional `claim`. |
| `GET /v1/voice` | local | The voice service's state. |
| `PATCH /v1/voice` | local | Starts, stops, mutes, or unmutes voice. Body: exactly one of `active` or `muted` (booleans), plus optional `machine` and `session`. |
| `GET /v1/voice/events` | local | NDJSON stream: a `state` frame, then changes. |

A notification action `key` identifies the exact notification ID, state, and action. A settled exact retry returns `{}` without repeating the action; an unsettled retry attempts recovery or completion. Reusing the key for another ID, state, or action returns `409`. With a fresh key, changed notification state returns `409` with `the notification changed; act on its current state`.

## Session voice rooms
Use the same owner and origin as the session. Every request carries EV authentication and `X-Ev-Client`. For status, control, both DELETEs and upgrade, send `X-Ev-Voice-Attempt`; create supplies the attempt in the JSON body. Never follow redirects. See [client lifecycle](http-api.md#live-voice-rooms).

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/sessions/{id}/voice/rooms` | client | Check configuration: `ready` or `disabled`; does not verify login or reserve a room. |
| `POST /v1/sessions/{id}/voice/rooms` | client | Admit once with `{attempt,version:1,format:"pcm_s16le_24000_mono_20ms"}` (attempt is a lowercase UUIDv4). Returns a snapshot. |
| `DELETE /v1/sessions/{id}/voice/rooms` | client | Release by attempt header without a body, room ID or generation; `204` means no room held. |
| `GET /v1/sessions/{id}/voice/rooms/{room}` | client | Snapshot; matching `?since=<revision>` gives `200 {"unchanged":true}` without lease renewal. |
| `DELETE /v1/sessions/{id}/voice/rooms/{room}` | client | `?generation=<generation>`: release and return `204`; an evicted room returns `404`. |
| `POST /v1/sessions/{id}/voice/rooms/{room}/control` | client | `{generation,action}`; action is `mute`, `unmute`, or `interrupt`. Returns an acknowledged snapshot. |
| `GET /v1/sessions/{id}/voice/rooms/{room}/media` | client | `?generation=<generation>` upgrades to one binary attachment; never reconnect it. |

Snapshot (no-store): `room` opaque ID, echoed `attempt`, process-local increasing `generation`, comparison `revision`, `state`, `muted`, positive playback `epoch`, nonnegative `capture_epoch`, `error`, `cause`, and ordered `transcripts`. Error and cause may be null, and `media_lost` distinguishes abnormal transport loss from explicit End or malformed media. Busy, duplicate attachment or stale generation is `409`; wrong session or attachment is `404`. Disabled or invalid provider/format does not fall back. One lease per session; up to four remote rooms per owner.

### Binary media

One binary WebSocket message is one 976-byte packet. Ping, pong and Close are allowed; text and malformed media are not.

| Offset | Bytes | Field |
| --- | --- | --- |
| 0 | 8 | Unsigned little-endian sequence, starting at 1 per direction |
| 8 | 8 | Unsigned little-endian capture or playback epoch, by direction |
| 16 | 960 | 480 signed little-endian 16-bit samples, mono at 24 kHz (20 ms) |

See [protocol types](../crates/ev-protocol/src/voice_room.rs), [admission and cleanup](../crates/ev-server/src/voice/room.rs), [fence and lease tests](../crates/ev-server/src/voice/room/tests.rs), and [media queue implementation](../crates/ev-voice/src/media.rs) for expiry, overflow, and teardown details. No audio or attempt credential is logged.

## MCP servers
These routes manage MCP server definitions. Each takes an optional `?cwd=` that names the workspace whose configuration to use; the default is the server's working directory.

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
These routes set up servers on machines reached over SSH; see [Remote work](remote.md).

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/ssh/aliases` | local | Host aliases from `~/.ssh/config` and `/etc/ssh/ssh_config`. |
| `POST /v1/ssh/operations` | local | Begins an operation and answers `202`. Body: `id`, `host`, `config`, `socket`, `action`, `previous`. An `id` reused for another request answers `409`. |
| `GET /v1/ssh/operations/{id}` | local | The operation's current state. |
| `DELETE /v1/ssh/operations/{id}` | local | Cancels the operation. |

## Other NDJSON streams
Two other NDJSON streams send a first frame, then changes, with a `ping` every 15 seconds and the same initial jitter as [session events](http-api.md#event-streams):

| Route | First frames | Cursor |
| --- | --- | --- |
| `GET /v1/notifications/events` | One `snapshot` with `version` and `notifications` | None |
| `GET /v1/voice/events` | One `state` with `state` | None |

After its snapshot, the notification stream sends `upsert` and `remove` frames. Each frame's `version` is higher than the one before, but the numbers can skip, so compare versions rather than count them.
