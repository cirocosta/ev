# Architecture

This page is the map to read before you open the code. ev is a coding
agent whose sessions run on a server: the server owns each session and
records it in an append-only file, and the terminal client and the desktop
viewer only send requests and show the events that come back. The page
covers the crates, the session model, what happens during one turn, and
what the server does after a crash. A turn is one run of the model loop,
from an input until the model stops calling tools.

The rules that a change must follow are in
[CONTRIBUTING.md](../CONTRIBUTING.md). This page explains the structure
those rules protect.

## Crate map

The workspace has 27 crates under `crates/`. The `ev` binary is `ev-cli`:
it holds the terminal client and also links `ev-server`, so `ev serve`
runs the server from the same executable.

```mermaid
flowchart TD
    cli["ev-cli (the ev binary)"] --> server["ev-server"]
    cli --> client["ev-client"]
    desk["ev-desk (the ev-view binary)"] --> client
    server --> session["ev-session"]
    session --> work["ev-tools, ev-provider, ev-store, ev-remote"]
    session --> protocol["ev-protocol"]
    client --> protocol
```

| Layer | Crate | What it holds |
| --- | --- | --- |
| Protocol and client | `ev-protocol` | Event and command types, the folds that check them, and the transcript view model. It does no I/O. |
| | `ev-client` | A blocking client of the server's HTTP API, over the local socket or TCP. |
| | `ev-cli` | The terminal client, argument parsing, and the composition of the `ev` executable. |
| Server and session | `ev-server` | The HTTP boundary, the route table, and the local daemon lifecycle. |
| | `ev-session` | Session ownership, journals, the turn loop, recovery, and cursor subscriptions. |
| Tools and integrations | `ev-tools` | The native tools (files, shell, search, code mode) and background processes. |
| | `ev-browser` | A Chrome browser that a session starts on first use. |
| | `ev-computer` | Native desktop control. |
| | `ev-mcp` | Model Context Protocol (MCP) clients, their configuration, and trust. |
| | `ev-voice` | Voice: the realtime voice conversation with a session (WebRTC media, its controller, and the one-per-server attachment), speech transcription for dictation, and bounded local audio capture. |
| | `ev-dictation` | Computer-wide hold-to-talk dictation, hosted by the viewer on macOS. |
| Storage | `ev-store` | Host-owned stores: projects, volumes, durable memory, notifications. It never stores session state. |
| Providers | `ev-provider` | Model transports, machine credentials, and the Claude Code adapter. |
| Remote and VM | `ev-remote` | Worker bundles, SSH workers, pods, and tailnet discovery. |
| | `ev-vm` | Firecracker process and private disk lifecycle on Linux. |
| Viewer | `ev-desk` | The macOS viewer application, whose binary is named `ev-view`: window, sidebar, tabs, feed, composer, panels, and policy. |
| | `ev-ui` | The toolkit: frame scheduling, layout, widgets, focus and key dispatch, virtual lists. |
| | `ev-live` | The viewer's data plane: connections, follows, folding, the row model, and snapshots. It never draws. |
| | `ev-draw`, `ev-host` | Text shaping, display chunks, and the Metal and headless renderers; the OS layer (run loop, windows, input, clipboard). |
| | `ev-raster`, `ev-fonts` | Image, SVG, and Mermaid rasterizing for worker threads; the bundled IBM Plex fonts as bytes. |
| | `ev-gauge`, `ev-edit` | The perf harness (cases, counting allocator, baselines); the text buffer, highlighting, and editor widget, not used by `ev-desk` yet. |
| Diagrams | `ev-mermaid` | Mermaid diagrams parsed and laid out into a plain scene. |
| | `ev-visuals` | Preparation of a bounded SVG subset. |
| | `ev-validate` | Validation of the diagram fences in a Markdown message, without a window. |

[check-crates.sh](../scripts/check-crates.sh) runs as part of `make check`
and fails when a crate reaches an ev crate outside its allowed set:

| Crate | May depend on these ev crates |
| --- | --- |
| `ev-protocol` | none |
| `ev-client` | `ev-protocol` |
| `ev-gauge`, `ev-fonts` | none |
| `ev-raster` | `ev-mermaid`, `ev-visuals` |
| `ev-draw` | `ev-gauge`, `ev-raster`, `ev-fonts`, `ev-mermaid`, `ev-visuals` |
| `ev-host` | `ev-gauge` |
| `ev-ui` | `ev-draw`, `ev-host`, `ev-gauge`, `ev-raster`, `ev-mermaid`, `ev-visuals` |
| `ev-live` | `ev-client`, `ev-protocol`, `ev-gauge` |
| `ev-edit` | `ev-ui`, `ev-draw`, `ev-host`, `ev-gauge` |
| `ev-dictation` | `ev-voice`, `ev-provider`, `ev-protocol` |

`ev-desk` has no rule and may depend on any crate. A client never links
server code, `ev-live` never links drawing code, and the reusable viewer
crates never link the application. `ev-session` does depend on `ev-client`,
because a session on one server can run child sessions on another. See [ev-desk architecture](ev-desk/README.md) for how the
viewer is built, [Viewer overview](ev-view/README.md) for what it does, and
[Diagrams](diagrams.md) for the last group.

## The session model

A session is its journal: one file, `<state>/sessions/<id>.jsonl`, with
one JSON object per line. The state directory is `$EV_STATE`, or
`~/.local/state/ev` when that variable is unset. Each line is an event
with a sequence number `seq` that starts at 1 and grows by 1, a `time`, a
`type`, and one payload field for that type. The first event of every
journal is `session`. [event.rs](../crates/ev-protocol/src/event.rs)
defines the `Event` struct and the type names.

```json
{"seq":7,"time":"2026-10-18T22:21:56.587848+02:00","type":"turn.start","turn_start":{"id":"..."}}
```

This line is an example of the shape, not captured output.

Nothing else stores session state. The server builds what it knows about a
session by folding the journal's events in order, and so does every
client. There are two folds, and both live in `ev-protocol` so that they
cannot drift apart:

- `State` in [state.rs](../crates/ev-protocol/src/state.rs) is the shared
  fold: the open turn, the input queue, the pending approval or question,
  the plan, settings, and usage. It refuses an event that breaks a
  transition and steps over an event type it does not know, because that
  type comes from a newer server.
- `AuthoritativeState` in
  [authority.rs](../crates/ev-protocol/src/authority.rs) is the server's
  strict fold. It contains a `State` as its `view`, adds checks that only
  the server makes (workspace readiness, archive and delete rules, mail,
  code-mode call pairing), and keeps the complete messages that the next
  model request sends.

`Transcript` in [transcript.rs](../crates/ev-protocol/src/transcript.rs)
is the view model. It groups events into turns, puts each tool call next
to its result, and is built one event at a time, so a live session only
appends to it. It contains a `State` too. What a viewer adds on top, such
as scroll position or an expanded card, is presentation and has no
authority.

There are no snapshots. A snapshot would be a second record that can
disagree with the journal after a crash, and the fold already answers
every question a snapshot would. The server loads a session by reading
its journal through the fold, unloads it after 10 minutes without use
(`UNLOAD_AFTER` in [unload.rs](../crates/ev-session/src/unload.rs)), and
loads it again on the next request. The session listing keeps summaries of
unloaded journals; they are a cache derived from the files. It also keeps
the ids of the journals in the sessions directory while the directory's
modification time stands. That time comes from a coarse clock, so the
server notes each journal it creates, forks, or deletes in the kept ids,
and reads the directory again while such a change is in flight. A
session's journal is listed once its creation returns. A journal another
process adds or removes shows within two seconds, and `GET /v1/sessions`
may answer from its own cache for up to a minute (`MAX_AGE` in
[listing.rs](../crates/ev-server/src/listing.rs)).

### Event types

These are the `type` values a journal can hold. The payload field has the
same name with `.` replaced by `_`, except `archive.review`, whose field
is `review`.

| Type | Meaning |
| --- | --- |
| `session` | First record: id, directory, settings, and what the session is (child, fork, volume, pod) |
| `workspace_base` | The source commit pinned for a managed workspace; no current code path writes it |
| `workspace_ready` | The session's volume is filled and any pod started; carries the instructions and skill catalog found there |
| `workspace_error` | Preparing the volume failed |
| `pod.restart` | The pod was gone and the server started another from the session's volume |
| `project.association` | The session moved to another work project |
| `settings` | Provider, model, or effort changes from the next turn on |
| `meta` | A person's edit of the session's title or other naming fields |
| `planning` | Plan mode changed, without starting a turn |
| `goal` | A goal was set, edited, paused, resumed, cleared, or audited |
| `input` | Input accepted, to steer the running turn or to queue |
| `discard` | Queued input that will not run |
| `turn.start`, `turn.end` | A turn opened; a turn closed with its status and usage |
| `prompt` | The exact instructions and tool specifications of a turn |
| `message` | One user, assistant, or tool message |
| `thinking` | Readable reasoning from the provider, kept out of the conversation: `delta` records with the text of one or more provider deltas, then an `end` record for the segment |
| `approval`, `decision` | A tool call waits for permission; the answer |
| `question`, `answer` | An `ask` call waits for the reader; the answer |
| `compact.attempt`, `compact` | A compaction started or finished; the summary that replaces older messages |
| `codemode.call`, `codemode.result` | A tool call that a code-mode program made, and its result; neither enters the model conversation |
| `shell.lifecycle` | A shell process started, was asked to stop, or exited, as the server measured it |
| `file.edit` | A person saved a file from a client, as opposed to a model tool call |
| `diagram.repair` | Harness feedback about a diagram block that failed validation |
| `delegation`, `delegation.budget` | A change to a subagent task; a reservation against the subagent budget |
| `mail`, `mail.sent` | Mail received from another session, which never starts a turn; the outbox record of mail about to be delivered |
| `memory` | A person's change to one of the session's memory facts |
| `voice` | A voice attachment started or ended, or a final line was spoken |
| `observation` | The label routine's title, summary, and milestones, with the model call that produced them |
| `bug.report` | A step of a bug report made from the session |
| `fork.created`, `fork.origin` | In the origin, a receipt that a fork exists; in the fork, the boundary after the inherited history |
| `close` | The session closed |
| `archive`, `archive.review` | The archive's workspace choice and whether cleanup finished; the reviewed summary |
| `delete` | Deletion started; the journal file is removed last |

Two more types, `companion.exchange` and `companion.boundary`, appear
only in the label routine's own journals under `sessions/companions/`.
The live frame types are listed under [The life of a turn](#the-life-of-a-turn).

### The journal file

[journal.rs](../crates/ev-session/src/journal.rs) owns the file. It
creates journals with mode `0600`, refuses symlinks, and takes an
exclusive file lock, so one process writes a journal at a time; a second
writer gets `session journal already has a writer`. Every append is one
write followed by a sync, and only then does the caller change state or
tell anyone. Records that one step admits together, such as the opening of
a turn, share one write and one sync. A code-mode nested call is two
records, `codemode.call` before it runs and `codemode.result` after, so
it costs two syncs; the `codemode.call` rows of `make server-perf`
measure it.

A synced record survives a crash of ev and of the operating system. On
Linux the sync is `File::sync_all`. On macOS it is plain `fsync` and not
`F_FULLFSYNC`, which would cost milliseconds per record, so the drive may
lose its last acknowledged writes when power fails. A file edit by a
tool goes through `atomic_write` in
[files.rs](../crates/ev-tools/src/files.rs): it writes a temporary file
beside the target and renames it over the target. It syncs neither the
file nor the directory, so the journal record of the edit is synced and
the edited file may not be.

A journal holds at most 64 MiB. Records that end work, such as `turn.end`
and the results that close open tool calls, may use 1.25 MiB of headroom
past that, so a full session can still end its turn cleanly.

The server always keeps duration histograms and serves them at
`GET /v1/server/timing`: `journal_sync`, each journal sync; `lock_wait`,
the time threads blocked on a contended lock taken through the session
crate's `lock` helper, each session's own included; and `requests`, per
route, from reading a request's head to its handler's response being
ready ([api.rs](../crates/ev-server/src/api.rs)): server processing,
without compression or socket writes, once per stream. Each has 24
buckets that double from 1 us: `counts` holds one per bucket, `upper_ns`
the exclusive upper edge of every bucket but the last, which starts at
2^32 ns (about 4.3 s). They do not count a condvar re-acquire inside a
timed wait, or syncs outside the journal, such as blobs and stores.

The same route splits each turn thread's time into model, tools, a person,
journal, lock waits and the rest: per loaded session up to the reading,
and in total as each regime ends. The split cannot see work a turn hands
to other threads, such as parallel reads, code-mode readers, the shell
waiter and request handlers: that time goes to the regime the turn
thread is in while it waits. A subagent wait inside a tool call counts
as tools. Model time includes the hosted Claude Code runtime's run.

The route also counts, per loaded session and in total, what the
session's subscribers lost (see [The life of a
turn](#the-life-of-a-turn)): `dropped`, transient frames a full queue
could not take; `removed`, subscribers removed because a full queue
could not take a record or `live` frame; and `reattached`, event streams
that attached again to a loaded session within their response. Each
session row lists its subscriptions, by id, with the same counts of
their own; there `removed` is 1 once the session removed it, and
`reattached` counts its stream's attaches again before it. Each number
is a count read as it stands. The total keeps the counts of sessions
that have gone, even while something still holds them.

`METRICS` in [timing.rs](../crates/ev-protocol/src/timing.rs) declares
every metric the route reports; serializing an undeclared key fails the
build, and a test holds the [table](http-api-routes.md#timing-metrics)
to the declarations.

## The life of a turn

```mermaid
sequenceDiagram
    participant C as Client
    participant S as Session owner
    participant J as Journal
    participant P as Provider
    C->>S: command "input.submit"
    S->>J: append "input"
    S->>J: append "turn.start" and the user message
    S-->>C: {"seq": N}
    S->>P: complete(request)
    P-->>S: text deltas, then the reply
    S->>J: append assistant and tool messages
    S->>J: append "turn.end"
    J-->>C: every record, by cursor
```

1. **Request.** A client posts a command, for example `input.submit`, to
   `POST /v1/sessions/{id}/commands`. `execute` in
   [api.rs](../crates/ev-server/src/api.rs) authenticates the caller,
   matches the route in [routes.rs](../crates/ev-server/src/routes.rs)
   before it reads the body, and runs the handler on the blocking pool.
   `command` in [sessions.rs](../crates/ev-server/src/sessions.rs) decodes
   the body into `Command` from
   [command.rs](../crates/ev-protocol/src/command.rs), which refuses
   unknown fields.
2. **Owner.** `Manager` in [lib.rs](../crates/ev-session/src/lib.rs) maps
   ids to loaded sessions and loads one from its journal on demand. Each
   `Session` has one owner: a mutex around its `Inner`, which holds the
   journal, the `AuthoritativeState`, the controlling client, and the
   subscribers. Every state change of the session happens under that
   mutex.
3. **Append.** `Session::append` prepares the event against the current
   state, writes and syncs the line, applies the prepared event, and then
   publishes it. If the fold refuses the event, nothing is written.
4. **Turn start.** `Session::submit` then calls `start_turn` in
   [runtime.rs](../crates/ev-session/src/runtime.rs). It starts nothing
   when a turn runs, the session is closed, stopping, saving, or broken,
   compaction is paused, or nothing is queued to run. Otherwise it
   appends `turn.start` and the queued input as a user `message` in one
   write, starts a worker thread for the turn, and releases the mutex.
   A compaction request is written as a `discard` instead, and its
   worker compacts once and asks the model nothing.
   A fork or changed settings adds exact harness notice text to `turn.start`.
   The authority projects that explicit text before the turn's messages;
   legacy starts add nothing, preserving recorded compaction offsets.
   Settings captured here apply for the whole turn. Mid-turn changes wait
   for the next turn. Compacted notices remain as historical instructions.
   The handler then reads the session's last `seq` and answers
   `{"seq": N}`. N is at least the `seq` of the input's record, and may
   include records that the turn thread or other clients appended since.
   The answer means the input is accepted, not that the turn ran.
5. **Model loop.** `run_loop` runs on the worker, outside the mutex. Each
   round delivers steering input, builds the request from the state,
   compacts the conversation when it nears the model's context window
   (see [Compaction](#compaction)), and calls the provider. Text arrives
   as deltas, which the session sends to subscribers as live `text`
   frames. The complete reply becomes one assistant `message` event.
   Reasoning has no live frame: subscribers read it from `thinking`
   records. The session journals the first reasoning delta of a burst at
   once and buffers the text that follows. It journals the buffer, in
   records of at most 4096 bytes, when a delta arrives 200 ms or more
   after the buffer was last journaled, or when the buffer holds 4096
   bytes. No timer runs: text that arrives inside the window waits for
   the next reasoning delta or for the end of the segment, where it is
   journaled before the segment's `end` record. Until then subscribers
   do not see that text, and a crash loses it. Buffered text that the
   journal's size limit refuses is cut, and the `end` record says
   `truncated`.
6. **Tools.** For each tool call in the reply, `calls` asks the tool for
   its effect. In the `ask` permission mode an effect appends an
   `approval` event and waits for a `decision`; `full-access` skips the
   wait, and `read-only` fails the call without either. Up to 4 consecutive calls that only read run in parallel. Each result
   becomes a `message` event with role `tool`, and the loop calls the
   model again.
7. **Turn end.** When a reply has no tool calls, the loop validates the
   reply's diagram fences (see [Diagrams](diagrams.md)) and returns.
   `end_turn` appends `turn.end` with the status `done`, `interrupted`,
   or `error` and the usage. If more input is queued, the next turn
   starts.

Subscribers follow with `GET /v1/sessions/{id}/events?after=N`, handled in
[stream.rs](../crates/ev-server/src/stream.rs). The response is
newline-delimited JSON: first the journal lines after cursor `N`, byte for
byte as stored, then one `live` frame with the controller, activity, and
partial text, then each new record as it is published. Live frames
(`status`, `text`, `live`, `control`, `ping`, `child.activity`) have no
`seq`, are never stored, and may be missed. A stream carries a `ping`
every 15 seconds, the first after 7.5 to 15 seconds: `heartbeat` draws
that wait for each stream, so the streams of followers that return
together to a restarted server do not ping together. The clients spread
that return too; see [Event streams](http-api.md#event-streams). Each
subscriber has a queue of 1024 frames. A full queue drops transient
frames. The session removes a subscriber whose queue cannot take a
journal record or a `live` frame, and the stream attaches again from the
cursor after the last record it sent, so a follower never misses or
repeats a record. Before that attach the stream sends a `ping` that
names the reason, `slow`, and the transient frames missed: a plain
keep-alive to clients that predate it. `publish` in
[lib.rs](../crates/ev-session/src/lib.rs) counts frames dropped and
subscribers removed only when a queue is full, under the session lock
it already holds, and the stream counts each attach again. A queued
frame and a received one cost nothing more. `GET /v1/server/timing`
serves the counts.
[HTTP API](http-api.md) describes the stream from the client's side.

### Compaction

Compaction replaces the older part of the conversation with a summary so
that the next request fits the model's context window. It runs inside the
turn loop, in `compact` in
[runtime.rs](../crates/ev-session/src/runtime.rs), in two cases: before a
request whose estimated size reaches the provider's threshold, and once
after a request that the provider refuses for its context limit. The
threshold comes from the provider's `context_budget`, or from the model
catalog in [catalog.rs](../crates/ev-provider/src/catalog.rs). A third
case, `compact_on_request`, runs for an input with `compact`: it skips
the threshold and ends the turn without a model request.

The loop appends a `compact.attempt` event with phase `started`, calls
the provider's `compact`, and appends a second `compact.attempt` with
phase `finished`. A provider without native compaction returns
`CompactionUnsupported`, and the loop asks the same model for a summary
with `complete` instead. On success the loop appends one `compact` event
that holds the summary and the index of the first message that stays. The
latest messages stay, together with the tool calls their results answer.
The journal keeps every earlier record: `compact` changes what the fold
sends to the model, not what is stored. An attempt has a deadline of 30
minutes (`COMPACTION_DEADLINE`). A failed attempt ends the turn with
`compaction failed: ...` and, unless the reader requested it, pauses
the session. [Context](context.md) describes compaction from
the user's side.

### Providers

A provider adapter is an implementation of the `Provider` trait in
[lib.rs](../crates/ev-provider/src/lib.rs): `complete` sends one request
and reports text and reasoning through a progress callback, and `compact`
and `context_budget` are optional. `Factory::provider_with_cancel` in the
same file selects the implementation from the connection's `adapter`
setting: `codex` uses [codex.rs](../crates/ev-provider/src/codex.rs), and
`chat`, `router`, and `openrouter` use
[chat.rs](../crates/ev-provider/src/chat.rs). To add an adapter, implement
the trait and add a branch there; `run_loop` needs no change.

The `claude` adapter is the exception. The Claude Code CLI runs its own
tool loop, so `run_loop` hands the whole turn to `run_claude` in
[hosted.rs](../crates/ev-session/src/runtime/hosted.rs), which records
the CLI's messages and routes its approvals through the session.
[Providers](providers.md) covers the settings.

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
| Queued input that no turn took | `discard` with `the server restarted before this input ran` |
| A goal with status `working` | `goal` with action `pause` and `The server restarted; inspect the current state before resuming` |

The server does not resume the model call or rerun a tool. A tool may
have changed files before the crash, and the journal cannot know. The
recorded result says so, and the next turn starts from that evidence.

A failed write while the server runs takes a similar path. The session
keeps the exact bytes of the uncertain write, refuses further appends
with `session journal needs recovery before another write`, and cancels
the turn. The next command that changes the session calls
`repair_storage`, which truncates the file to its last known length,
writes the same bytes again, and then ends the turn. One case differs:
when the uncertain write was the opening of a turn, that turn never ran,
so the repair runs it.

## Where work runs

A contributor must know which thread a piece of code runs on, because the
session mutex must never be held across slow work.

| Work | Where it runs |
| --- | --- |
| HTTP handlers | Tokio's blocking pool, at most 256 at once (`BLOCKING_HANDLERS` in [api.rs](../crates/ev-server/src/api.rs)). Streams and a few routes marked `Async` in the route table run on the async runtime. |
| A turn | One worker thread per running turn, started by `run_turn` in [runtime.rs](../crates/ev-session/src/runtime.rs). Parallel read-only tool calls use scoped threads of that worker. |
| Periodic work | One thread named `ev-background`, started by `Background::start` in [background.rs](../crates/ev-session/src/background.rs). It wakes 15 to 30 seconds after each pass, a wait it draws each time so that servers started together do not pass together. A pass unloads idle sessions, resumes bug reports, and runs the routines that call a model outside a turn: session labels, memory consolidation, and goal audits. |
| Memory sync between servers | A second thread, `ev-memory-sync`, started only when the server has durable memory and can discover peers. |
| A running shell | Two threads, started by `Process::spawn_tracked` in [shell.rs](../crates/ev-tools/src/shell.rs): `ev-shell-output` reads the merged output and `ev-shell-wait` waits for the command to exit. Each sleeps until its event: output, the exit, or a stop, which wakes the reader through a pipe. A quiet shell costs no wakeups. |
| A stdio MCP server | One thread, `ev-mcp-read`, started by `Process::spawn` in [transport.rs](../crates/ev-mcp/src/transport.rs). It sleeps until the server writes or the connection stops, and while its queue is full, until a call reads from it. A call waiting for a reply or for room in the server's input checks its cancel flag every 25 ms, because that flag has no wake. |

Constructing a `Manager` starts no periodic work; `ev serve` calls
`Background::start`. A test that needs one background pass calls
`Background::tick`.

## Tests

[CONTRIBUTING.md](../CONTRIBUTING.md) lists the commands. This section
says where the fixtures are.

No test in the default suite calls a real model. `Config::runtime` in
[lib.rs](../crates/ev-session/src/lib.rs) takes a `RuntimeFactory`, and
when it is set the turn loop asks it for the provider instead of reading
provider settings. `Script` in
[tests.rs](../crates/ev-session/src/tests.rs) is the usual fake: you
queue the assistant messages it must return, including tool calls, and
then read back the requests it received. `fixture` in the same file
creates a `Manager` and one session in a temporary directory. Tests for
one topic live in a file under
[tests/](../crates/ev-session/src/tests), and narrower fakes sit beside
the code they test, for example the compaction providers at the end of
`runtime.rs`.

Server tests call the router in process. `fixture` in
[tests.rs](../crates/ev-server/src/api/tests.rs) builds an `App` over a
temporary state directory, and
[http-v9.json](../crates/ev-server/tests/fixtures/http-v9.json) records
requests and the responses they must produce for API version 9
(`ev_protocol::API`). Journal tests inject write and sync failures
through `FaultFile` in [journal.rs](../crates/ev-session/src/journal.rs).
Fold tests are under [tests/](../crates/ev-protocol/tests) in
`ev-protocol`. Tests named `bench_server_*` are ignored by default and
run with `make server-perf`. Each prints time and allocations per event;
with `EV_PERF_COUNTS=1` it also prints syncs, read and write calls, and
voluntary context switches per event.

## Where to start reading

| To change | Start in | Then |
| --- | --- | --- |
| Add a core tool | [schemas.rs](../crates/ev-tools/src/schemas.rs) for its schema, [lib.rs](../crates/ev-tools/src/lib.rs) for `effect`, `read_policy`, and execution | [tools.rs](../crates/ev-live/src/row/tools.rs) for the viewer's verb; [Tools](tools.md) |
| Add an optional tool (browser, desktop, MCP) | `ToolExtension` in [lib.rs](../crates/ev-tools/src/lib.rs) and [integrations.rs](../crates/ev-tools/src/integrations.rs) | `toolset` in [runtime.rs](../crates/ev-session/src/runtime.rs), which assembles a session's tools |
| Add a session command | `Command` in [command.rs](../crates/ev-protocol/src/command.rs) | `command` in [sessions.rs](../crates/ev-server/src/sessions.rs), a `Session` method in [lib.rs](../crates/ev-session/src/lib.rs), and [HTTP API commands](http-api-commands.md) |
| Add an event type | The type name and payload field in [event.rs](../crates/ev-protocol/src/event.rs) | `apply_with` in [state.rs](../crates/ev-protocol/src/state.rs), `validate` in [authority.rs](../crates/ev-protocol/src/authority.rs), and `fold` in [transcript.rs](../crates/ev-protocol/src/transcript.rs) |
| Add an HTTP route | The table in [routes.rs](../crates/ev-server/src/routes.rs): each row gives the method, the path, who may call it, the body limit, and the handler | A method in [ev-client](../crates/ev-client/src/lib.rs), a test in [tests.rs](../crates/ev-server/src/api/tests.rs), and [HTTP API routes](http-api-routes.md) |
| Change the CLI | `USAGE` in [main.rs](../crates/ev-cli/src/main.rs) and the dispatch in [app.rs](../crates/ev-cli/src/app.rs) | [args.rs](../crates/ev-cli/src/args.rs) for flags; [Sessions](sessions.md) |
| Change the turn loop | `run_loop` in [runtime.rs](../crates/ev-session/src/runtime.rs) | [tests.rs](../crates/ev-session/src/tests.rs) and [Tests](#tests) |
| Add a provider adapter | `Provider` in [lib.rs](../crates/ev-provider/src/lib.rs) | [Providers](#providers) on this page |
| Change recovery | `Session::recover` and `repair_storage` in [lib.rs](../crates/ev-session/src/lib.rs) | The fault tests in [journal.rs](../crates/ev-session/src/journal.rs) |
| Change the viewer | [ev-desk architecture](ev-desk/README.md): design rules, crates, and threads | [Build, test, and measure](ev-desk/README.md#measuring-ev-gauge); [ev-live tool verbs](../crates/ev-live/src/row/tools.rs) |
| Change diagram rendering | [Diagrams](diagrams.md) | |
