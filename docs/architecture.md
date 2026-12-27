# Architecture

EV is a server-owned coding harness. The terminal, Desk and iOS submit
commands and render results; the session's server owns admission, execution
and the journal. Core tools execute on that same server, whether it is
local or remote.
For build and change workflows, see [Contributing](../CONTRIBUTING.md).

## Crate map

The `ev-cli` crate builds `ev`, linking the terminal client and
`ev-server` so the same executable can run `ev serve`. `ev-desk` builds
`ev-view`. The shared desktop toolkit comes from the pinned EV UI workspace;
the workspace [manifest](../Cargo.toml) identifies the revision.

| Layer | Owner |
| --- | --- |
| Wire, folds and transcript | [ev-protocol](../crates/ev-protocol/src/lib.rs); no session I/O |
| Rust clients | [ev-client](../crates/ev-client/src/lib.rs); blocking client and async transport, no server dependency |
| HTTP and daemon | [ev-server](../crates/ev-server/src/lib.rs); routes, authentication, transport and lifecycle |
| Session authority | [ev-session](../crates/ev-session/src/lib.rs); journals, turns, recovery and subscriptions |
| Execution | [ev-tools](../crates/ev-tools/src/lib.rs) and browser, desktop and MCP extensions; provider calls and credentials in [ev-provider](../crates/ev-provider/src/lib.rs) |
| Code-mode language | [ev-lisp](../crates/ev-lisp/src/lib.rs); compiler, virtual machine, recordings and [debugger](lisp.md), with no ev dependency. `ev-tools` adapts it into the `codemode` tool |
| Host state and remote servers | [ev-store](../crates/ev-store/src/lib.rs) owns projects, volumes, schedules and notifications, not session history; [ev-remote](../crates/ev-remote/src/lib.rs) handles SSH transports and worker bundles |
| Desktop | `ev-desk` owns presentation and policy; `ev-live` is its drawing-independent data plane; `ev-edit` is the document editor and preview |
| Native phone | [EvKit](../apps/ios/EvKit/Package.swift) owns wire and following; `EvMobile` owns UI, drafts, selection and audio |
| Visuals | `ev-mermaid` produces a scene, `ev-visuals` prepares a bounded SVG subset, `ev-validate` checks closed Markdown fences, and `ev-raster` performs CPU raster work |

Dependency checks live in [scripts/check-crates.sh](../scripts/check-crates.sh).
Local and remote server setup is described in [Remote](remote.md).

## Session ownership

A session's durable authority is one journal, `<state>/sessions/<id>.jsonl`
(`<state>` defaults to `~/.local/state/ev`, or `EV_STATE`). It starts
with `session`; every record has a contiguous `seq` starting at 1, a
`time`, a `type` and that type's payload. There is no second durable
session-state snapshot. Listings, client snapshots and retained rows are
projections, not another authority.

- `Manager` loads a journal on demand. Its loaded `Session` serializes
  authoritative mutation under the mutex around `Inner`. The owner
  validates an append, writes and syncs it, applies the event, then
  publishes it. It does not hold the session mutex across provider or tool work.
- [`State`](../crates/ev-protocol/src/state.rs) is the shared fold for
  turn, queue, pending approval/question, plan, settings and usage. It
  checks known transitions and can skip an unknown newer event.
- [`AuthoritativeState`](../crates/ev-protocol/src/authority.rs) owns
  stricter server invariants, including workspace readiness, archive and
  delete rules, mail and code-mode pairs. It keeps the complete conversation
  used for model requests. [`Transcript`](../crates/ev-protocol/src/transcript.rs)
  incrementally groups events into turns and pairs calls with results; it is
  not the model prompt. Scroll and card expansion have no server authority.

A journal ID alone does not prove a request still targets the same journal
life. Guarded commands name the incarnation and, when relevant, the turn
or revision the user saw. A durable receipt proves only the effect that
command promises, not that a later worker started. A timeout or generic
gateway conflict is not proof of refusal. Retries that need same-journal
deduplication keep their original identity and content. See [HTTP API](http-api.md).

[Ordinary session creation](../crates/ev-session/src/lifecycle/creation.rs)
checks retry identity for directory and general sessions. Manager reserves
the ID before preparing and publishing a new journal.

The manager's [listing methods](../crates/ev-session/src/listing.rs) serve
passive reads and route cache maintenance to the catalog.
The [session catalog](../crates/ev-session/src/catalog/mod.rs) projects
listing rows from loaded owners or folds dormant journals without loading,
repairing, or locking them for writing. Both paths use the same
[summary projection](../crates/ev-session/src/summary.rs). A durable deletion hides the row
before the journal is unlinked. A damaged journal can appear as a placeholder,
but strict reads still report the damage. A missing or damaged listing row
is not evidence that a lifecycle operation has no dependents.
[Lifecycle reads](../crates/ev-session/src/lifecycle/reads.rs) use cached links
only for the exact journal version, and otherwise read history without
opening a writer. Dependency checks and workspace owner checks fold to state
without collecting decoded records. Forks capture records to copy and
revalidate the exact journal prefix.
[Session loading](../crates/ev-session/src/load.rs) replays and recovers a
journal before publishing its owner. An ordinary load holds a reservation
for that ID; a fork or volume retry uses the operation fence before checking
its request identity. [Loaded owner bookkeeping](../crates/ev-session/src/loaded.rs)
registers and looks up live owners. It releases the owner map lock before
reading a session's state or notifying catalog and attachment readers.

When an idle owner [unloads](../crates/ev-session/src/unload.rs), the catalog
can reuse its final durable row for the exact journal version. Background
maintenance and [clean shutdown](../crates/ev-session/src/shutdown.rs)
persist disposable rows. Shutdown signals all loaded sessions before
waiting on any of them, and keeps each journal open through resource cleanup.
The cache is not part of the journal format; a missing or incompatible cache
costs refolds.
One manager writes the cache for a sessions directory.

The [HTTP listing](../crates/ev-server/src/listing.rs) separately caches the
encoded response. Its deadline cannot extend the catalog's earliest journal
or directory recheck, even when decorations change. A dormant point read
checks its journal's file identity instead of waiting for listing expiry.

[Fork history](../crates/ev-session/src/lifecycle/fork_history.rs) copies
the selected journal prefix into an independent branch. It keeps conversation
history without transferring authority over open work.
[Fork staging](../crates/ev-session/src/lifecycle/branch_stage.rs) owns the
private directory, attachment copy, and disk publication.
[Fork orchestration](../crates/ev-session/src/lifecycle/fork.rs) controls when
staging and publication can run, revalidates the source, and records retry
receipts.

[Session archive](../crates/ev-session/src/lifecycle/archive.rs) checks the
request and its approved review before replaying pending writes, then checks
admission again against the replayed state. An explicit owned-volume discard
is durable in the close receipt. It coordinates retirement and removal only
after [shared close settlement](../crates/ev-session/src/lifecycle/close.rs)
fences new work, settles the turn, and records close under the owner lock.
The manager verifies generation-specific creation ownership and other
workspace consumers under admission fencing; physical removal runs outside
that fence. Retried cleanup uses the recorded generation, not a live handle
that might now name a different volume. Journal/attachment history remains
readable independently of the workspace.
[Child cascade coordination](../crates/ev-session/src/lifecycle/cascade.rs)
validates the confirmed child set and fences new parent work while an
interrupt or archive stops owned children.

[Session deletion](../crates/ev-session/src/lifecycle/deletion.rs) writes a
tombstone before retiring files and unlinks the journal after removing blobs
and the companion file. A retry checks under the manager fence that it still
owns the same loaded session or tombstoned journal before removing anything.

[Workspace binding](../crates/ev-session/src/lifecycle/workspace.rs) checks
the recorded volume before use. Synchronous volume code uses this module's
bounded runtime bridge for async Git source acquisition.

[Session creation](../crates/ev-session/src/lifecycle/creation.rs) owns
admission and the first journal record. It allocates private
general directories for ordinary sessions and assistants without a project
only after admission determines that a session is new.

[Volume admission](../crates/ev-session/src/volumes.rs) owns the request
shape and resolves provider settings only for new sessions. Exact retries
reuse recorded settings instead of consulting the current provider config.

### Event types

These are the main journal event types. The payload field usually has
the same name with `.` replaced by `_`. For `archive.review`, the
field is `review`; for `question.async`, it is `async_question`.

| Type | Meaning |
| --- | --- |
| `session` | First record: id, directory, settings, and what the session is (child, fork, volume, assistant chapter) |
| `workspace_sources` | The pinned sources of a session that was recorded before them |
| `workspace_ready` | The session's volume is filled; carries the instructions and skill catalog found there |
| `workspace_error` | Preparing the volume failed |
| `workspace_retry` | Preparation began again; clears the error |
| `project.association` | A move between work projects, in journals from before labels; only replayed |
| `labels.set` | Guarded organizational label replacement; never changes execution or resources |
| `settings` | Provider, model, or effort changes from the next turn on |
| `meta` | A person's edit of the session's title or other naming fields |
| `planning` | Plan mode changed, without starting a turn |
| `goal` | A goal was set, edited, paused, resumed, cleared, completed, blocked, or limited; old audits still replay |
| `input` | Input accepted, to steer the running turn or to queue |
| `discard` | Queued input that will not run |
| `turn.start`, `turn.end` | A turn opened; a turn closed with its status and usage |
| `prompt` | The exact instructions and tool specifications of a turn |
| `message` | One user, assistant, or tool message |
| `thinking` | Readable reasoning from the provider, kept out of the conversation: `delta` records with the text of one or more provider deltas, then an `end` record for the segment |
| `approval`, `decision` | A tool call waits for permission; the answer |
| `question`, `answer` | An `ask` call waits for the reader; the answer |
| `question.async` | A nonblocking question was posted, changed by a reader operation, or interrupted before a turn took its reply |
| `compact.attempt`, `compact` | A compaction started or finished; the summary that replaces older messages |
| `codemode.call`, `codemode.result` | A tool call that a code-mode program made, and its result; neither enters the model conversation |
| `shell.lifecycle` | A shell process started, was asked to stop, or exited, as the server measured it |
| `file.edit` | A person saved a file from a client, as opposed to a model tool call |
| `diagram.repair` | Harness feedback about a diagram block that failed validation |
| `delegation`, `delegation.budget` | A change to a subagent task; a reservation against the subagent budget |
| `mail`, `mail.sent` | Mail received from another session, which never starts a turn; the outbox record of mail about to be delivered |
| `voice` | A voice attachment started or ended, or a final line was spoken |
| `observation` | The label routine's title, summary, and milestones, with the model call that produced them |
| `bug.report` | A step of a bug report made from the session |
| `fork.created`, `fork.origin` | In the origin, a receipt that a fork exists; in the fork, the boundary after the inherited history |
| `close` | The session closed |
| `archive`, `archive.review` | The archive's workspace choice and whether cleanup finished; the reviewed summary |
| `delete` | Deletion started; the journal file is removed last |

Two more types, `companion.exchange` and `companion.boundary`, appear
only in the label routine's own journals under `sessions/companions/`.
The live frame types are listed under [The life of a turn](#a-turn-and-its-followers).

### The journal file

[journal.rs](../crates/ev-session/src/journal.rs) creates journals with
mode `0600`, refuses symlinks and takes an exclusive writer lock. Records
that are admitted together (for example, a turn opening) share a single
write and sync. Code-mode nested calls have a record before execution and
a result after. A record on its own does not prove that a separate input
or external operation ran.

The session owner admits records in order against provisional state under
its lock and publishes them only after sync. Ordinary groups can commit an
admitted prefix when a later record is refused. Goal changes with a paired
input and responses with advisory reasoning require admission of the whole
group before any write. Neither policy is a crash-atomic transaction: an
uncertain write fences the session until repair, and crash recovery can
find a prefix of whole records.

Ordinary journals allow 64 MiB. [Assistant](sessions.md#the-assistant)
journals rotate at 48 MiB when idle and allow up to 128 MiB for work
in progress. Both reserve another 1.25 MiB for finalization.
The assistant outlives any one journal as a chain of sessions. Each header's `assistant` object gives the `chapter`, the
`previous` session, and an inherited `title`. Sync uses `File::sync_all` on
Linux and plain `fsync`, not `F_FULLFSYNC`, on macOS; do not promise
survival of acknowledged writes across power loss. An ordinary tool edit
uses a temporary file and rename, without syncing the file or directory.
The journal record and the workspace bytes have separate durability
contracts ([files.rs](../crates/ev-tools/src/files.rs)).

## A turn and its followers

1. [HTTP routing](../crates/ev-server/src/api.rs) authenticates and selects
   the route before reading the body. The [session handler](../crates/ev-server/src/sessions.rs)
   decodes a [typed command](../crates/ev-protocol/src/command.rs). Route
   access and wire semantics live in the [route reference](http-api-routes.md).
2. The owner admits the input. When eligible, `start_turn` records
   `turn.start` and its user message in one append and starts the worker.
   The session does not start another turn while busy, closing, saving,
   broken or paused for failed compaction. Each turn pins settings; a
   settings change takes effect next turn. Explicit fork/settings notices
   are projected from `turn.start`; old records without notice text add
   nothing, preserving recorded compaction offsets.
3. [`run_loop`](../crates/ev-session/src/runtime.rs) processes steering,
   builds the model request, compacts if needed and calls the provider
   outside the owner mutex. Assistant deltas are transient until the
   complete `message` is recorded. Readable reasoning is journaled as
   `thinking` delta/end, not part of the model conversation. After the
   first delta, it can buffer until the next delta, size limit or segment
   end; a crash can lose buffered text.
4. Tools run with full access. Up to four consecutive independent reads
   can run together. Tool results are journaled before the next
   model request. An EV-owned final answer can run
   [bounded diagram repair](../crates/ev-session/src/diagrams.rs); the
   original message stays in the journal.
5. `turn.end` records the status and usage. The next queued input may
   then run. The input response's sampled `seq` can include unrelated
   later records; it is not a completion receipt.

[Event streaming](../crates/ev-server/src/stream.rs) sends durable NDJSON
by cursor and transient frames without a `seq`. A subscriber's queue
holds 1,024 frames. It can drop transient frames; a blocked durable record
or live-state frame removes the subscriber. A passive HTTP follower also
detaches on a missed text delta. It reattaches after the last record it
sent, replays durable records and supplies fresh live state. A client
persists its **applied** durable cursor, not the last byte received, and
must not combine records across a changed lineage. See [HTTP API](http-api.md)
for client conventions and [route metrics](http-api-routes.md) for counters.

### Provider boundary and compaction

The [provider trait](../crates/ev-provider/src/lib.rs) exposes `complete`
and optional compaction and context-budget methods. The adapter factory
selects the transport from the connection's configuration. Claude Code is
different: [the hosted adapter](../crates/ev-session/src/runtime/hosted.rs)
hands it the whole turn, records its messages and responds to its tool-use callbacks.

Compaction changes what the model receives, never the older journal
records. It can run before a request reaches the provider threshold, once
after a context-limit rejection, or on an explicit compact-only input.
The runtime journals `compact.attempt` start and finish; unsupported
native compaction falls back to a summary request to the same model.
A successful `compact` pins the summary and first retained message,
preserving tool call/result boundaries. Failure ends the turn and pauses
automatic continuation when the compaction was not user-requested.

## Recovery

Recovery has no log of its own. When a session loads, `open_session`
reads the journal, folds it, and `Session::recover` appends the events
that close whatever the previous process left open.

Opening the file handles a crash during a write. A torn last line is
truncated. Damage before the end of the file is an error, and the session
does not load. Records that a crashed writer completed but did not sync
are synced before the server acts on them.

"Interrupted work" is whatever the folded state shows as open when no
process is doing it any more. After a restart, recovery appends:

| Open in the journal | What recovery appends |
| --- | --- |
| A shell process with no recorded end | `shell.lifecycle` with `the server restarted; process exit is unknown` |
| A tool call with no result | A failed tool `message`: `the turn was interrupted before a result was recorded; the outcome is unknown, check the state` |
| A pending approval or question | A `decision` that declines, or an `answer` with a reason |
| An open turn | `turn.end` with status `interrupted` and the error `the server restarted during this turn` |
| Queued input of a session recorded before its sources that has had no turn | Nothing; the input waits and preparation goes on unless it had failed |
| Other ordinary queued input that no turn took | `discard` with `the server restarted before this input ran`. A human shell command has its own unstarted reason. |
| A nonblocking reply that no turn took | `question.async` with kind `interrupted`; the saved attempt can be resumed explicitly |
| A goal with status `working` | `goal` with action `pause` and `The server restarted; inspect the current state before resuming` |

The server does not resume the model call or rerun a tool. A tool may
have changed files before the crash, and the journal cannot know. The
recorded result says so, and the next turn starts from that evidence.

If a running server cannot confirm a journal write, it keeps the exact
bytes of the pending record or group, fences further appends until repair,
and cancels any active turn worker.
[Journal recovery](../crates/ev-session/src/journal_write.rs)
truncates to the last known length, writes and syncs the same bytes,
then applies and publishes the repaired records in order.

Ordinary recovery can end an interrupted turn and discard interrupted
work. If the repaired write opened a turn that had not run, recovery can
start it instead. Journal-only replay publishes pending records without
starting workers, ending turns, or discarding inputs on its own. It can
still publish a turn end that was already part of the pending write.

- **Archive** uses journal-only replay for eligible pending records and
  rechecks archive admission against the replayed state before proceeding.
- **Labels** use journal-only replay only for a retry matching the first
  pending label edit. A nonmatching retry leaves the write pending.
- **Nonblocking questions** require a retry matching the first pending
  operation's question, operation ID, action, and origin before ordinary
  recovery can settle that receipt.
- **Blocking answers with takeover** can repair a
  matching first pending record only if the other kind of blocking prompt
  is not pending. Repair does not transfer control.

## Execution boundaries

| Work | Where |
| --- | --- |
| HTTP | Bounded blocking pool (256 handlers); streams and routes marked async run on Tokio. |
| Turns | One worker thread per active turn; parallel reads use its scoped threads. |
| Schedules | One worker thread for each schedule that can still run. See [schedules](http-api-routes.md#schedules). |
| Maintenance | `ev-background` resumes unfinished source preparations, unloads idle sessions, resumes bug reports and runs model-backed labels and goal audits. Constructing a Manager does not start it. |
| Shell and stdio MCP | Shell output and exit have separate waiting threads; stdio MCP has one reader. These are not the turn or UI threads. |
| Remote sessions | A full server on the selected machine owns the journal, provider calls and tool execution. Tools access that server's directory or ev-owned volume directly; no per-tool worker or workspace sync-back is involved. |

See [background.rs](../crates/ev-session/src/background.rs),
[shell.rs](../crates/ev-tools/src/shell.rs),
[transport.rs](../crates/ev-mcp/src/transport.rs) and [Remote](remote.md).

## Desk architecture

`ev-desk` owns the window, workbench, tabs, feed, composer and interaction
policy. `ev-ui` joins `ev-host` (windows, input and wakes) to `ev-draw`
(shaping, glyph atlas, display chunks and renderer). Neither host nor draw
depends on the other. The host is native; Desk runs on macOS with a Linux
preview. iOS has a separate native client; it shares the server contract,
not Desk's renderer. See [Desk](desk.md) and [iOS](ios.md).

| Owner | Performs | Does not do |
| --- | --- | --- |
| UI thread | OS events, hit testing, layout for the visible surface, choosing and encoding chunks | Fetch, fold, parse long text or block on I/O |
| `ev-live` runtime | Socket I/O, replay, transcript fold, row derivation, Markdown parsing and session directory | Draw or touch a window |
| Prepare pool | Shaping, line breaking, rasterization, image decode and display preparation | Hold a lock across a build |

`ev-live` **watches** the directory for session summaries and
**follows** only tabs and relevant children (plus recently closed tabs kept
warm). Each follow is a task, not a thread; long replay decoding goes to the
blocking pool. [The Hub](../crates/ev-live/src/lib.rs) exposes commands and
published slots. The UI reads the latest immutable snapshot by generation,
not a queue of every intermediate revision. Only subscribed visible slots
need to request a frame; wakes coalesce. Replaced snapshots can be retired
off the UI thread; the bounded retire queue can fall back to releasing a
handle on its caller, and its count is not a memory limit.

The persistent row tree shares unchanged nodes. A snapshot describes its
edits relative to the preceding generation; a reader that skipped one can
diff the shared trees. Rows keep identities across updates, including when
a partial becomes durable. Local folding is a view projection and does not
ask the runtime to re-fold the journal. Retained chunks keep geometry apart
from offsets, clips and opacity; scrolling should not rebuild stable text.
The goals are zero allocation in steady frames and no idle redraws, not a
claim that a headless test measures OS presentation.

Pane and resource identities survive tab moves. Deferred commands retain
their originating pane/resource identity; a stale origin must not redirect
to current focus. A hidden pane can still own keyboard input or an active
drag. Persistence stores the split tree, can restore the flat layout when
the tree is absent or invalid, preserves unknown fields/tabs on rewrite,
and backs up an unusable record.
See [panes.rs](../crates/ev-desk/src/panes.rs),
[pane_drag.rs](../crates/ev-desk/src/pane_drag.rs) and
[persist.rs](../crates/ev-desk/src/persist.rs).

## Verification map

- Session integration tests use the `RuntimeFactory` seam and a scripted
  provider, not a real model ([tests.rs](../crates/ev-session/src/tests.rs)).
  [Journal tests](../crates/ev-session/src/journal.rs) inject failed writes
  and syncs; [protocol tests](../crates/ev-protocol/tests) exercise the folds.
- [Router tests](../crates/ev-server/src/api/tests.rs) run in-process over
  temporary state; the [HTTP fixture](../crates/ev-server/tests/fixtures/http-v11.json)
  pins API v11 requests and responses. Desk uses
  [scripted-host integration tests](../crates/ev-desk/tests/desk) as well
  as native presentation and performance checks. See
  [Contributing](../CONTRIBUTING.md) for commands and measurement rules.
