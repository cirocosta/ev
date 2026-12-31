# Architecture

One server owns a session. The server runs turns and writes a journal.
Each client builds its own view by reading that journal and following new
events. Closing a terminal leaves the session on the server.

## Trace one question

Start with `ev ask 'Which edition does Cargo.toml specify?'` in a
[local session](quickstart.md). These are the steps for a new, ordinary
session with no other writers.

```mermaid
sequenceDiagram
    participant C as ev ask
    participant S as ev-server
    participant O as ev-session
    participant J as Journal
    C->>S: Create session and claim control
    S->>O: Create owner
    O->>J: Write session
    C->>S: Follow from sequence 0
    S-->>C: History, then live
    C->>S: Queue input
    S->>O: Check guards and input ID
    O->>J: Write and sync input
    S-->>C: Input receipt
    O->>J: Write turn.start and user message
    O->>O: Call model and tools
    O->>J: Write answer and turn.end
    S-->>C: Deliver events
```

The command and the event stream use separate connections. A client can
see the input on the stream before it receives the HTTP reply. Follow the
input ID to match the two.

1. [`ask` and `follow_turn`](../crates/ev-cli/src/app.rs) create the
   session, take control and wait for `live`. The CLI checks for work
   that arrived during replay before it submits the prompt.
2. [Server handlers](../crates/ev-server/src/sessions.rs) decode the
   request. [Input admission](../crates/ev-session/src/input.rs) runs
   under the session lock. A matching retry can recover the original
   receipt. Reusing the ID for different content fails.
3. [The writer](../crates/ev-session/src/journal_write.rs) appends and
   syncs records before applying them to the session and publishing
   them to readers. A receipt proves the server accepted an input.
   The input can still be waiting in the queue.
4. [The runtime](../crates/ev-session/src/runtime.rs) takes the first
   ordinary queued input's ID for the turn. It writes `turn.start` and
   the opening messages together. A turn can make several model calls,
   run tools, ask a question or delegate work.
5. [The CLI](../crates/ev-cli/src/turn.rs) keeps earlier turns out of
   the answer. With `--detach` it returns after submission. Keep both
   IDs and use `ev wait --turn TURN SESSION` to read that turn later.

See [HTTP API](http-api.md) to run the exchange with curl.

## Choose the right read

The [session manager](../crates/ev-session/src/lib.rs) can serve a
session without keeping it in memory. Choose the least work the caller
needs. Loading a session can write new records.

| Need | Manager method | Effect |
| --- | --- | --- |
| Populate a directory | `list`, `listed` | Read summaries. A row can report damaged history. |
| Check one summary | `describe` | Report damage as an error. |
| Export a page or transcript | `read_records`, `read_transcript` | Read committed records without loading or repairing a dormant journal. |
| Follow changes | `attach` | Replay and subscribe. Recover outstanding work if necessary. |
| Run a command | `get` | Load the owner and recover before admitting work. |

A [catalog row](../crates/ev-session/src/summary.rs) is a projection.
Check a command's preconditions again under the owner's lock. For
example, put the expected incarnation on the command. A check before
sending cannot exclude a later replacement.

## Disconnect and resume

A **sequence** locates a durable event. A **lineage** identifies the
history in which a cursor is valid. An **incarnation** distinguishes
different sessions that used the same ID.

* For a loaded session, [fanout](../crates/ev-session/src/fanout.rs)
  takes a replay snapshot and registers the subscriber under one lock.
  A slow reader can lose transient updates. If the queue fills with
  durable work, the server can drop the subscriber and
  [attach again](../crates/ev-server/src/stream.rs) from the last
  sequence it sent.
* For a settled, unloaded session, [attach](../crates/ev-session/src/attach.rs)
  reserves the ID, reads the journal and watches for changes. A later
  command can load the owner while the viewer stays connected.
* On reconnect, the [Rust client](../crates/ev-client/src/follow.rs)
  resumes after its last applied sequence. If the lineage changes,
  discard the old cursor and replay from zero. Rebuild transient state
  at `live`. Replaying the view must never resubmit a command.

## Restart the server

[Journal open](../crates/ev-session/src/journal.rs) repairs a torn
tail under the writer lock. [Recovery](../crates/ev-session/src/load.rs)
ends an interrupted turn and records a discard for ordinary inputs
that never ran. Check what a tool changed before asking it to run again.
The server may have lost track of an external process before it exited.

A session still preparing its sources for the first turn keeps its
queue. A [background pass](../crates/ev-session/src/background.rs)
resumes preparation. Most other sessions load on demand.

## Find the owner of a change

| Change | Start here |
| --- | --- |
| Command syntax, terminal output, local server startup | [ev-cli](../crates/ev-cli/src) |
| HTTP transport and reconnect | [ev-client](../crates/ev-client/src), [ev-server](../crates/ev-server/src) |
| Event fields, validation, transcript rules | [ev-protocol](../crates/ev-protocol/src) |
| Admission, recovery, turns, assistants and children | [ev-session](../crates/ev-session/src) |
| Projects, managed Git resources and host stores | [ev-store](../crates/ev-store/src) |
| Model calls and Claude Code adapter | [ev-provider](../crates/ev-provider/src), [hosted runtime](../crates/ev-session/src/runtime/hosted.rs) |
| Tool execution and tool composition | [ev-tools](../crates/ev-tools/src), [ev-lisp](../crates/ev-lisp/src), [ev-mcp](../crates/ev-mcp/src) |
| Browser, desktop control and remote workers | [ev-browser](../crates/ev-browser/src), [ev-computer](../crates/ev-computer/src), [ev-remote](../crates/ev-remote/src) |
| Desk connections, session directory, row snapshots | [ev-live](../crates/ev-live/src) |
| Desk windows, input, editing and rendering | [ev-desk](../crates/ev-desk/src), [ev-edit](../crates/ev-edit/src), [ev-raster](../crates/ev-raster/src) |
| Diagram parsing and validation | [ev-mermaid](../crates/ev-mermaid/src), [ev-visuals](../crates/ev-visuals/src), [ev-validate](../crates/ev-validate/src) |
| Audio capture and transcription | [ev-voice](../crates/ev-voice/src) |
| Shared Apple Swift library and iPhone app | [EvKit](../apps/apple/EvKit), [EvMobile](../apps/ios/EvMobile) |
| Mac conversation, workspace and dictation | [ev Assistant source map](../apps/macos/README.md#source-map) |

## Test the boundary

These tests need no provider credentials. Run them at the repository root.

```sh
cargo test --locked -p ev-session --lib an_unsettled_session_loads_and_recovers_on_attach
cargo test --locked -p ev-session --lib restart_closes_unknown_tool_outcomes
cargo test --locked -p ev-desk --features probe --test desk composer::
cargo test --locked -p ev-desk --features probe --test desk feed_questions::
```

The Desk tests drive a window against a fake server. The
[composer cases](../crates/ev-desk/tests/desk/composer.rs) cover send,
retry, steer, queue and stop. The [question cases](../crates/ev-desk/tests/desk/feed_questions.rs)
cover answers. To measure larger feeds, start with
[Desk's window cases](../crates/ev-desk/src/perf.rs) and the
[performance procedure](../CONTRIBUTING.md#measure-performance-before-calling-it-faster).

[Documentation](README.md)
