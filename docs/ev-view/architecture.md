# Viewer architecture

This page follows data from an ev server, through `ev-client` and the
presentation fold in `ev-protocol`, into the window's views, and back out as
requests. You will learn which thread does what, how results reach the UI
without blocking a frame, and which state the viewer may keep. Read the
[viewer overview](README.md) first; for framework terms (entity, `Context`,
`cx.spawn`, `notify`) see the [ev-gui documentation](../ev-gui/README.md).

## The mental model

The server owns each session, and a session is its event log. The viewer
never decides what happened. It reads the log, folds it into a presentation
model, and draws that model. When you act, the viewer sends a request and
then waits for the log to say what the server did.

Two rules follow, both from [CONTRIBUTING.md](../../CONTRIBUTING.md):

- Closing a client does not close its session. A tab or a window going away
  only stops following; archiving is an explicit `close` request.
- The viewer projection retains only presentation state. Durable transitions
  belong to the authoritative fold in `ev-protocol`; the viewer must not add
  snapshots that compete with the log.

```mermaid
flowchart LR
  Server["ev servers"] -->|"listings"| Listing["feed::machines thread"]
  Server -->|"event stream"| Follow["feed::follow_folding thread"]
  Listing -->|"async_channel"| Root["Root entity"]
  Follow -->|"async_channel"| Session["SessionView entity"]
  Session --> Fold["ev_protocol::Transcript"]
  Root -->|"owns open tabs"| Session
  Root --> Store["workbench_store thread"]
  Session -->|"Steering jobs"| Exec["background executor"]
  Exec -->|"claim, submit, interrupt"| Server
  Root --> Frame["ev-gui frame"]
  Session --> Frame
```

Every arrow into or out of a server is an `ev-client` call on a thread other
than the main thread.

## Connecting with ev-client

[ev-client](../../crates/ev-client/src/lib.rs) is a blocking client. Its
module comment says calls block, "so the viewer runs them on threads of their
own". A `Client` pairs an `Endpoint` with a client id:

- `Endpoint::Socket(path)` for the local server, by default
  `$EV_STATE/ev.sock` (`default_socket`), and for `ssh:` workers, whose
  machine entry names a Unix socket (`machine_client`).
- `Endpoint::Tcp(host_port)` and `Endpoint::Remote { url, token }` for other
  machines ([http.rs](../../crates/ev-client/src/http.rs)).

`new_client_id` gives each process an id (`ev-view-<pid>-<nanos>`), so the
server can tell viewers apart when it reports who controls a session.

`discover(&local)` asks the local server for itself and the tailnet machines
that run a server, one `Server` per machine, and refuses a local server whose
`ev_protocol::API` differs. `discover_fresh` bypasses the discovery cache.

## Listing every machine

[`feed::machines`](../../crates/ev-view/src/feed.rs) starts one thread that
owns discovery and listing. It lists every 5 seconds (`LIST_EVERY`) and
discovers again every 60 seconds (`DISCOVER_EVERY`) or when a page asks
through `Refresh::request`. `list_all` lists all servers at once in scoped
threads, so a slow machine costs the slowest request, not the sum.
`Client::list_again` sends the last `ETag`, so an unchanged listing is a
`304` that reuses the previous answer.

`remember` keeps a machine that failed a listing, or that discovery no longer
finds, with its last sessions and a `stale` reason, so sidebar rows neither
vanish nor move around a gap. The channel to the window has capacity 1 and
the thread sends with `send_blocking`: it waits for a busy window instead of
queueing stale snapshots, and exits when the window drops the receiver.

`main.rs` calls `feed::machines()` before the application starts, so the first
listing is often ready for the first frame; `Root::new` takes it with
`try_recv`. Each later listing arrives in `Root::take_listing`, which refreshes
the shared `Clients` map (one client per machine), the sidebar rows,
notifications, placement, and any session the reader asked to open by prefix.

## Following a session

`Client::follow(session, after, handle)` in
[follow.rs](../../crates/ev-client/src/follow.rs) streams the session's events
after sequence `after` and calls `handle` with a `Signal`:

| Signal | Meaning |
| --- | --- |
| `Connected` | A connection came up; the replay of missed events follows. |
| `Event(event)` | A persisted event, or a live frame other than a keep-alive. |
| `Unreadable(seq, why)` | A persisted event that did not decode; the follow moves past it. |
| `Lost(why)` | The connection dropped; the follow reconnects from the last delivered sequence. |
| `Reset` | The server no longer has events after the cursor; drop everything and replay from zero. |
| `KeepAlive` | The stream is quiet; lets a handler that no longer listens stop. |

The follow never claims control. It returns when the handler breaks, the
session closes, or the server refuses the stream.

[`feed::follow_folding`](../../crates/ev-view/src/feed.rs) runs that call on a
thread and wraps what it reports in `Followed`:

- `Followed::Signal(signal)` for each live message.
- `Followed::Replay(messages)` for the whole first replay, held until the
  replay ends at its `live` frame (or a loss, reset, or end), then sent in one
  piece.
- `Followed::Ended(reason)` when the follow stops.

A subagent's call can appear before its child session exists, so a "not
found" follow is retried with growing waits (`NOT_FOUND_WAITS`, about 20
seconds in all).

## The presentation fold

[`ev_protocol::Transcript`](../../crates/ev-protocol/src/transcript.rs) is
"what the viewer draws: the log grouped into turns, with each tool call next
to its result". It holds a `State` (the fold of the log), `entries` (turns,
notes, setup), shell processes, prompts, reviews, memory uses, and voice
inputs. It is built one event at a time with `push`, `push_owned`, or
`fold_owned`, so a live session only appends.

`State` ([state.rs](../../crates/ev-protocol/src/state.rs)) applies the same
admission rules as the server's `AuthoritativeState`
([authority.rs](../../crates/ev-protocol/src/authority.rs)), so an event the
server would refuse is refused here too. The viewer fold is tolerant: a
refused event becomes an error note and the rest of the log still shows, and
an unknown event type from a newer server is stepped over. The authority, by
contrast, is the strict server projection that keeps complete provider
messages.

Four kinds are live-only frames: `status`, `text`, `live`, and `control`.
They have no sequence number, are never persisted, and may be missed
([event.rs](../../crates/ev-protocol/src/event.rs)); `Transcript::push`
ignores them (`Event::persisted` is `seq != 0`). The session view handles
them itself:

- `text` frames extend `ev_protocol::Streamed`, the text of the model call
  in progress, which the assistant message or the turn's end clears.
- `status` and `live` frames carry the activity line and compaction progress;
  `live` also names the controller and marks the end of the first replay.
- `control` frames name the client that now controls the session.

## The session view applies batches

[`SessionView`](../../crates/ev-view/src/session.rs) owns one followed
session: its `Transcript` and `Streamed` text, the transcript rows, parse
caches, folds, the composer, and the followed children of subagent calls
([subagent.rs](../../crates/ev-view/src/subagent.rs)).

[following.rs](../../crates/ev-view/src/session/following.rs) connects the
feed to the view. `follow_folded` awaits one message, then drains everything
else already waiting with `try_recv`, and applies the whole batch in one
`this.update`. A burst of events therefore costs one update and one redraw.

Folding a long first replay would block the frame that opens it, so:

1. While the follow thread reads the replay, a `ReplayFolder` (the
   `ReplayFold` passed to `follow_folding`) pushes each event into a
   `Prefolder`, overlapping folding with reading.
2. When the replay ends, the folded `Transcript` waits in a shared slot and
   the view adopts it with `apply_prefolded` instead of folding again.
3. A replay that reaches the view without such a fold (as through
   `with_feed`) and has at least `PREFOLD_FROM` (512) messages is folded on
   the background executor by `prefold`. Batches that arrive meanwhile wait
   in `prefolding` and are applied in order afterwards.

`apply_with` makes one pass over a batch and then redraws only what changed. A
batch of only `text` frames redraws the streaming rows, a batch of only `meta`
events redraws the bar and inspector, and plain status activity lays out rows
but repaints only the chrome. Other batches lay out and repaint changed rows.

## The root view

[`Root`](../../crates/ev-view/src/root.rs) is the window's root entity. It
holds the listing of every machine, the sidebar rows, the tabs and workbench
columns, the `SessionView` of every open tab (`retained`), navigation history,
the palette, notifications, and the page shown instead of a session (`Page`
in [open.rs](../../crates/ev-view/src/root/open.rs): a machine, setup
progress (`Starting`), a new session draft, the directory form, the project
catalog, the archive library, or a project's memory).

Session views talk to the root through typed events that the root subscribes
to (`OpenSession`, `NewSession`, `Named`, `RequestArchive`, `RequestNew`, and
others in `session.rs`). A view never reaches into the sidebar; it asks.

Root draws the sidebar and the empty pane as cached views of their own (`Part`
in [frame.rs](../../crates/ev-view/src/root/frame.rs)), and a session view
draws its bar, transcript, inspector, and composer as separate panes
([pane.rs](../../crates/ev-view/src/session/pane.rs)). A key typed in the
composer then reuses everything else as drawn. [Workspace](workspace.md)
describes what these parts show.

## How results reach the UI

Rendering runs on the main thread and must not block. Slow work runs
elsewhere and comes back through one of four patterns:

| Pattern | Used by |
| --- | --- |
| A dedicated `std::thread` sends on an `async_channel`; a `cx.spawn` task awaits it and calls `this.update(...)`. `feed::deliver` packages this loop. | Listings, session follows, notifications, voice, memory, machine health, SSH connect progress |
| `cx.background_executor().spawn(...)` awaited in `cx.spawn`, then `this.update(...)` with the result. `feed::off_main` packages one request of this. | Through `off_main`: settings, provider, and project requests, the SSH alias scan and machine save, the new-session catalog, notification actions and answers, memory edits. Spelled out, for work around the request: steering jobs, session setup attempts, long replay folds, the workbench load, the memory listing |
| A long-lived worker thread that coalesces requests under a `Mutex` and `Condvar`. | [workbench_store.rs](../../crates/ev-view/src/workbench_store.rs) |
| Moving a large value to another thread only to drop it. | `SessionView`'s `Drop` frees a long transcript off the main thread |

`this.update` fails once the entity is gone, and every loop treats that as
the signal to stop. Dropping a view therefore stops its follow: the task ends,
the receiver drops, and the feed thread sees the closed channel.

Session follows, notifications, and voice queue a bounded number of messages.
Past that, the feed thread waits for the view and stops reading its stream, so
its server may cut the stream. A follow reconnects from its cursor, and a
notification or voice follow from the server's current state.

## Submitting requests

Requests that act on a session go through `Steering` in
[steering.rs](../../crates/ev-view/src/session/steering.rs). `SessionView::run`
queues a job; one worker runs jobs one at a time, in the order you made them,
on the background executor. A job that must take control calls
`Client::claim` first; the view learns the controller from `live` and
`control` frames. Sending asks before taking control from another client (a
second Enter confirms); Stop, Esc, and approvals claim on the first action.

```mermaid
sequenceDiagram
  participant You
  participant View as "SessionView"
  participant Worker as "Steering worker"
  participant Server as "ev server"
  participant Feed as "follow thread"
  You->>View: Enter in the composer
  View->>View: push Input to sending
  View->>Worker: run(claim, submit)
  Worker->>Server: POST input (same id if resent unchanged)
  Server-->>Worker: accepted
  Worker->>View: done(result) clears the draft revision
  Server-->>Feed: input event
  Feed->>View: batch with the input event
  View->>View: remove from sending
  Server-->>Feed: turn.start, messages, turn.end
  Feed->>View: batches redraw the feed
```

Request acceptance is not completion. `Client::submit` returns once the server
accepts the input, and the server accepts an input id once. Nothing retries on
its own: a failed send leaves the draft in the box, and resending unchanged
content reuses the input id (`unsent`, `send_id`), so a request that did
arrive is not recorded twice. The view keeps the input in `sending` until an
`input` event with that id arrives on the stream, and the work finishes only
when the turn's events say so. The response and the `input` event can arrive
in either order, so `send` in
[composing.rs](../../crates/ev-view/src/session/composing.rs) counts an input
as accepted when the call succeeded or the transcript saw its id
(`State::seen`).

The same holds for `interrupt`, `decide`, and `answer`. `Steering` remembers
the turn it asked to stop and the approval it answered until the fold shows
the turn ended or the approval no longer waits (`Steering::settle`).

## What the viewer stores locally

The viewer keeps no transcripts on disk, only its own presentation state;
Settings also edits the user's `$EV_HOME/settings.json` (default
`~/.ev/settings.json`,
[settings/store.rs](../../crates/ev-view/src/settings/store.rs)).
[record.rs](../../crates/ev-view/src/record.rs) writes small JSON records
beside the local server's socket in `$EV_STATE`, through a temporary file and
a rename. A missing or unreadable record reads as none.

| Record | Holds |
| --- | --- |
| `view-layout.json` | Sidebar and inspector widths and visibility ([layout.rs](../../crates/ev-view/src/layout.rs)) |
| `view-seen.json` | What this viewer last showed of each session, for unread marks ([attention.rs](../../crates/ev-view/src/attention.rs)) |
| `view-placement.json` | The machine you last chose for each project ([placement.rs](../../crates/ev-view/src/placement.rs)) |
| `view-shortcuts.json` | Shortcut overrides ([shortcuts.rs](../../crates/ev-view/src/shortcuts.rs)) |
| `view-reviews/` | Draft review comments ([review.rs](../../crates/ev-view/src/review.rs)) |
| `view-workbench/` | The workbench store: tabs, columns, per-surface local state, and composer drafts |

`workbench_store::Store` is the one writer for `view-workbench/`. `open` takes
a file lock on `lease`; the viewer that holds it is primary and writes
`workbench.json` (version 1, at most 4 MiB) with drafts of up to 64 KiB
inline. A second viewer process is not primary: it writes drafts only as
separate files under `recovery/`, and the window reports that another viewer
owns the shared workbench. `save` replaces any pending snapshot, so a burst of
changes becomes one write, and all serialization happens on the worker thread.
`flush` is a blocking barrier for orderly quit, not for the UI thread.
File > Recovery Drafts offers recovery files; nothing is sent automatically
([persistence.rs](../../crates/ev-view/src/root/persistence.rs)).

## Invariants and pitfalls

- Do not call `ev-client` from a render or event handler. Every call blocks on
  the network; run it on a feed thread or the background executor.
- Treat a successful request as "accepted", not "done". Drive UI state from
  the events that follow, as `sending` and `Steering::settle` do.
- Keep derived data derived. Parsed Markdown, tool bodies, the summary memo,
  and resolved refs are built from the `Transcript` and dropped on
  `Signal::Reset`. Caches are never an independent authority.
- Fold through `Transcript`. Adding a second interpretation of an event in the
  view risks disagreeing with the server's admission rules.
- Keep idle windows idle: the view redraws only on batches. The test in
  [idle.rs](../../crates/ev-view/src/root/idle.rs) checks that a window with
  nothing running draws no frames.
