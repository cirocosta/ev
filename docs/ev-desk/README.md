# ev-desk architecture

ev-desk is ev's desktop viewer and the UI stack under it. It replaced
the old viewer (`ev-view` and its four libraries) and the old framework
(`ev-gui` and its two crates), which were deleted from the tree; it
shares no code with them. The crate `ev-desk` builds the binary
`ev-view`, which `ev view`, the app bundle and the `ev-view` wrapper
start. [Transition](transition.md) says what was removed, what does not
work yet, and how to go back.

This page states the design rules, the crates, the threads, and how a
change is measured. Read it before you add code to any `ev-desk` crate.
[Status](#status) lists what exists today; the rest of the page is the
contract that the code is built to.

## The goal

One window shows thousands of sessions, several of them open in tabs,
each receiving fast streams of events and tool calls. The viewer must
hold the display's refresh rate (120 Hz) through all of it, and an input
must reach the screen in the next refresh. The old viewer folds events,
builds rows, parses Markdown, shapes text and rebuilds its element tree
on the main thread; each step was tuned, and each one grows with the
data.

## Design rules

1. **The UI thread pays for pixels, not for data.** Work that grows with
   events, sessions, or text length runs on other threads; a frame's cost
   grows only with what is in view.
2. **State flows as snapshots, not as queues.** A producer publishes its
   newest immutable snapshot and the UI thread reads the newest at the
   start of a frame: a burst of 10,000 events costs one pointer load, and
   the UI never falls behind a producer.
3. **Retain what did not change.** A row's drawing is an immutable
   display chunk, built once per (content, width) and kept on the GPU;
   scrolling changes offsets and rebuilds nothing.
4. **A steady frame allocates nothing.** Per-frame memory comes from
   arenas and retained buffers. The perf gate counts allocations.
5. **An idle window draws nothing.** A frame is drawn only for input, a
   new snapshot of something in view, or a running animation.
6. **Every claim has a perf case.** A cost stated in a comment or here
   names the case that measures it.

## Crates

```mermaid
flowchart TD
    D["ev-desk (application)"] --> U["ev-ui (toolkit)"]
    D --> L["ev-live (data plane)"]
    D --> R["ev-draw (text, chunks, renderer)"]
    D --> H["ev-host (OS windows and input)"]
    D --> X["ev-raster (image codecs, SVG, diagrams)"]
    D --> F["ev-fonts (IBM Plex)"]
    D --> G["ev-gauge (measurement)"]
    U --> H
    U --> R
    L --> C
    L --> P
    E["ev-edit (editor, preview)"] --> U
```

| Crate | Owns | May depend on (ev crates) |
| --- | --- | --- |
| `ev-gauge` | Perf cases, samples, counting allocator, instruction counters, baseline comparison | none |
| `ev-fonts` | The bundled IBM Plex Sans and Mono files as bytes, with their license; the old viewer and the diagram code include the same files | none |
| `ev-draw` | Geometry, color, fonts, shaping, line breaking, glyph atlas, display chunks, frames, the Metal and headless renderers | `ev-gauge`; `ev-raster` and `ev-fonts` in its tests |
| `ev-raster` | Image decoding, static SVG and Mermaid rasterizing, as plain CPU work for a worker thread; keeps the codecs out of `ev-draw` | `ev-mermaid`, `ev-visuals` |
| `ev-host` | The OS: application run loop, windows, display link, pointer, keys, text input (IME), clipboard, menus, cursors, wakes from other threads, a scripted host for tests | `ev-gauge` |
| `ev-ui` | Frame scheduling, layout, widgets, focus and key dispatch, virtual lists, text input, the prepare pool | `ev-draw`, `ev-host`, `ev-gauge`; `ev-raster` in its demo |
| `ev-edit` | The text buffer (a rope), tree-sitter highlighting, the file editor and the file preview; `ev-desk` hosts the editor in file tabs (`document.rs`, `file_tabs.rs`) | `ev-ui`, `ev-draw`, `ev-host`, `ev-gauge` |
| `ev-live` | Connections, follows, decoding, folding, the row model, Markdown blocks, the session directory, snapshots, requests | `ev-protocol`, `ev-client`, `ev-gauge` |
| `ev-desk` | The application: window, sidebar, tabs, feed cards, composer, panels, policy | any crate (it has no rule; its tests start the real `ev-server`) |

`ev-live` has no drawing dependency, so another client can use it, and
its tests run on Linux. `ev-draw` and `ev-host` do not know each other;
`ev-ui` joins a host window to a renderer.
[check-crates.sh](../../scripts/check-crates.sh) enforces the table
for every crate but `ev-desk`.

Unsafe code is denied in the workspace except in these bindings to the
OS, each behind a safe interface: `ev_host::mac`, `ev_draw::metal`,
`ev_draw::text::coretext`, `ev_gauge::alloc` and `ev_gauge::cpu`.

## Threads

| Thread | Work | Never |
| --- | --- | --- |
| UI (main) | OS events, hit tests, the chrome's layout, choosing chunks in view, encoding the frame | Parse, fold, shape long text, block on I/O |
| Live runtime (async, a few workers) | Sockets, decoding, folding into `Transcript`, deriving rows, parsing Markdown, the directory of all sessions | Touch a window |
| Prepare pool | Shaping, line breaking, rasterizing glyphs, building display chunks, decoding images | Hold a lock across a build |

## Data plane (`ev-live`)

The `Hub` owns the runtime. The UI talks to it through two things:
commands (open, close, submit, decide) and published slots.

A **published slot** holds an `Arc` of the newest snapshot and a
generation number. `publish` swaps the `Arc` and raises the generation.
The UI registers the slots it shows; a publish to one of those sends one
coalesced wake, and a publish to any other slot wakes nothing. A wake is
a hint: the UI reads its slots at the start of each frame and again
after each wake. The UI hands a replaced snapshot to `Hub::retire`, which
queues it for the runtime to free. The queue holds `RETIRE_BACKLOG`
(256) handles in a list allocated once, so `retire` never allocates,
waits or frees while it has room. The heaviest workloads peak at 5
waiting, so only a runtime that freed nothing for dozens of frames
fills it; then `retire` releases the handle on the caller's thread. The
bound is on the queued batch: the drainer can hold a second batch it
swapped out while the queue refills, so up to two batches are alive.
The counters count released `Arc` handles, not destroyed snapshots (a
snapshot shared with a live one is not destroyed), and the bound is not
a limit on memory.

**Watching and following are different jobs.** The viewer *watches*
every session through the **directory**: one snapshot of the summaries
of all sessions on all machines, sorted and nested, rebuilt on the
runtime, so 50,000 sessions cost the UI thread only the rows in view.
It *follows* a session, keeping its `Transcript`, only for open tabs, the
children they show inline, and a few recently closed tabs. A follow is an
async task, not a thread.

Each follow is one task: read, decode, fold with `ev_protocol::Transcript`
(the fold stays the single authority), then update the session's rows
from what the fold touched, publishing at most once per display refresh.
Long replays decode on a blocking pool so they do not stall other
follows. A session snapshot holds everything a frame needs (rows,
streamed text, status, controller, pending approvals and questions, the
plan, totals, connection state), so the UI never reads a transcript.

**Rows** are a persistent tree: nodes of up to 32 children behind
`Arc`s, each with a count. A new snapshot shares every node that did not
change, and `diff(old, new)` walks only nodes that differ by pointer, so
a consumer that skipped ten snapshots still pays only for what changed.
The publisher also records the regions it edited and publishes them with
the snapshot (`changes`, relative to `prev_generation`, at most 256, else
`full`). A reader goes through `changes_since(seen_generation, old_rows,
out)`: it copies that list when it last applied `prev_generation` and
diffs otherwise, so the UI thread does not walk trees for what the
publisher knows.
A row has a stable `RowId`, a revision, a depth, and its content. The
tree holds folded rows too: folding is the UI's own projection, so a
click folds in the same frame with no round trip to the runtime.

Row ids survive the changes this application makes: a streamed block
keeps its id when the recorded message replaces it, and a row that
changes kind keeps its id.

Sources are a trait: `watch` yields directory changes and `follow`
yields batches of signals. The production source is `ev-client`, which
watches by polling the listing with an entity tag until a streaming
route replaces the poll without a change above the trait. The `firehose`
source generates sessions and events in process, for perf cases.

`Hub::watch_machine` polls host facts and running work while the machine
page shows. Explicit Refresh calls `Source::refresh_machine` to rediscover
the route, then `Source::bind_memory` to bind its actual transport before
polling. `MachineWatch::refresh` returns a ticket; `MachineHealth::refreshed`
completes only tickets captured before that check started, including bind
failure. Closing the page cancels pending discovery, binding and polling.
`MachineWatch::poll` only triggers a health sample for synthetic fixtures
and measurements.

`MemoryConnection` pins one endpoint for a watch's listing, proposals,
stream and every step of a write. `Source::bind_memory` has an object-safe
default for stable synthetic sources; `ClientSource` binds the actual
transport and generation together. Existing Source memory methods remain
available. `Hub::watch_memory_list_bound` starts with an existing capability.
A watch admits at most `MEMORY_PENDING` (32) queued or active actions.
Overflow, binding failure and cancellation before dispatch answer as not
sent; dispatched writes finish on their original endpoint after cancellation.
After Refresh changes endpoints, the page restarts its memory watch, keeps
visible draft text and warns about all outstanding old writes. Old callbacks
consume their exact ticket without changing the new binding's editor or busy
state; callbacks also carry the panel incarnation to reject reopened owners.

`MemoryListWatch::stop_binding` closes binding and dispatch admission under
one short lock before cancellation. It returns the actual finalized capability;
None proves no request can have dispatched from that watch. A transient failed
snapshot cannot prove this. Explicit stop, Drop and task exit close admission;
bind/dispatch work, callbacks and wakes run outside its lock.

Retained Details and project panels compare each send's finalized origin when
reopened. Same-route outcomes keep their original ticket namespace; an exact
send ticket owns editor Saving and notices. Unresolved outcomes occupy one
payload in the existing pending ticket. Memory mail is applied after route
reconciliation, including a Refresh completion in that same frame.
A failed comparison retires old outcomes
once, keeps input and a panel-wide uncertainty notice through later recovery.
Completed Undo keeps its origin but cannot act until the replacement endpoint
is verified equal; a proven change retires it with an explanation.

## Drawing (`ev-draw`)

One **instance** format draws everything: a rectangle with a fill, a
corner radius, a border, and an optional glyph or image from the atlas,
so a row's paint order is the order of its instances.

A **chunk** is an immutable run of instances in local coordinates, with
its hit regions and text layouts beside it, in two sublayers: `back`
(backgrounds) and `fore` (text and icons). Its instances live in a
GPU-resident **arena** that prepare threads write into directly; a range
is freed only after the last frame that used it has left the GPU.

Instances name things indirectly, so retained chunks survive change:

| An instance holds | Looked up in | So this rebuilds nothing |
| --- | --- | --- |
| A glyph slot | The atlas slot table | Atlas growth, eviction, repacking |
| A palette index | The palette | A theme switch |
| A draw slot | The frame's slot table: offset, clip, opacity | Scrolling, clipping, fading |

A **frame** is an ordered list of layers, an index list, and a slot
table. For each chunk in view the UI thread appends its instance range
and a slot to the current layer; `Frame::layer` starts a new layer above
all earlier ones, so a menu, a dialog, or a button can paint over
content below it. Slots are frame-global. Within a layer the order is its
`back` ranges, its image draws, its transient `mid` instances (selection,
hover), its `fore` ranges, its transient `over` instances (carets, focus
rings); everything in a higher layer is above everything in a lower one,
so a focus ring in the feed stays under a menu. The renderer draws each
layer's non-empty segments in turn, one instanced draw call per segment
(and per arena block it spans), with every atlas page bound at once;
nothing is sorted or flattened. The index list is kept while the span
lists and the layer boundaries are the same, so when the same rows stay
in view a scroll step writes only the slot table. The surface sets each
row's slot origin as it appends the row; `Frame::slot_mut` could rewrite
a slot before the commit, but nothing in `ev-ui` or `ev-desk` calls it.

**Text** is shaped in two steps on the prepare pool: shaping, which does
not depend on width and is cached with the row, and line breaking for a
width. A resize therefore only breaks lines again. Glyphs rasterize into
a shared CPU atlas on the thread that needs them; the renderer uploads
changed regions before the draw, and the UI thread never waits on an
atlas lock. A headless text backend with fixed metrics makes layout
deterministic in tests. Renderers: `metal` draws; `null` validates and
counts (draws, instances, bytes uploaded) for tests and GPU-free cases.

## Toolkit (`ev-ui`)

The chrome (bars, tabs, buttons, menus, dialogs) is declared again each
frame into a flat node array in the frame arena. Layout takes three
passes over it: widths, then text wrapping, then heights and positions.
Sizes are fixed, fit, grow, or percent; containers are rows or columns
with gap, padding, and alignment; floating layers hold menus and
tooltips. No element objects, boxed closures, or solver exist.

Every node has a stable id, a role, and a label. After a frame, the
**geometry table** keeps each node's id, role, label, and rectangle
until the next frame; input is dispatched against it, because it is what
was on screen, and drag and drop, the text input client, and
accessibility read it too. Widget state lives in a retained table by id.

Content that can grow without bound (a feed, the sidebar) is a
**surface**: a virtual list over a snapshot, with a height index, an
anchor, the folds, and the chunks of rows near the view. An anchor is
the tail or a (row id, offset within the row) pair; when its row
disappears, the nearest surviving row takes over. New snapshots, heights,
and resizes never move the reader. The editor and the terminal are not
surfaces: each has its own retained model that the UI thread edits.

`Ui::logical_flow` combines bounded immediate blocks and virtual spans
using f64 document positions. `App::logical_layout` runs after local
measurement and resolves the page once. An embedded Surface first uses
`work_external` with opaque work hints; after all work, the caller reads
live `content_extent`, replaces span extents and resolves final geometry.
`place_external` consumes its work token without preparing or scheduling.
Stale tokens clear presentation. Before painting or acting, callers must
require successful placement in this frame and `external_current`; a
false result requires another frame. Actions also require current row
hits. Floating logical roots have no work area. This opt-in toolkit path
has test callers; Machine inventories and Memory embedding are not built.

**Prepare** turns a row's content into its height and chunk for a width.
It is a pure function that the application supplies. The rules:

- The pool prepares the rows nearest the view first, several screens
  ahead, and drops jobs for revisions that were replaced.
- A row in view with no chunk (a click that unfolds a card) is prepared
  on the UI thread within a budget of 2 ms per frame.
- A row whose new revision is not ready draws its previous chunk.
- A surface that is not shown (a background tab) prepares nothing: the
  tab only reads its title and status dot from its snapshot (`glance`),
  and prepares its rows when it is shown. `Surface::warm` explicitly
  schedules preparation without presenting; hidden tabs do not call it.
- A resize re-breaks only rows near the view; other rows keep an
  estimated height until the reader approaches them.
- A budget stops admission of another inline prepare; an entered prepare
  is atomic and can overrun it. Split big content into bounded rows.

## Host (`ev-host`)

`ev-host` wraps AppKit through the `objc2` crates. It delivers events to
one handler and gives other threads a `Waker` that posts one coalesced
wake to the main run loop. Wakes and the frame clock run in the common
run loop modes, so menus, sheets, and a live resize do not stop frames.
Its scripted host also runs on Linux with a virtual clock. The native clock is
a `CADisplayLink` attached to the view (macOS 14+); drawables are acquired just
before encoding. An idle clock draws the first request immediately. Live edge
drags use resize transactions. Other external resizes wait for the clock,
coalescing bursts to avoid blocking the window manager on its two drawables.
Hidden/off-display views and absent clocks use transactional fallback for pending resizes too.
Without a clock, follow-ups share one main-queue closure delayed by the refresh
estimate, yielding to input/timers. Programmatic sizing uses ordinary frames.

`gallery --latency --lead-ms=N --drawables=N` measures input to screen
with wheel events, 120 a second (one at a random point of each 8.3 ms
slot), made as `CGEvent`s and handed to the view from the main queue
(`CGEventPostToPid` delivered nothing to a window the real pointer was
not over, so the window server's delivery is not measured). Latency is
from an event's OS timestamp to the `presentedTime` of its frame. Apple
M4 Pro, 120 Hz, 180 events per run, 4 or 5 runs a row (ms; p50 is the
median of the runs' p50, with their range):

| Frame lead | 2 drawables: p50 (range), p95, max | 3 drawables: p50 (range), p95, max |
| --- | --- | --- |
| none | 32.0 (26.9-34.5), 36.5, 39.3 | 34.8 (32.0-44.0), 39.6, 49.2; 60 of 970 frames late |
| 3 ms | 33.9 (26.4-38.2), 38.1, 43.2 | 41.1 (34.4-46.7), 45.9, 51.8 |
| 4 ms | 37.5 (31.2-39.5), 41.6, 43.9 | 38.5 (26.3-42.2), 43.0, 47.6 |
| 5 ms | 32.6 (27.2-38.2), 36.5, 43.0 | 36.6 (34.9-43.3), 41.1, 49.3 |
| 6 ms | 31.4 (28.4-40.5), 35.5, 45.7 | 37.2 (30.8-41.1), 41.5, 46.6; 26 of 971 late |

Runs of one configuration differ by more than the configurations do. At
120 frames a second both drawables are always in flight, so a frame waits
for one to be released for most of a refresh (the render phase's median
is 6 to 8 ms with two drawables), by an amount that depends on the run's
phase. No lead beat none, a third drawable cost about 4 ms and some late
frames, and no two-drawable run missed a refresh. The default is no lead
and two drawables. A `CAMetalDisplayLink` presented every frame 42 ms
after its callback, whatever its settings, so the host does not use it.
With the layer's display sync off, the system reports about 3 ms; no one
has checked that with a camera, so it is an option, not the default.

Desk uses the 3 ms lead and three drawables with one ordinary acquisition
in flight on a worker. Its UI thread still builds and captures frames while
acquisition waits. The window defers layer changes while the worker holds
it, discards a stale drawable on return, then resumes transactional resize
at the latest size. An empty or wrong-sized ordinary reply delays the next
acquisition while preserving the pending redraw. Other work can still
request a frame. Raw host windows retain the direct acquisition path.

## Measuring (`ev-gauge`)

Each crate exports its cases behind a `perf` feature. `ev-view perf`
runs them all and compares time, allocations, and instructions per
sample with [desk-baseline.json](../../perf/desk-baseline.json).

```sh
make desk-perf             # run every case and compare
make desk-perf-baseline    # record a new baseline
make desk-check desk-test  # format, clippy, tests
```

One M4 Pro release comparison used offscreen Metal/CoreText, one warm-up
and one timed round (load 2.19-2.33). The expansion fixture has 101 nodes
and three warm tiles. GPU waits were outside samples; display cadence is unmeasured.

| Case | Before p95 | After p95 | Samples | Median allocs before/after |
| --- | --- | --- | --- | --- |
| `desk.preview_scroll_4k` | 21.5 us | 17.6 us | 96 each | 0/0 |
| `desk.preview_edit_200k` | 3.15 ms | 3.14 ms | 60 each | 17/17 |
| `desk.preview_expand_open` (warm ready paint) | - | 65.7 us | 60 | -/42 |
| `desk.preview_expand_resize` (one frame; convergence outside) | - | 34.9 us | 300 | -/49 |

The Graph accounting API retains metadata only for watched timelines. Its
numeric runtime qualifies current-fold inputs, retains one cancellable blocking
job and the latest request, and joins that job before acknowledging suspension.
Sorts and result destruction remain synchronous; plain Hub teardown can abort
the async owner before its join. Snapshot retirement can retain a draining
256-handle batch beside a queued batch; overload frees on the caller, with no
byte bound. Graph glyph jobs, navigation and screen are not built yet. On arm64,
`Node` grew from 96 to
120 bytes. For the 70,051-node rich fixture, added retained metadata is
estimated at 3,516,272 bytes from inline fields and Arc layouts; this is
not RSS. In one paired release run, `live.timeline.watch_100k` p95 rose
from 22.101 to 24.982 ms (10 samples each), with 5,884 more allocations
and 3,687,720 more requested bytes per derivation. A separate pair for
the shell-identity fix measured 23.077 to 23.638 ms with unchanged
allocations. Full watched derivation remains above its unchanged 20 ms
report-only target. At the shell-identity checkpoint, the fixed
`live.timeline.aggregate_100k` measured
5.983 ms p95 (30 samples), excluding returned-result destruction. These
samples establish neither frame cadence nor cancellation or retirement
bounds; no budget was raised. The new numeric runtime has not been timed.

Chart glyphs have one owned blocking job and the latest complete admitted key
set. Hide closes posting before cancellation; a close receipt follows the join.
Running time and screenshot readiness require a completed paint of the exact
current glyph set. Stale hints are consumed before requesting a frame, with
32-hint limits per wake and per frame. This lifecycle has not been timed.

The window tests share `crates/ev-desk/tests/desk/main.rs`, with modules
under `desk/`. Add a topic as `desk/<name>.rs` and one alphabetical
`mod <name>;` line in `main.rs`. Each binary links the whole application,
so a binary per topic costs gigabytes. Only tests that need their own
process use a separate target. Run one module or test:

```sh
cargo test -p ev-desk --all-features --test desk composer::
cargo test -p ev-desk --all-features --test desk composer::a_pick_sends_nothing_and_the_next_send_carries_configure_then_submit_once -- --exact
```

`desk_no_alloc.rs` is its own binary because it installs a global
allocator and arms a process-wide allocation trap.

`ev-ui` and `ev-live` do the same (`--test ui`, `--test live`).

The cases that state the goal:

| Case | Load | Measures |
| --- | --- | --- |
| `desk.firehose` | 5,000 sessions whose summaries change, 4 tabs streaming, 100,000 events per second | UI-thread frame time and allocations |
| `desk.scroll` | A 300,000-event session, wheel steps | Frame time, allocations, missed refreshes |
| `desk.stream` | One streaming answer in view | Frame time and allocations |
| `desk.directory_50k` | A new listing of 50,000 sessions | Frame time during the listing |
| `desk.open_300k` | Opening a 300,000-event session | Time to first frame, worst frame |
| `desk.tab_switch` | Switching between open tabs | Frame time |
| `desk.tab_catch_up` | Showing a tab for the first time after its session replayed 20,000 events hidden | The costliest frame from the switch until the tab shows the rows (a worker builds them) |
| `desk.resize` | A live resize of a long session | Frame time |
| `desk.idle` | Background traffic, nothing in view changes | Wakes and frames (zero), CPU |
| `desk.fetch_after_fold` | Rows in view after a closed call with 100,000 result rows under it | Frame time independent of the hidden rows |
| `desk.terminal_busy` | A terminal tab on a program that redraws the screen 60 times a second | Frame time, allocations (zero), lines built |
| `desk.archives_10k_scroll` | The Archives page over 10,000 archived records, wheel steps | Frame time and allocations: the UI thread reads only the rows in view |
| `desk.palette_*` | The open palette over 1,000, 10,000 or 50,000 sessions (`all`, `query`, `files`; `steady`; `keystroke`) | Frame time and the items the UI thread builds |
| `desk.draft_type_10k`, `desk.draft_scroll_10k` | The draft editor open on a draft of 10,000 lines: one character typed mid-draft; a steady scroll (budgets are `edit.type`'s and `edit.scroll`'s) | Frame time of the whole window; allocations (scroll: zero) |

Cases also report counters (draw calls, bytes uploaded, chunks built);
[perf records](../../perf/README.md) describe the baseline and historical numbers.

Tests do not assert on wall-clock limits or on the text of a backtrace
(a build without debug info has none). A test builds its rig paused
(`Rig::new_paused`) when its meaning depends on nothing arriving.

### Native selection timing

On macOS, run the same drag in the Desk showcase with the trace off and on.
Use the same visible display and window size for both runs.

```sh
cargo build --release -p ev-desk --features native-measure
EV_DESK_SELECTION_MEASURE=off target/release/ev-view showcase
EV_DESK_SELECTION_MEASURE=on target/release/ev-view showcase
```

The fixture drags across history while a second visible pane follows its
streaming tail. Both runs verify the exact selected text and report frame
cadence and CPU cost. The trace also matches each new painted selection to
its earliest reported Metal presentation. It counts effective inputs that
never produced a new paint separately from missing drawable reports. The
timing starts on the synthetic input producer and ends at Metal's drawable
timestamp. It omits hardware input, window-server input delivery and scanout
measurement. Set `EV_DESK_SELECTION_MEASURE_STAY=1` to leave the window open
after the report for a visual check.

Set `EV_DESK_SELECTION_EDGE=top` in both runs to start lower in the feed,
then hold the pointer above the viewport until the selection reaches the
top. This run checks the final scroll position and exact selected text.
The trace separately reports display gaps and application-to-display
time for extents changed by autoscroll during the stationary hold.

The trace also shows time spent acquiring a drawable, creating the command
buffer, encoding commands, and calling commit. Waiting for the atlas batch
lock is part of atlas time. For a resize transaction, the wait for scheduling
is measured separately. Commit entry to reported display includes GPU
execution and display scheduling.

To measure a file completion during the same drag, set
`EV_DESK_SELECTION_MAIL=hold` for the control or
`EV_DESK_SELECTION_MAIL=deliver` for the pressure run. Both stage the same
hidden text tab. The pressure run releases a synthetic 1 MB file through the
usual Desk inbox halfway through input. The report verifies the version, byte
count, and adoption during the drag, and shows costs for the adopting frame.

From the checkout, set `EV_DESK_SELECTION_PERSIST=hold` or `write` to add a
private seeded workbench. Both modes use fresh records under
`.agi.local/selection-persist`. The write case changes a hidden draft twice and
verifies successful background enqueues during the drag. The report checks
the final draft on disk before quit flushes any records. Combine this option
with the file reply options to exercise both workloads in one window.

### Native live-resize timing

Use the same macOS release build with `native-measure` enabled. Start a
window with a streaming feed, then drag its native window edge after
the command prints `ready`.

```sh
EV_DESK_WINDOW=1000x650 EV_DESK_RESIZE_MEASURE=on target/release/ev-view showcase
```

Repeat the gesture if the command asks for another resize. The run ends
after recording at least three frames with AppKit live resize and the
Metal layer transaction flag both set, followed by a normal frame once
the drag ends. The feed must continue following new output during the
trial. The report matches the resize scheduling waits and presentation
times to their draw serials. Callback-to-display timing starts at the
host frame callback. Single-frame gestures verify the transaction
path. Display gaps and feed progress within a gesture require multiple
frames in that gesture.

Use `EV_DESK_RESIZE_MEASURE=off` for frame timing without the detailed
draw trace, and `EV_DESK_RESIZE_MEASURE_STAY=1` to inspect the final window.

## Measuring layout

Spacing is declared in `theme.rs`, `chrome/metrics.rs` and the padding,
gap and inset calls across `ev-desk`. The [component gallery](component-gallery.md)
compares real widgets. These showcase options work on any pose and cost
nothing when off.

- `EV_DESK_LAYOUT=DIR` writes `DIR/<pose>.json` for each pose: the laid-out
  tree after the pose settled. Per node: index, parent, kind, label,
  rectangle in window points, padding, gap, direction, flags (`hit`,
  `focus`, `clip`, `scroll`, `float`), and for text its content (cut to
  80 characters), first baseline, font size, line height and line count.
  The format is in `crates/ev-ui/src/dump.rs`.
  Virtual lists (the feed, the sidebar's session list) draw retained
  rows, not nodes. While a pose is dumped or guided, each list reports
  what it showed, and the dump lists it after the table's nodes. Such a
  node has `surface` (the index of the node the list fills) and its own
  `kind`: `row` (parent: the surface node; `name` is the kind of the row
  and the first 80 characters of its text), and, with the row as parent,
  `text` (one painted line: `rect`, `baseline`, `size`, `line_height`; the
  content is in the row's name), `box` (a background or rule), `icon` and
  `image`. Children of a row are sorted from top to bottom, and only what
  reaches the list's viewport is listed. The tab strip, the palette and
  the other lists made of nodes need none of this.
- `EV_DESK_GUIDES=boxes,padding,gaps,baselines,grid,lefts` (or `1` for all)
  paints guides over the pose: container outlines, padding as a green
  tint, the space between siblings as an orange tint, text baselines as
  red hairlines, blue ticks at the left edge of each text line inside a
  list's rows (`lefts`), and rulers along the top and left with ticks
  every 4 points and labels every 40 (the left ones are written one digit
  under the other, so the ruler is 7 points wide). List one name to see one thing at a time.

```sh
EV_DESK_SHOTS=dense-feed EV_DESK_LAYOUT=/tmp/dumps EV_DESK_GUIDES=1 \
  cargo run --release -p ev-desk -- showcase --auto --screenshot /tmp/shots
```

`scripts/desk-layout.py` (standard library; run it with `python3 -I`)
measures the dumps:

| Command | Shows | Example |
| --- | --- | --- |
| `gaps <dump>` | Each distinct padding, gap and sibling distance, with counts and node names | `python3 -I scripts/desk-layout.py gaps /tmp/dumps/dense-feed.json` |
| `edges <dump>` | Distinct left and right edges of text and boxes; an edge within 3 points of a more common one, and baselines in one row that differ by 3 or less | `... edges /tmp/dumps/dense-feed.json` |
| `scale <dump>` | Off-scale declared padding and gaps, with node names | `... scale /tmp/dumps/home.json` |
| `diff <a> <b>` | Nodes that moved or resized between two dumps | `... diff before/home.json after/home.json` |
| `rhythm <dump>` | The distances between consecutive blocks of each virtual list: between rows, and between the blocks of a row | `... rhythm /tmp/dumps/01-feed-light.json` |
| `lefts <dump> --within X,Y,W,H` | The distinct x where text or icons start in a region, from the leftmost or `--origin X`, with counts | `... lefts /tmp/dumps/01-feed-light.json --within 272,75,848,689` |
| `all <dir>` | Per-pose counts for distinct spacings, off-scale authored values and measured distances, near-miss edges and baselines | `... all /tmp/dumps` |
| `selftest` | Checks the script on `scripts/fixtures/` | `python3 -I scripts/desk-layout.py selftest` |

Use `--scale` with a comma-separated list to override the [default](design-system.md#layout-and-type).
The `off:dist` count in `all` covers measured sibling distances, including
centering and spacers. Review off-scale authored values in context.

## Status

| Part | State |
| --- | --- |
| `ev-gauge` | Present; no instruction counts on Linux |
| `ev-draw` | Present: the headless core, the CoreText backend, the Metal renderer, and the image store. Right-to-left text is not laid out correctly |
| `ev-fonts` | Present: IBM Plex Sans and Mono, registered per process for the windows and the editor |
| `ev-host` | Present: AppKit host and scripted host. Input-method composition with a real input method, file drops, and how a live resize looks were not exercised by a person |
| `ev-live` | Present: slots, the row tree, the directory (nested and filtered by the hub, with a child session under its parent), follows, the hub, the firehose, the `ev-client` source with requests (commands and their outcomes by request id, blobs, models), and a row model with merged shell surfaces, attachments, tables and typed links |
| `ev-ui` | Present: the toolkit, surfaces, the prepare pool, the gallery window, and `App::paint_float` for what a floating layer draws itself |
| `ev-desk` | Present: the window frame (the sidebar and per-pane 36-point tab strips with view menus, drag-to-edge splitting, dividers, horizontal overflow and native workbench restore), tabs, the sidebar from the hub's rows, the feed with painters for every row of the model (merged shell surfaces, attachments with image loading and a preview, Mermaid and SVG pictures, typed links, search, approvals and questions answered on their own rows), the composer (send, steer and queue, stop, control, drafts, a closed session's line, some slash commands, and the model and effort pickers), the command palette (all, sessions, actions, commands, machines and files scopes, ranked off the UI thread), the Files, Details and Prompt views in the strip, records, and the `showcase` and `perf` commands. The feed's looks were matched element by element to the old viewer on the paired captures `dense-answer`, `dense-feed`, `composer-empty` and `recorded-multiturn`: type scale, spacing by the kind of the row above, prompt bubbles, code, tool rows and groups, results and diffs, the turn header and end, the closing note, the jump control. The showcase takes numbered poses (`showcase --auto`). The file editor (`ev-edit`) and Markdown preview, Settings, Archives, Changes, Machine host/Refresh/memory, and Timeline Chart are built; their area matrices track limits. Not built: comments, mentions, the slash commands that say "is not built yet" (new, fold, fork and others), the remaining Machine inventories/activity, Timeline Graph, image sources, and feed/SVG diagram expansion. Ready Mermaid diagrams expand in file previews; synthetic native poses cover both themes. Known gaps: a table sits 4.5 points above the old one on `dense-answer`, and the other panels of the old inspector are not built |

## Related

- [Viewer overview](../ev-view/README.md): the viewer ev-desk replaces.
- [Parity](parity.md): what must match the old viewer before it goes.
- [Architecture](../architecture.md): the server side of the events.
- [Smoke test and state round trip](smoke.md): `scripts/desk-smoke.sh` and
  `scripts/desk-state-roundtrip.sh`.
- [Contributing](../../CONTRIBUTING.md): the rules for a change.
