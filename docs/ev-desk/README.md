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
   display chunk, built once per (content, width, theme) and kept on the
   GPU. Scrolling changes offsets; it does not rebuild or upload rows.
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

Unsafe code is denied in the workspace. Only three modules allow it,
each a platform binding: `ev_host::mac`, `ev_draw::metal`, and
`ev_draw::text::coretext`. Each wraps the OS behind a safe interface.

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

A follow is an async task, not a thread, so 5,000 followed sessions cost
5,000 small tasks on a few workers.

## Data plane (`ev-live`)

The `Hub` owns the runtime. The UI talks to it through two things:
commands (open, close, submit, decide) and published slots.

A **published slot** holds an `Arc` of the newest snapshot and a
generation number. `publish` swaps the `Arc`, raises the generation, and
sends one coalesced wake to the UI thread. A wake is a hint: the UI reads
the slot at the start of each frame and again after each wake.

Each followed session is one task: read, decode, fold with
`ev_protocol::Transcript` (the fold stays the single authority), then
update the session's **rows**. A row has a stable `RowId`, a revision
that rises when its content changes, and an `Arc` of its content. Rows
live in chunks of 64 behind `Arc`s, so a new snapshot shares every chunk
that did not change. The task publishes at most once per display refresh.

The **directory** is one snapshot of every session on every machine,
sorted and nested, with the changes since the previous one. It is built
on the runtime after each listing, so 50,000 sessions cost the UI thread
nothing but the rows in view.

Sources are a trait. The production source is `ev-client`; the
`firehose` source generates sessions and events in process at a chosen
rate, for the perf cases and for `ev-desk showcase`.

## Drawing (`ev-draw`)

A **chunk** is an immutable display list in local coordinates: quads,
glyph runs, images, and hit regions. The renderer uploads a chunk's
instances to the GPU once and frees them when the chunk drops.

A **frame** is a short list of layers. A layer has a clip and a list of
(chunk, offset) pairs, plus a small transient chunk for what the UI
thread draws directly (chrome, hover, selection, carets). Encoding a
frame is one instanced draw per chunk and primitive kind, with the
offset as a per-draw constant. No sort and no flattening happen.

**Text** is shaped with CoreText on the prepare pool into `TextLayout`s
(lines, glyphs, positions, clusters for selection). Glyphs rasterize
into a shared CPU atlas on the thread that needs them; the renderer
uploads the changed atlas regions at the start of a frame. A headless
text backend with fixed metrics makes layout deterministic for tests.

Renderers: `metal` draws; `null` validates and counts frames for tests
and for perf cases that measure the UI thread without a GPU.

## Toolkit (`ev-ui`)

The chrome (bars, tabs, buttons, menus, dialogs) is declared again each
frame into a flat node array in the frame arena and laid out in one pass
with box constraints: fixed, fit, grow, percent; rows and columns; gap,
padding, alignment; floating layers. No element objects, no boxed
closures, and no solver exist. Widget state lives in a retained table
keyed by a stable id.

Content that can grow without bound (a feed, the sidebar, an editor, a
terminal) is a **surface**: a virtual list over a snapshot. A surface
keeps a height index, an anchor of (row id, offset within the row), and
the chunks of the rows near the view. Because the anchor is a row id,
new snapshots, new heights, and resizes never move the reader, and no
correction pass exists.

**Prepare** turns a row's content into its height and chunk for a width.
It is a pure function that the application supplies. The surface runs it
on the prepare pool, nearest rows first, several screens ahead of the
view. A row in view that has no chunk yet (a click that unfolds a card)
is prepared on the UI thread within a budget of 2 ms per frame, so a
click answers in the same frame.

Input is dispatched against the frame that was on screen. Hover, press,
and focus highlights are drawn in the transient chunk above retained
chunks, so they never rebuild a row.

## Host (`ev-host`)

`ev-host` wraps AppKit through the `objc2` crates. It delivers events to
one handler, runs a display link per window, and gives other threads a
`Waker` that posts one coalesced wake to the main run loop. Its scripted
host runs the same handler with a virtual clock and no OS, on Linux too.

The frame clock is `CADisplayLink`, which macOS 14 added, so ev-desk
needs macOS 14.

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

| Case | Load | What it measures on the UI thread |
| --- | --- | --- |
| `desk.firehose` | 5,000 live sessions, 100,000 events per second, 4 tabs in view | Frame time and allocations per frame |
| `desk.scroll` | A 300,000-event session, wheel steps | Frame time and allocations per frame |
| `desk.stream` | One streaming answer in view | Frame time and allocations per frame |
| `desk.directory_50k` | A new listing of 50,000 sessions | Frame time during the listing |
| `desk.open_300k` | Opening a 300,000-event session | Time to first frame and the worst frame |

The old viewer's numbers for the same loads, on the same machine, are
the reference to beat; they are recorded with each baseline.

## Status

| Part | State |
| --- | --- |
| Crate skeletons, dependency check, make targets | Present |
| `ev-gauge` | Planned |
| `ev-draw` | Planned |
| `ev-host` | Planned |
| `ev-ui` | Planned |
| `ev-live` | Planned |
| `ev-desk` | Planned |

## Related

- [Viewer overview](../ev-view/README.md): the viewer that ev-desk
  replaces, and its features.
- [Architecture](../architecture.md): the server side of the events.
- [Contributing](../../CONTRIBUTING.md): the rules for a change.
