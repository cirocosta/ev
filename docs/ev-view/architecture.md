# Viewer architecture

The viewer (`ev-view`, ev's macOS desktop app) is a client of the ev
server. A session is one unit of agent work; the server owns it and records
each of its events in the session's journal, an append-only file. The
viewer reads those events over HTTP, folds them into a view model, draws
that model, and sends requests back. It holds no copy of a session that the
server could not rebuild for it.

Read this page before you change how events reach the screen or how a
click becomes a request. [Viewer overview](README.md) maps the crates;
[Contributing](../../CONTRIBUTING.md) states the ownership rules this page
shows in code.

## From the server to a row

```mermaid
flowchart LR
    S["ev server"] -->|"event stream"| F["follow thread"]
    F -->|"Followed batches"| V["SessionView"]
    V -->|"fold"| T["Transcript"]
    T -->|"rows and shapes"| L["list of cards"]
    V -->|"queued call"| W["steering worker"]
    W -->|"claim, then command"| S
```

Everything left of `SessionView` runs off the main thread. `SessionView`,
the fold of live events, and all drawing run on the main thread. The
steering worker runs each blocking call on the background executor.

### The client

[ev-client](../../crates/ev-client/src/lib.rs) is a blocking HTTP client.
A `Client` is an `Endpoint` (the local Unix socket, a TCP address, or a
remote URL with a bearer token) plus a client id that it sends as the
`X-Ev-Client` header. The local socket is `$EV_STATE/ev.sock`, by default
`~/.local/state/ev/ev.sock`
([discovery.rs](../../crates/ev-client/src/discovery.rs)). The viewer never
starts a server; `discover` asks the local server which other machines run
one. `discover` first compares the local server's API version with its
own (`ev_protocol::API`). After an update of only one side, it fails with
`the local ev server speaks API N, and this client speaks API M; update
one of them`.

Because every call blocks, the viewer never calls the client from the main
thread. [feed.rs](../../crates/ev-view/src/feed.rs) owns the long-lived
threads, one per feed, and each ends when the window drops the receiving
end of its channel:

| Feed | What it does | Cadence or queue |
| --- | --- | --- |
| `machines` | Lists the sessions of every server | Lists every 5 s, discovers every 60 s or on request |
| `health` | Reads one machine's host report and activity, while its page is open | Every 3 s |
| `follow` | Streams one session's events | Channel of 4096 messages |
| `notifications`, `voice` | Stream server signals | Channel of 64 messages |
| `memory` | Streams changes to durable memory, while its page is open | Channel of 64 messages |
| `provider_metrics` | Reads one machine's provider metrics, while its page shows them | Every 3 s |

The `voice` and `memory` feeds reconnect after a failure with a delay
that doubles from 1 s up to 30 s.

### The cursor subscription

`Client::follow` in [follow.rs](../../crates/ev-client/src/follow.rs)
requests `/v1/sessions/{id}/events?after={seq}` and reads the response as
one JSON event per line. `after` is the cursor: the sequence number of the
last persisted event the caller received. The handler receives a `Signal`
for each thing that happens:

| Signal | Meaning |
| --- | --- |
| `Connected` | A connection came up; the replay of missed events follows |
| `Event` | A persisted event, or a live frame that is not a keep-alive |
| `Unreadable(seq, why)` | A persisted event that did not decode; the follow moves past it |
| `KeepAlive` | The server's ping on a quiet stream; lets a handler stop |
| `Lost(why)` | The connection dropped; the follow reconnects |
| `Reset` | The server refused the cursor; drop everything, the replay restarts at zero |

When a connection drops, `follow` waits (200 ms, doubling up to 5 s) and
asks again from the cursor, so no persisted event is skipped or repeated.
It never claims control of the session. A long replay is read on one
thread and decoded on others, so decoding overlaps the network read.

Live frames are events the journal does not hold: `text` (streamed answer
text), `status`, `control` (which client controls the session),
`child.activity` (what a subagent's session is doing), and `live` (the
mark that ends a replay). Their `seq` is zero, so they never move the
cursor: a reconnect replays only persisted events and then sends a fresh
`live` frame.

The viewer's `feed::follow_folding` wraps `Client::follow`. It keeps its
own copy of the cursor, holds the first replay until its `live` frame, and
sends it as one `Followed::Replay`. A session the server does not know yet
(a subagent call can show before its child session exists) is asked for
again over about 20 seconds before the follow reports `Followed::Missing`.

### The view model

`Transcript` in
[transcript.rs](../../crates/ev-protocol/src/transcript.rs) is what the
viewer draws: the journal grouped into entries. An `Entry` is a workspace
`Setup`, a `Turn`, or a `Note` between turns. A turn holds `Item`s: user
and assistant messages, thinking, tool calls paired with their results,
approvals with their decisions, questions with their answers.

The transcript is a fold. `push`, `push_owned`, and `fold_owned` each take
the next event and only append or complete what is already there, so a
live session never rebuilds its history. It embeds `State` from
[state.rs](../../crates/ev-protocol/src/state.rs), a fold that applies the
same rules as the server's `AuthoritativeState`, so an event the server
would refuse is refused here too and becomes an error note. Only an event
type the fold does not know is stepped over, since it comes from a newer
server. The transcript ignores live frames; streamed answer text lives
beside it in `Streamed`.

The `ev-view dump` command prints a `Transcript` as text with no window,
which is the quickest way to check a fold change
([dump.rs](../../crates/ev-view/src/dump.rs)).

### Entities

The viewer is built from ev-gui entities, each owning its state on the
main thread:

- `Root` ([root.rs](../../crates/ev-view/src/root.rs)) is the window. It
  owns the machine listing, one `Client` per listed machine, the tabs and
  columns, and the `SessionView` of every open session.
- `SessionView` ([session.rs](../../crates/ev-view/src/session.rs)) is one
  followed session: its `Transcript`, its rows, its composer, its folds,
  and the task that applies the follow. Its behavior is split by concern
  into the modules under
  [session/](../../crates/ev-view/src/session/following.rs).
- `Child` ([subagent.rs](../../crates/ev-view/src/subagent.rs)) is the
  child session of a subagent call, followed with its own `Transcript`
  only while the parent's feed shows it.

### Applying a batch

`SessionView::follow_folded` in
[following.rs](../../crates/ev-view/src/session/following.rs) waits on the
channel, takes everything already queued as one batch, and applies it in a
single update, so a burst of events costs one layout and one frame.

`apply_with` folds each event into the transcript, then decides how much
to refresh from what the batch held. Text frames touch only the streaming
rows. A title edit redraws only the bar and inspector. A plain status
frame refreshes the status and elapsed summary. Anything else lays the
rows out again from the first entry that can have changed.

### Rows and drawing

[rows.rs](../../crates/ev-view/src/session/rows.rs) turns the transcript
plus the reader's folds into a flat `Vec<(Row, u64)>`. The `u64` is the
row's shape: a hash of everything that can change its height once it is
shown. `relayout` in
[listing.rs](../../crates/ev-view/src/session/listing.rs) rebuilds the
rows and has the list measure again only those whose shape changed.

The list is virtual: it calls `render_row` in
[drawing.rs](../../crates/ev-view/src/session/drawing.rs) for rows in
view, and that builds each row from the card functions in
[cards.rs](../../crates/ev-view/src/cards.rs) and the tool presentation in
[tools.rs](../../crates/ev-view/src/tools.rs). The bar, transcript, file,
inspector, and composer are separate cached views
([pane.rs](../../crates/ev-view/src/session/pane.rs)), so a keystroke in
the composer does not draw the transcript again.

## Requests go back through one worker

Calls that change a session (send input, stop a turn, answer an approval
or a question) go through `SessionView::run` in
[steering.rs](../../crates/ev-view/src/session/steering.rs). Each view has
one worker that takes queued calls in the order the reader made them. For
each call it runs the blocking client call on the background executor,
first claiming control when another client holds it, and then applies the
result on the main thread.

The view does not treat an accepted request as a change of state. A stop
sets `steering.stopping`, and a decision sets `steering.deciding`; both
clear only when the event stream shows the turn ended or the approval
settled. The transcript changes when the server's event arrives, never
when the request returns. Input carries an id that the server accepts
once, so `Client::submit` resends it after a transport error, up to three
attempts in total.

## Threading

| Work | Where it runs |
| --- | --- |
| Listing, health, follows, notifications | One OS thread per feed, in `feed.rs` |
| Reading and decoding a stream | Threads owned by `ev-client` |
| Folding the first replay of a session | The follow's thread, as the replay is read |
| Folding a first replay of 512 messages or more that arrives unfolded | Background executor (`prefold`) |
| Requests, thumbnails, and other one-shot blocking calls | Background executor, through `feed::off_main` or a worker |
| Feed search | A thread owned by [search.rs](../../crates/ev-view/src/session/search.rs) |
| Freeing more than 256 spent events | A short-lived thread |
| Folding live events, rows, layout, paint | Main thread |

Use `feed::deliver` to hand a channel's messages to a view, and
`feed::off_main` to run one blocking closure and apply its result. Both
stop when the view is gone.

## Local presentation state is not an authority

The viewer keeps some state of its own so that a relaunch looks like the
window you left. It lives in small JSON files beside the local server's
socket, in `$EV_STATE` ([record.rs](../../crates/ev-view/src/record.rs)):

| Record | Holds |
| --- | --- |
| `view-layout.json` | Sidebar and inspector widths and visibility |
| `view-seen.json` | What the reader has already seen, for attention marks |
| `view-placement.json` | The machine last chosen for each project |
| `view-shortcuts.json` | Viewer-local shortcuts |
| `view-reviews/` | Unsent review comments per session |
| `view-fork-intents/` | Pending forks and their retry identity |
| `view-workbench/` | Tabs, columns, per-session folds and scroll position, unsent drafts |

None of these can change what a session is. A missing or unreadable record
reads as empty, and a failed write loses only what the record held. A
`Reset` signal clears a view's transcript, folds, and caches and replays
the journal from zero; the view must end up correct from the events alone.
When you add state, ask whether the server could lose it without the
session changing. If not, it belongs in an event, not in a record.

## Caches are derived data

Every cache in the viewer can be dropped and rebuilt from the transcript:

- `markdown`, `answer_texts`, and `refs` hold parsed answers, keyed by
  item. A recorded message never changes, so its parse is kept.
- `ToolCache` ([cache.rs](../../crates/ev-view/src/session/rows/cache.rs))
  holds tool card contents keyed by item and whether the result arrived.
- `summary::Memo` holds the totals of finished turns.
- [listing_cache.rs](../../crates/ev-view/src/root/listing_cache.rs) holds
  what the sidebar derives from a listing until the listing changes.

`SessionView::forget` clears all of a session's caches on `Reset`. Key a
new cache by something the journal fixes (entry and item, plus whatever
makes the value change, such as "has a result"), and clear it in `forget`.

## To change X, open Y

| To change | Open |
| --- | --- |
| How an event becomes an entry or item | [transcript.rs](../../crates/ev-protocol/src/transcript.rs) |
| Reconnect, cursor, or decoding of a stream | [follow.rs](../../crates/ev-client/src/follow.rs) |
| A request the viewer can send | [lib.rs](../../crates/ev-client/src/lib.rs) in `ev-client` |
| Polling cadence, queues, background helpers | [feed.rs](../../crates/ev-view/src/feed.rs) |
| What a batch refreshes | [following.rs](../../crates/ev-view/src/session/following.rs) |
| Which rows an entry shows, or when a row is measured again | [rows.rs](../../crates/ev-view/src/session/rows.rs), [shape.rs](../../crates/ev-view/src/session/rows/shape.rs) |
| How a row is drawn | [drawing.rs](../../crates/ev-view/src/session/drawing.rs), [cards.rs](../../crates/ev-view/src/cards.rs) |
| A tool call's one-line label or expanded body | [tools.rs](../../crates/ev-view/src/tools.rs), [labels.rs](../../crates/ev-view/src/tools/labels.rs) |
| What a disclosure opens or folds | [folding.rs](../../crates/ev-view/src/session/folding.rs) |
| Sending, stopping, deciding, control | [steering.rs](../../crates/ev-view/src/session/steering.rs), [composing.rs](../../crates/ev-view/src/session/composing.rs) |
| Inline child sessions | [subagent.rs](../../crates/ev-view/src/subagent.rs) |
| The sidebar's rows | [sidebar.rs](../../crates/ev-view/src/root/sidebar.rs), [listing.rs](../../crates/ev-view/src/root/listing.rs) |
| Tabs and columns | [tabs.rs](../../crates/ev-view/src/root/tabs.rs), [workbench.rs](../../crates/ev-view/src/root/workbench.rs) |
| What survives a relaunch | [persistence.rs](../../crates/ev-view/src/root/persistence.rs), [local.rs](../../crates/ev-view/src/session/local.rs) |
| Launch arguments and the menu bar | [main.rs](../../crates/ev-view/src/main.rs) |
| Colors, type, shared controls | [theme.rs](../../crates/ev-view-ui/src/theme.rs), [controls.rs](../../crates/ev-view-ui/src/controls.rs) |

## Related

- [Developing the viewer](development.md): build, test, and measure.
- [Feed showcase](showcase.md): draw the feed from synthetic events.
- [Architecture](../architecture.md): the server side of the same events.
- [HTTP API](../http-api.md): the stream and command routes on the wire.
