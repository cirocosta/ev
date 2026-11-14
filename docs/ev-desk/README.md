# ev-desk architecture

ev-desk is the clean-slate replacement of ev's desktop viewer and of the
UI framework under it. It replaces `ev-gui`, `ev-gui-layout`,
`ev-gui-macros`, `ev-view`, `ev-view-ui`, `ev-view-document`,
`ev-view-editor`, and `ev-view-terminal`. It shares no code with them.
When ev-desk reaches parity, those eight crates are deleted.

This page states the design rules, the crates, the threads, and how a
change is measured. Read it before you add code to any `ev-desk` crate.
[Status](#status) lists what exists today; the rest of the page is the
contract that the code is built to.

## The goal

One window shows thousands of sessions, several of them open in tabs,
each receiving fast streams of events and tool calls. The viewer must
hold the display's refresh rate (120 Hz) through all of it, and an input
must reach the screen in the next refresh.

The old viewer does its work on the main thread: it folds events, builds
rows, parses Markdown, shapes text, rebuilds an element tree for each
frame, and encodes the whole scene again for each present. Each step was
tuned, but each one grows with the data.

## Design rules

1. **The UI thread pays for pixels, not for data.** Work whose cost grows
   with events, sessions, or text length runs on other threads. A frame's
   cost grows only with what is in view.
2. **State flows as snapshots, not as queues.** A producer publishes its
   newest immutable snapshot. The UI thread reads the newest one at the
   start of a frame. A burst of 10,000 events costs the UI thread one
   pointer load, and the UI can never fall behind a producer.
3. **Retain what did not change.** A row's drawing is an immutable
   display chunk, built once per (content, width) and kept on the GPU.
   Scrolling changes offsets; it does not rebuild or upload rows.
4. **A steady frame allocates nothing.** Per-frame memory comes from
   arenas and retained buffers. The perf gate counts allocations.
5. **An idle window draws nothing.** A frame is drawn only for input, a
   new snapshot of something in view, or a running animation.
6. **Every claim has a perf case.** A cost stated in a comment or in this
   page names the case that measures it.

## Crates

```mermaid
flowchart TD
    D["ev-desk (application)"] --> U["ev-ui (toolkit)"]
    D --> L["ev-live (data plane)"]
    U --> H["ev-host (OS windows and input)"]
    U --> R["ev-draw (text, chunks, renderer)"]
    L --> C["ev-client"]
    L --> P["ev-protocol"]
    D -.->|"perf feature"| G["ev-gauge (measurement)"]
```

| Crate | Owns | May depend on (ev crates) |
| --- | --- | --- |
| `ev-gauge` | Perf cases, samples, counting allocator, instruction counters, baseline comparison | none |
| `ev-draw` | Geometry, color, fonts, shaping, line breaking, glyph atlas, display chunks, frames, the Metal and headless renderers | `ev-gauge` |
| `ev-host` | The OS: application run loop, windows, display link, pointer, keys, text input (IME), clipboard, menus, cursors, wakes from other threads, a scripted host for tests | `ev-gauge` |
| `ev-ui` | Frame scheduling, layout, widgets, focus and key dispatch, virtual lists, text input, the prepare pool | `ev-draw`, `ev-host`, `ev-gauge` |
| `ev-live` | Connections, follows, decoding, folding, the row model, Markdown blocks, the session directory, snapshots, requests | `ev-protocol`, `ev-client`, `ev-gauge` |
| `ev-desk` | The application: window, sidebar, tabs, feed cards, composer, panels, policy | all of the above, `ev-mermaid`, `ev-visuals` |

`ev-live` has no drawing dependency, so another client can use it, and
its tests run on Linux. `ev-draw` and `ev-host` do not know each other;
`ev-ui` joins a host window to a renderer.
[check-crates.sh](../../scripts/check-crates.sh) enforces the table.

Unsafe code is denied in the workspace. Only these modules allow it,
each a binding to the OS behind a safe interface: `ev_host::mac`,
`ev_draw::metal`, `ev_draw::text::coretext`, and `ev_gauge::alloc` and
`ev_gauge::cpu`.

## Threads

```mermaid
flowchart LR
    S["servers"] -->|"NDJSON streams"| IO["live runtime"]
    IO -->|"snapshots"| PUB["published slots"]
    PUB --> UI["UI thread"]
    PUB --> PREP["prepare pool"]
    PREP -->|"display chunks"| UI
    UI -->|"frame"| GPU["Metal"]
    UI -->|"requests"| IO
```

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
after each wake. A replaced snapshot is dropped on the runtime, never on
the UI thread.

**Watching and following are different jobs.** The viewer *watches*
every session through the **directory**: one snapshot of the summaries
of all sessions on all machines, sorted and nested. It is rebuilt on the
runtime, so 50,000 sessions cost the UI thread only the rows in view.
The viewer *follows* a session, which means it keeps the session's
`Transcript`, only for open tabs, the children those tabs show inline,
and a few recently closed tabs. A follow is an async task, not a thread.

Each follow is one task: read, decode, fold with
`ev_protocol::Transcript` (the fold stays the single authority), then
update the session's rows from what the fold touched. Long replays
decode on a blocking pool so they do not stall other follows. The task
publishes at most once per display refresh.

A session snapshot holds everything a frame needs, so the UI never reads
a transcript: the rows, the streamed text, status, controller, pending
approvals and questions, the plan, totals, and connection state.

**Rows** are a persistent tree: nodes of up to 32 children behind
`Arc`s, each with a count. A new snapshot shares every node that did not
change, and `diff(old, new)` walks only nodes that differ by pointer, so
a consumer that skipped ten snapshots still pays only for what changed.
A row has a stable `RowId`, a revision, a depth, and its content. The
tree holds folded rows too: folding is the UI's own projection, so a
click folds in the same frame with no round trip to the runtime.

Row ids survive the changes this application makes: a streamed block
keeps its id when the recorded message replaces it, and a row that
changes kind keeps its id.

Sources are a trait: `watch` yields directory changes and `follow`
yields batches of signals. The production source is `ev-client`. Today
it watches by polling the listing with an entity tag; a server route
that streams summary changes per machine will replace the poll without
a change above the trait. The `firehose` source generates sessions and
events in process at a chosen rate, for perf cases and the showcase.

## Drawing (`ev-draw`)

One **instance** format draws everything: a rectangle with a fill, a
corner radius, a border, and an optional glyph or image from the atlas.
A row's paint order is therefore just the order of its instances.

A **chunk** is an immutable run of instances in local coordinates, with
its hit regions and text layouts beside it. It has two sublayers: `back`
(backgrounds) and `fore` (text and icons). Its instances live in a
GPU-resident **arena** that prepare threads write into directly. A range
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
content below it. Slots are frame-global. The order is, for each layer
from the bottom: its `back` ranges, its transient `mid` instances
(selection, hover), its `fore` ranges, its transient `over` instances
(carets, focus rings). Rows of one list never overlap, so one layer is
enough for them; everything in a higher layer is above everything in a
lower one, whatever its segment, so a focus ring in the feed stays under
a menu. The renderer draws each layer's non-empty segments in turn, one
instanced draw call per segment (and per arena block it spans); every
atlas page is bound at once, so paint order stays exact. Nothing is
sorted or flattened. The index list is laid out layer by layer and kept
while the span lists and the layer boundaries are the same, so when the
same rows stay in view a scroll step writes only the slot table. The
scroll offset is latched into the slot table just before the frame is
committed.

**Text** is shaped in two steps on the prepare pool: shaping, which does
not depend on width and is cached with the row, and line breaking for a
width. A resize therefore only breaks lines again. Glyphs rasterize into
a shared CPU atlas on the thread that needs them; the renderer uploads
changed regions when it renders a frame, after the frame's chunks are
chosen and before the draw, and the UI thread never waits
on an atlas lock. A headless text backend with fixed metrics makes
layout deterministic in tests.

Renderers: `metal` draws; `null` validates and counts (draws, instances,
bytes uploaded) for tests and for cases that need no GPU.

## Toolkit (`ev-ui`)

The chrome (bars, tabs, buttons, menus, dialogs) is declared again each
frame into a flat node array in the frame arena. Layout takes three
passes over it: widths, then text wrapping, then heights and positions.
Sizes are fixed, fit, grow, or percent; containers are rows or columns
with gap, padding, and alignment; floating layers hold menus and
tooltips. No element objects, boxed closures, or solver exist.

Every node has a stable id, a role, and a label. After a frame, the
**geometry table** keeps each node's id, role, label, and rectangle
until the next frame. Input is dispatched against it, because it is what
was on screen. Drag and drop, the text input client, and accessibility
read it between frames. Widget state lives in a retained table by id.

Content that can grow without bound (a feed, the sidebar) is a
**surface**: a virtual list over a snapshot. It keeps a height index, an
anchor, the folds, and the chunks of rows near the view. An anchor is
either the tail or a (row id, offset within the row) pair; when its row
disappears, the nearest surviving row takes over. New snapshots, new
heights, and resizes never move the reader, and no correction pass
exists. The editor and the terminal are not surfaces: each has its own
retained model that the UI thread edits.

**Prepare** turns a row's content into its height and chunk for a width.
It is a pure function that the application supplies. The rules:

- The pool prepares the rows nearest the view first, several screens
  ahead, and drops jobs for revisions that were replaced.
- A row in view with no chunk (a click that unfolds a card) is prepared
  on the UI thread within a budget of 2 ms per frame.
- A row whose new revision is not ready draws its previous chunk.
- A resize re-breaks only rows near the view; other rows keep an
  estimated height until the reader approaches them.
- A row never takes longer than the budget: a large diff or tool output
  is many rows of a few lines each.

## Host (`ev-host`)

`ev-host` wraps AppKit through the `objc2` crates. It delivers events to
one handler and gives other threads a `Waker` that posts one coalesced
wake to the main run loop. Wakes and the frame clock run in the common
run loop modes, so menus, sheets, and a live resize do not stop frames.
Its scripted host runs the same handler with a virtual clock and no OS,
on Linux too.

The frame clock is a `CADisplayLink` from the view, which macOS 14
added, so ev-desk needs macOS 14. The renderer acquires the drawable
itself, as the last step before it encodes the pass. When the clock is
idle, the first request draws at once and does not wait for a tick.
During a live resize each frame is presented inside the resize
transaction.

Measured from a stimulus to the presented frame, on an Apple M4 Pro at
120 Hz (`host_demo latency`): about 29 ms for a frame on the clock, 22 ms
for the immediate frame after idle, and 24 ms with the frame delayed to
4 ms before the refresh (`frame_lead`), which samples input later. A
`CAMetalDisplayLink` presented every frame 42 ms after its callback,
whatever its settings, which is why the host does not use it. With the
layer's display sync off, the system reports about 3 ms; no one has
checked that number with a camera, so it is an option, not the default.

## Measuring (`ev-gauge`)

Each crate exports its cases behind a `perf` feature. `ev-desk perf`
runs them all and compares time, allocations, and instructions per
sample with [desk-baseline.json](../../perf/desk-baseline.json).

```sh
make desk-perf             # run every case and compare
make desk-perf-baseline    # record a new baseline
make desk-check desk-test  # format, clippy, tests
```

The cases that state the goal:

| Case | Load | Measures |
| --- | --- | --- |
| `desk.firehose` | 5,000 sessions whose summaries change, 4 tabs streaming, 100,000 events per second | UI-thread frame time and allocations |
| `desk.scroll` | A 300,000-event session, wheel steps | Frame time, allocations, missed refreshes |
| `desk.stream` | One streaming answer in view | Frame time and allocations |
| `desk.directory_50k` | A new listing of 50,000 sessions | Frame time during the listing |
| `desk.open_300k` | Opening a 300,000-event session | Time to first frame, worst frame |
| `desk.tab_switch` | Switching between open tabs | Frame time |
| `desk.resize` | A live resize of a long session | Frame time |
| `desk.latency` | A key, a wheel step, and a server event | Time to the presented frame, on real Metal |
| `desk.idle` | Background traffic, nothing in view changes | Wakes and frames (zero), CPU |
| `desk.memory` | 5,000 sessions | Resident and GPU memory |

Cases also report deterministic counters: draw calls, bytes uploaded,
and chunks built. The old viewer's numbers for the loads it can run, on
the same machine, are kept in the baseline's note as the reference.

## Status

| Part | State |
| --- | --- |
| Crate skeletons, dependency check, make targets | Present |
| `ev-gauge` | Present; no instruction counts on Linux |
| `ev-draw` | Present: the headless core, the CoreText backend, and the Metal renderer. Right-to-left text is not laid out correctly |
| `ev-host` | Present: AppKit host and scripted host. Input-method composition with a real input method, file drops, and how a live resize looks were not exercised by a person |
| `ev-live` | Slots, the row tree, the directory, follows, the hub, and the firehose are present, with a simple row model. The `ev-client` source and requests are not |
| `ev-ui` | In review: the toolkit core and surfaces exist on a branch |
| `ev-desk` | Planned |

## Related

- [Viewer overview](../ev-view/README.md): the viewer that ev-desk
  replaces, and its features.
- [Architecture](../architecture.md): the server side of the events.
- [Contributing](../../CONTRIBUTING.md): the rules for a change.
