# Viewer architecture

The viewer is a macOS client of the ev server, the process that `ev serve`
runs. It sends your actions as requests without blocking the user interface
(UI) on network work. Read the [Viewer overview](README.md) first; the
[ev-gui overview](../ev-gui/README.md) introduces entities, the stateful objects
that views use. This page follows events to the screen and requests back.

## Mental model

A session is server-owned agent work that outlives clients. Its journal is
the server's append-only, durable record. Following reads its event stream;
replay sends recorded events first, and a fold applies them to build state.
Each journaled event has a nonzero sequence number (`seq`) that orders it.
Live frames are stream messages with `seq` 0 that are not journaled, such as
`text` and the `ping` keep-alive. They differ from rendered ev-gui frames.

Only one client can control a session. Control gates actions such as sending
input, stopping work, and answering approvals; other clients observe. Closing
a window stops following, not the session. Archiving ends a session through
a server request; read [Archive and delete](../sessions.md#archive-and-delete).
The server alone makes changes durable; the viewer keeps presentation state,
as [CONTRIBUTING.md](../../CONTRIBUTING.md) requires.

The viewer lists sessions across machines, reachable hosts running an ev
server ([Machines](../remote.md#machines)). A listing thread feeds the sidebar;
a follow thread reads each session. Session views fold events into feed rows:
the feed is the surface showing one session. Cached panes draw those rows.
Actions go through a steering worker using `ev-client`, the Rust client library.

```mermaid
flowchart LR
  Server["ev servers"] -->|"listings via ev-client"| Listing["Machine listing thread"]
  Listing -->|"channel updates"| Root["Root entity"]
  Server -->|"events via ev-client"| Follow["Session follow thread"]
  Follow -->|"replay and signal batches"| Session["SessionView entity"]
  Session -->|"applies events"| Fold["Transcript presentation fold"]
  Root -->|"retains session views"| Session
  Fold -->|"rows and display state"| Panes["Cached panes"]
  Panes -->|"render"| Frame["ev-gui frame"]
  Session -->|"queues actions"| Steering["Steering worker"]
  Steering -->|"requests via ev-client"| Server
```

## Connecting with `ev-client`

The viewer and command-line interface (CLI) use `ev-client` to call the
server over HTTP (Hypertext Transfer Protocol). Its `Client` pairs an
`Endpoint`, where the server listens, with a client identifier (ID). Calls
block, so they run off the main thread, which draws the UI. For setup, read
[Reach the server](../http-api.md#reach-the-server).
Implementation: [lib.rs](../../crates/ev-client/src/lib.rs).

`new_client_id("ev-view")` in [ids.rs](../../crates/ev-client/src/ids.rs)
mints `ev-view-<pid>-<nanos>` on each call (both fields hexadecimal). A process
can have several IDs; the listing thread shares one across its clients.
`control` frames name the controlling client, so views recognize themselves.

`discover` asks the local server for machines, returning one `Server` per
machine. It rejects a mismatched local protocol version (`ev_protocol::API`).
`discover_fresh` bypasses the discovery cache and reports failures.
`machine_client` uses a listed URL. For a Secure Shell (SSH) worker, a machine
configured under `ssh_workers` in the settings file and listed as `ssh:...`
with no URL, it uses an absolute path to a local Unix socket that forwards
to that machine over SSH.
Implementation: [discovery.rs](../../crates/ev-client/src/discovery.rs).

## Listing every machine

`feed::machines` in [feed.rs](../../crates/ev-view/src/feed.rs) lists every
5 s (`LIST_EVERY`) and rediscovers after 60 s (`DISCOVER_EVERY`) or through
`Refresh::request`. `list_all` lists servers concurrently in scoped threads.
`Client::list_again` sends the last `ETag`, an HTTP response version tag; an
unchanged listing returns HTTP 304 and reuses the previous answer.

`remember` keeps a machine's last sessions and a `stale` reason after a failed
listing or disappearance from discovery. The thread hands listings to the
root over a channel holding one listing. `send_blocking` waits for room;
dropping the receiver ends the producer thread.

`open_main_window` in [main.rs](../../crates/ev-view/src/main.rs) starts the
machine listing thread just before opening the window. `Root::new` takes
any available listing with `try_recv`; `Root::take_listing` applies later
listings ([root.rs](../../crates/ev-view/src/root.rs)).

## Following a session

`Client::follow(session, after, handle)` in
[follow.rs](../../crates/ev-client/src/follow.rs) streams events after the
sequence number `after` and calls `handle` with a `Signal`:

| Signal | Meaning |
| --- | --- |
| `Connected` | A connection came up; replay of missed events follows. |
| `Event(event)` | A persisted event, or a live frame other than a keep-alive. |
| `Unreadable(seq, why)` | A persisted event did not decode; the follow moves past it. |
| `Lost(why)` | The connection dropped; the follow reconnects from its last delivered sequence. |
| `Reset` | `after` is past the end of the journal; discard derived state and replay from zero. |
| `KeepAlive` | The stream is quiet; a handler that stops listening can end the follow. |

Following takes no control; it ends on handler exit, archive, or refusal.

`feed::follow_folding` in [feed.rs](../../crates/ev-view/src/feed.rs) runs
this call on a thread and wraps its results in `Followed`:

- `Followed::Replay(messages)` holds the first replay until the server's
  `live` frame marks the end of replay, or until a connection loss, reset, or
  end, then sends it as one message.
- `Followed::Signal(signal)` carries signals after that first replay,
  excluding keep-alives, which `follow_folding` handles itself.
- `Followed::Ended(reason)` reports the end; `Followed::Missing(why)` reports
  a session that remains unavailable.

A `subagent` call can precede its delegated child session's creation
([Subagents](../subagents.md)). `follow_folding` retries HTTP 404 responses with
19.75 s of waits (`NOT_FOUND_WAITS`) before reporting `Followed::Missing`.

## The presentation fold

`ev_protocol::Transcript` groups recorded work into entries and pairs each
tool call (one use of a capability the session offers the model) with its
result. `push`, `push_owned`, and `fold_owned` build `State` and the entry list
event by event ([transcript.rs](../../crates/ev-protocol/src/transcript.rs)).

`State` in [state.rs](../../crates/ev-protocol/src/state.rs) is the current
folded session state: title, open turn, pending approval, delegations, and
forks. It rejects invalid transitions; `Transcript` displays an error note
for each rejected event, steps past it, and skips unknown types.
The server's `AuthoritativeState` adds rules and retains provider messages
in full ([authority.rs](../../crates/ev-protocol/src/authority.rs)).

`Transcript` ignores live frames: `status`, `text`, `live`, `control`, `ping`,
and `child.activity` ([event.rs](../../crates/ev-protocol/src/event.rs)).
The client maps `ping` to `Signal::KeepAlive`; the view ignores
`child.activity` and handles the others separately:

- `text` extends `ev_protocol::Streamed`, the model response in progress,
  and `live` resets it to the server's current text. A turn start or end,
  or a recorded assistant message, clears it.
- `status` and `live` carry activity and progress of context compaction
  (shortening the model's input); `live` and `control` name the controller.

## The session view applies batches

`SessionView` in [session.rs](../../crates/ev-view/src/session.rs) holds a
session's `Transcript`, streamed text, feed rows, caches, and the composer
(message input). It tracks row expansion and follows children of `subagent`.

`follow_folded` awaits a message, drains queued messages up to the
`FOLLOW_QUEUE` limit of 4096, and applies them in one `this.update`.
Implementation: [following.rs](../../crates/ev-view/src/session/following.rs).

The follow thread folds the first replay to avoid stalling the main thread:

1. A `ReplayFolder` pushes events into a `Prefolder` as the follow thread
   reads them, overlapping reading and folding.
2. At replay end, the view takes the completed `Transcript` from a shared
   slot and adopts it with `apply_prefolded` instead of folding again.

`SessionView::with_feed` builds views from a channel, as in fixtures and
tests. Replays without a precomputed fold and with at least 512 messages
(`PREFOLD_FROM`) fold on ev-gui's background executor, which schedules work
on a thread pool ([Async](../ev-gui/async.md)); later batches wait in order.

`apply_with` makes one pass over a batch, then marks affected panes for redraw
([Frames](../ev-gui/frames.md)). Batches of only `text` frames update streaming
rows. Batches of only `meta` events (title and description edits), or only
ordinary activity `status` frames, redraw the session bar (header above the
feed) and inspector (side panel with session files and details;
[Inspector](panels.md#inspector)). A changed child session or a verdict from
Jev (ev's judge) on a [Plan mode](planning.md) goal (a work objective) can
refresh feed rows ([Jev verdicts](panels.md#jev-verdicts)). Other batches
refresh affected rows; [Feed](feed.md) explains cards and shell output.

## The root view

`Root` in [root.rs](../../crates/ev-view/src/root.rs) is the window's root
entity. It holds listings, sidebar rows, session views, navigation,
notifications, and the workbench (columns and tabs). Session views request
changes through typed events such as `OpenSession`. The main pane shows a
session opened from the sidebar, a link, or a notification, or a machine or
project page ([open.rs](../../crates/ev-view/src/root/open.rs)).

The root and session views cache panes, so typing in the composer can reuse
the sidebar, bar, feed, file, and inspector's rendered output; read
[View caching](../ev-gui/frames.md#view-caching). Implementation:
[frame.rs](../../crates/ev-view/src/root/frame.rs),
[pane.rs](../../crates/ev-view/src/session/pane.rs). For layout, read
[Workspace](workspace.md).

## How results reach the UI

`feed::off_main` in [feed.rs](../../crates/ev-view/src/feed.rs) is the viewer's
helper for one-off work on the background executor. A foreground `cx.spawn`
task awaits it and calls `this.update`; rendering stays on the main thread.

| Pattern | Uses |
| --- | --- |
| A dedicated thread sends on an `async_channel`; a `cx.spawn` loop awaits messages and updates the entity (`feed::deliver`, or `Root::follow_machines` for listings). | Machine listings, notifications, voice, and health updates; session follows use a batching variant. |
| `feed::off_main` returns one background result to an entity. | Settings, provider, project, new-session catalog, and memory-edit requests. |
| A background task is awaited in `cx.spawn`, with request-specific coordination around it. | Steering jobs, session setup, replay folds, and workbench loading. |
| A worker coalesces requests under a `Mutex` and `Condvar`. | Workbench writes in [workbench_store.rs](../../crates/ev-view/src/workbench_store.rs). |
| A thread takes a large value only to drop it. | `SessionView::drop` frees a nonempty `Transcript` on another thread. |

`this.update` fails if the entity is gone. Delivery loops stop and drop the
receiver, letting the producer thread detect the closed channel. A session
follow queues at most 4096 messages, but its entire first replay occupies one
message, not one per event. Notification and voice queues hold at most 64
messages. Full queues pause reading. After a stream cut, session follows
resume after their last delivered sequence number. Notifications and voice
restart from current state.

## Submitting requests

`Steering` in [steering.rs](../../crates/ev-view/src/session/steering.rs)
serializes session actions. `SessionView::run` queues jobs; one worker runs
them in order off the main thread, using `Client::claim` to take control
when needed. If another client has control, the first Enter asks you to take
control and a second confirms. Stopping and approval answers take control
on their first action. Escape dismisses overlays before trying to stop work.

`sending` holds inputs not yet echoed as `input` events. The diagram shows
a successful send without a takeover, where the HTTP response and streamed
`input` event can arrive in either order.

```mermaid
sequenceDiagram
  participant View as SessionView
  participant Worker as Steering worker
  participant Server as ev server
  participant Follow as Follow thread
  View->>View: Add input to sending
  View->>Worker: Queue submit job
  Worker->>Server: Submit input with stable ID
  par Request response
    Server-->>Worker: Input accepted
    Worker->>View: Clear the sent text from the composer
  and Event stream
    Server-->>Follow: input event with ID
    Follow->>View: Batch removes input from sending
  end
  Server-->>Follow: Recorded work and turn.end
  Follow->>View: Batches update the feed
```

The server records accepted input; later events report when the work is done.

- `post_again` retries claims and submissions with the same body, at most
  3 attempts on transport errors or transient HTTP refusals.
- Each input ID is accepted once; `sending` holds it until its event arrives.
- A failed input with no event is removed from `sending`; its draft stays in
  the composer. Unchanged resends reuse its ID through `unsent` and `send_id`.
- `send` treats an input as accepted if its request succeeds or the folded
  state already records that input's ID (`State::seen`).
- Accepted sends clear the composer only if it is unchanged during the request.
- `Steering::settle` keeps a stop or approval answer pending until recorded
  state resolves it.

Implementation: [lib.rs](../../crates/ev-client/src/lib.rs),
[composing.rs](../../crates/ev-view/src/session/composing.rs).

## What the viewer stores locally

The viewer stores presentation and request-recovery records, not session events.
The settings surface edits the [settings file](../providers.md#settings-file).
[record.rs](../../crates/ev-view/src/record.rs) stores small JSON (JavaScript
Object Notation) records beside the local socket, using a temporary file and
rename; read [Reach the server](../http-api.md#reach-the-server) for the
location. Missing or unreadable records load as none; the workbench and fork
stores handle their own errors.

| Record | Holds |
| --- | --- |
| `view-layout.json` | Sidebar and inspector widths and visibility ([layout.rs](../../crates/ev-view/src/layout.rs)). |
| `view-seen.json` | The last displayed state of each session, for unread marks ([attention.rs](../../crates/ev-view/src/attention.rs)). |
| `view-placement.json` | The last machine chosen for each project ([placement.rs](../../crates/ev-view/src/placement.rs)). |
| `view-shortcuts.json` | Shortcut overrides ([shortcuts.rs](../../crates/ev-view/src/shortcuts.rs)). |
| `view-reviews/` | Draft review comments ([review.rs](../../crates/ev-view/src/review.rs)). |
| `view-workbench/` | Tabs, columns, per-surface local state, and composer drafts. |
| `view-fork-intents/` | Requests for independent continuations from recorded messages, with retry identities ([fork_intents.rs](../../crates/ev-view/src/fork_intents.rs), [Forks](forks.md)). |

Two viewer processes can share a state directory. `workbench_store::Store`
locks `view-workbench/lease`; the process that gets the lock is primary and
writes `workbench.json` (version 1, ceiling 4 MiB), with drafts up to 64 KiB
inline. A secondary viewer saves only `recovery/` drafts and does not tell
you it is secondary. `save` replaces pending snapshots; the worker serializes
them. `flush` blocks until queued writes finish; it runs on the background
executor after saves and before quitting.
**File** > **Recovery Drafts** offers recovery files without sending them.
Storage: [workbench_store.rs](../../crates/ev-view/src/workbench_store.rs),
[persistence.rs](../../crates/ev-view/src/root/persistence.rs).

## Pitfalls and invariants

- Keep blocking client calls out of render methods and event handlers.
- Use events, not request success, to determine completion.
- Discard derived caches on `Signal::Reset`, then rebuild them through replay.
- Fold persisted events through `Transcript`, not another view interpretation.
- Keep idle windows idle. [Testing](../ev-gui/testing.md) explains the idle
  check and the limits of headless evidence.
