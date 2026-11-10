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

The workspace has 26 crates under `crates/`. The `ev` binary is `ev-cli`:
it holds the terminal client and also links `ev-server`, so `ev serve`
runs the server from the same executable.

```mermaid
flowchart TD
    cli["ev-cli (the ev binary)"] --> server["ev-server"]
    cli --> client["ev-client"]
    view["ev-view and ev-view-*"] --> client
    view --> gui["ev-gui"]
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
| | `ev-voice` | Dictation and bounded local audio capture. |
| | `ev-dictation` | Computer-wide hold-to-talk dictation, hosted by the viewer on macOS. |
| Storage | `ev-store` | Host-owned stores: projects, volumes, durable memory, notifications. It never stores session state. |
| Providers | `ev-provider` | Model transports, machine credentials, and the Claude Code adapter. |
| Remote and VM | `ev-remote` | Worker bundles, SSH workers, pods, and tailnet discovery. |
| | `ev-vm` | Firecracker process and private disk lifecycle on Linux. |
| Viewer | `ev-view` | The macOS viewer application. |
| | `ev-view-document` | Markdown, images, diagrams, and file previews. |
| | `ev-view-editor` | The file editor. |
| | `ev-view-terminal` | The remote terminal presentation. |
| | `ev-view-ui` | Shared controls, theme, and instrumentation. |
| UI framework | `ev-gui` | ev's own UI framework. |
| | `ev-gui-layout` | Flexbox and block layout for `ev-gui`. |
| | `ev-gui-macros` | Procedural macros for `ev-gui`. |
| Diagrams | `ev-mermaid` | Mermaid diagrams parsed and laid out into a plain scene. |
| | `ev-visuals` | Preparation of a bounded SVG subset. |
| | `ev-validate` | Validation of the diagram fences in a Markdown message, without a window. |

[check-crates.sh](../scripts/check-crates.sh) runs as part of `make check`
and fails when a crate reaches an ev crate outside its allowed set:

| Crate | May depend on these ev crates |
| --- | --- |
| `ev-protocol` | none |
| `ev-client` | `ev-protocol` |
| `ev-gui` | `ev-gui-*` only |
| `ev-view-ui` | `ev-mermaid`, `ev-gui*` |
| `ev-view-editor`, `ev-view-terminal` | `ev-view-ui`, `ev-mermaid`, `ev-gui*` |
| `ev-view-document` | `ev-view-editor`, `ev-view-ui`, `ev-client`, `ev-protocol`, `ev-mermaid`, `ev-visuals`, `ev-validate`, `ev-gui*` |
| `ev-dictation` | `ev-voice`, `ev-provider`, `ev-protocol` |

The consequence is that a client never links server code, and the reusable
viewer crates never link the application. `ev-session` does depend on
`ev-client`, because a session on one server can run child sessions on
another. See [Viewer overview](ev-view/README.md) and
[UI framework overview](ev-gui/README.md) for those two subtrees, and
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
unloaded journals; they are a cache derived from the files.

### The journal file

[journal.rs](../crates/ev-session/src/journal.rs) owns the file. It
creates journals with mode `0600`, refuses symlinks, and takes an
exclusive file lock, so one process writes a journal at a time; a second
writer gets `session journal already has a writer`. Every append is one
write followed by a sync, and only then does the caller change state or
tell anyone. Records that one step admits together, such as the opening of
a turn, share one write and one sync.

A journal holds at most 64 MiB. Records that end work, such as `turn.end`
and the results that close open tool calls, may use 1.25 MiB of headroom
past that, so a full session can still end its turn cleanly.

## The life of a turn

```mermaid
sequenceDiagram
    participant C as Client
    participant H as ev-server
    participant S as Session owner
    participant J as Journal
    participant P as Provider
    C->>H: POST /v1/sessions/{id}/commands
    H->>S: submit(client, input)
    S->>J: append "input"
    H-->>C: {"seq": N}
    S->>J: append "turn.start" and user "message"
    S->>P: complete(request)
    P-->>S: text deltas
    S-->>C: live "text" frames
    S->>J: append assistant "message"
    S->>J: append tool "message" per result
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
   publishes it. If the fold refuses the event, nothing is written. The
   handler answers `{"seq": N}`, the journal length after the command.
   That answer means the input is accepted, not that the turn ran.
4. **Turn start.** `start_turn` in
   [runtime.rs](../crates/ev-session/src/runtime.rs) appends `turn.start`
   and the queued input as a user `message` in one write, then starts a
   worker thread for the turn and releases the mutex.
5. **Model loop.** `run_loop` runs on the worker, outside the mutex. Each
   round delivers steering input, builds the request from the state,
   compacts the conversation when it nears the model's context window,
   and calls the provider. Text arrives as deltas, which the session
   sends to subscribers as live `text` frames. The complete reply becomes
   one assistant `message` event.
6. **Tools.** For each tool call in the reply, `calls` asks the tool for
   its effect. In the `ask` permission mode an effect appends an
   `approval` event and waits for a `decision`; `full-access` skips the
   wait. Up to 4 consecutive calls that only read run in parallel. Each result
   becomes a `message` event with role `tool`, and the loop calls the
   model again.
7. **Turn end.** When a reply has no tool calls, `end_turn` appends
   `turn.end` with the status `done`, `interrupted`, or `error` and the
   usage. If more input is queued, the next turn starts.

Subscribers follow with `GET /v1/sessions/{id}/events?after=N`, handled in
[stream.rs](../crates/ev-server/src/stream.rs). The response is
newline-delimited JSON: first the journal lines after cursor `N`, byte for
byte as stored, then one `live` frame with the controller, activity, and
partial text, then each new record as it is published. Live frames
(`status`, `text`, `live`, `control`, `ping`, `child.activity`) have no
`seq`, are never stored, and may be missed. A quiet stream carries a
`ping` every 15 seconds. Each subscriber has a queue of 1024 frames. The
session drops a subscriber whose queue cannot take a journal record, and
the stream attaches again from the cursor after the last record it sent,
so a follower never misses or repeats a record.
[HTTP API](http-api.md) describes the stream from the client's side.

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
writes the same bytes again, and then ends the turn.

## Where to start reading

| To change | Start in | Then |
| --- | --- | --- |
| Add a core tool | [schemas.rs](../crates/ev-tools/src/schemas.rs) for its schema, [lib.rs](../crates/ev-tools/src/lib.rs) for `effect`, `read_policy`, and execution | [labels.rs](../crates/ev-view/src/tools/labels.rs) for the viewer's verb; [Tools](tools.md) |
| Add an optional tool (browser, desktop, MCP) | `ToolExtension` in [lib.rs](../crates/ev-tools/src/lib.rs) and [integrations.rs](../crates/ev-tools/src/integrations.rs) | `toolset` in [runtime.rs](../crates/ev-session/src/runtime.rs), which assembles a session's tools |
| Add a session command | `Command` in [command.rs](../crates/ev-protocol/src/command.rs) | `command` in [sessions.rs](../crates/ev-server/src/sessions.rs), a `Session` method in [lib.rs](../crates/ev-session/src/lib.rs), and [HTTP API commands](http-api-commands.md) |
| Add an event type | The type name and payload field in [event.rs](../crates/ev-protocol/src/event.rs) | `apply_with` in [state.rs](../crates/ev-protocol/src/state.rs), `validate` in [authority.rs](../crates/ev-protocol/src/authority.rs), and `fold` in [transcript.rs](../crates/ev-protocol/src/transcript.rs) |
| Add an HTTP route | The table in [routes.rs](../crates/ev-server/src/routes.rs) | A method in [ev-client](../crates/ev-client/src/lib.rs), a test in [tests.rs](../crates/ev-server/src/api/tests.rs), and [HTTP API routes](http-api-routes.md) |
| Change the CLI | `USAGE` in [main.rs](../crates/ev-cli/src/main.rs) and the dispatch in [app.rs](../crates/ev-cli/src/app.rs) | [args.rs](../crates/ev-cli/src/args.rs) for flags; [Sessions](sessions.md) |
| Change the turn loop | `run_loop` in [runtime.rs](../crates/ev-session/src/runtime.rs) | [tests.rs](../crates/ev-session/src/tests.rs) |
| Change the viewer | [Viewer internals](ev-view/architecture.md) | [Build, test, and measure the viewer](ev-view/development.md) |
| Change diagram rendering | [Diagrams](diagrams.md) | |
