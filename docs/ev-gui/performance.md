# Performance

The ev-gui user interface framework powers the viewer, ev's macOS app.
A session is one unit of agent work, and its feed is the viewer surface
that shows it. The framework keeps idle windows idle and reuses cached
work, so long feeds do not rebuild every view on every frame. The viewer's
`ev-view perf` command checks for regressions. Read the
[ev-gui overview](README.md), [Frames](frames.md), and
[Rendering](rendering.md) first for the frame model these mechanisms act on.

## How ev measures

A benchmark case measures a frame or another unit of work, such as decoding
events. Drawing cases build real views through the macOS platform in a hidden
window: render, layout, prepaint, and paint produce a scene, the drawing
commands for a frame. CoreText, the macOS text engine, shapes the text, and
most drawing cases stop there, without submitting the scene to the graphics
processing unit (GPU).

The `render.*` and `output.*` cases also submit the scene to the GPU off
screen and report GPU execution time separately. `render.represent` submits
the last scene again without building a new one.

Most feed scroll cases, including `transcript.scroll` and `render.scroll`,
start at the end of the feed and fail when a frame's scroll position does
not change. A list clamped at either end redraws the same scene, so without
this check a case could time a static redraw instead of a scroll.
`sidebar.scroll` has no such check. The runner lives in
[bench.rs](../../crates/ev-view/src/bench.rs), and the feed cases live in
[session/perf.rs](../../crates/ev-view/src/session/perf.rs).

The `ev-view perf` command gates instructions, allocations, and timings
against [perf-baseline.json](../../perf-baseline.json); see
[Performance runs](../ev-view/development.md#performance-runs) for build
commands, gate rules, and baseline updates. For live tracing with
`EV_VIEW_TRACE`, read
[Perf instrumentation](../ev-view/components.md#perf-instrumentation).

## Recorded costs and frame budgets

The following values come from the gated
[perf-baseline.json](../../perf-baseline.json), whose hardware note names an
Apple M2 (Mac14,2) running macOS 15.6.1. The file records per-case conditions
and marks high-load entries as provisional; none of these selected entries
is provisional. These are recorded reference values, not measurements of
your machine.

Here, p50 is the median sample duration, and p95 is the 95th percentile.
Allocation and instruction counts are medians per sample on the thread that
times the work. The duration columns use milliseconds. Each case also has
a p95 budget, an absolute limit: on a quiet machine, `ev-view perf` fails a
case whose p95 exceeds its budget. The budget is the second argument of
the case's `Case::new` call, in microseconds. The three cases in the table
are defined in [session/perf.rs](../../crates/ev-view/src/session/perf.rs).

| Case | Work timed | p50 | p95 | p95 budget | Allocations | Instructions |
| --- | --- | --- | --- | --- | --- | --- |
| `transcript.scroll` | Draw a moving feed frame without GPU submission | 0.329 ms | 0.511 ms | 8.333 ms | 1,119 | 3,816,334 |
| `render.scroll` | Draw the same workload, then submit it to the GPU off screen and wait for it to finish | 1.101 ms | 1.373 ms | 8.333 ms | 1,120 | 3,947,433 |
| `session.first_frame` | Open a hidden session window and draw until ready | 16.347 ms | 16.561 ms | 50 ms | 10,584 | 139,945,307 |

The first-frame case includes window opening, not just drawing. The runner
also counts samples that take longer than one frame at 120 Hz (8.333 ms)
and at 60 Hz (16.667 ms), as defined in
[bench.rs](../../crates/ev-view/src/bench.rs). For cases that time frames,
these counts flag work that can miss a display refresh. The counts expose
slow samples that p95 can hide and are separate from each case's budget.

The `render.scroll` duration includes waiting for the GPU to finish. Neither
that duration nor the separate GPU execution time shows whether a visible
window gets a new frame on every display refresh;
[Measuring a change](#measuring-a-change) explains how to check that.

## How ev-gui keeps frames cheap

### Idle windows stay idle

A frame callback returns whether it needs another refresh. When it does not,
the platform stops the display link, the clock that requests frames. Work
that needs a frame wakes it again. The clock stays running for 1 s after
input, including in unfocused windows, and for 250 ms after a drawn change;
these grace periods avoid restarting it between updates. The implementation
is in [window.rs](../../crates/ev-gui/src/window.rs) and
[input_frames.rs](../../crates/ev-gui/src/window/input_frames.rs).

A window or view is dirty when it is marked as needing another draw.
Calling `notify` reports that an entity, an app-managed state object,
changed. This can mark windows that read the entity dirty; see
[From notify to a dirty window](frames.md#from-notify-to-a-dirty-window).
During a frame callback, a window draws a new scene only when it is dirty.
It can also present the existing scene, sending it to the display without
rebuilding it; [Input frames](frames.md#input-frames) explains when.

The test platform models the display link so that tests can check whether
it stops and restarts; see [VisualTestContext](testing.md#visualtestcontext).

### Reusing cached views

A view opts into caching with `AnyView::cached(style)` in
[view.rs](../../crates/ev-gui/src/view.rs). A cached view can reuse its
prepaint and paint work when its bounds, content mask, and text style match
and it is not dirty. The content mask is the region that clips its drawing.
A cached render records the entities it reads; reuse restores those
dependencies so that changes can still invalidate the view. See
[View caching](frames.md#view-caching).

Cached paint becomes a sealed scene chunk, a recorded group of drawing
primitives that ev-gui can reuse as one unit instead of inserting each
primitive again. [Rendering](rendering.md) explains chunk reuse and draw
order, which determines which overlapping shape paints on top. The
implementation is in [scene.rs](../../crates/ev-gui/src/scene.rs) and
[bounds_tree.rs](../../crates/ev-gui/src/bounds_tree.rs).

Input state such as a press or tooltip can repaint its view and ancestors
without invalidating every cached view. In contrast, `window.refresh()`
bypasses view caching for the whole window; see
[window.rs](../../crates/ev-gui/src/window.rs).

### Smaller per-element state

- An element's identity, `GlobalElementId`, is a `Copy` 64-bit hash of its
  ID path: the identifiers of the element and its ancestors that have one.
  Pushing an ID mixes it with its parent's hash, using splitmix64's
  finalizer. See
  [Identity and element state](elements.md#identity-and-element-state) and
  [element.rs](../../crates/ev-gui/src/element.rs).
- Input listeners and drag, hover, and tooltip handlers live in a box
  allocated on first use. Elements with no handlers do not allocate that
  box. See [div.rs](../../crates/ev-gui/src/elements/div.rs).
- A shaped line stores up to four decoration runs inline, avoiding a heap
  allocation for those runs when they fit. A decoration run assigns color,
  background, underline, or strikethrough to a range of text. See
  [line.rs](../../crates/ev-gui/src/text_system/line.rs).

### Text and shared resources

One app-wide line layout cache holds shaped and wrapped lines for all
windows. Its sweep evicts layouts unused for more than 1800 frames, or more
than 64 frames when the estimated retained size exceeds 16 MiB. Each window's
finished frames advance that clock, so this is not an elapsed-time limit.
The 16 MiB value is a pressure threshold, not a hard memory cap. Wrap points
cached with a line let wrapping at a new width use binary searches; see
[Text](text.md) and
[line_layout.rs](../../crates/ev-gui/src/text_system/line_layout.rs).

A glyph is a shape used to draw text. Each window keeps a map from a
glyph's render parameters (`RenderGlyphParams`) to its raster bounds and
its atlas tile, the region of a texture that holds the glyph's pixels. This
avoids repeated raster-bound and atlas lookups for glyphs the window draws
again. See
[window.rs](../../crates/ev-gui/src/window.rs).

All windows share one GPU context: the device, shader pipelines, command
queue, and sprite atlas, which stores glyph and image pixels in textures.
The renderer allocates window-sized textures for vector paths, drawing
primitives that describe shapes, only when a frame draws them. It converts
the paths to pixels in these textures before drawing. See
[metal_renderer.rs](../../crates/ev-gui/src/platform/mac/metal_renderer.rs)
and [metal_atlas.rs](../../crates/ev-gui/src/platform/mac/metal_atlas.rs).

The sharing boundary is app-wide, while each window keeps its own glyph
lookup map:

```mermaid
flowchart LR
    A["Window A (own glyph lookup map)"] -->|uses| T["App-wide line layout cache"]
    B["Window B (own glyph lookup map)"] -->|uses| T
    A -->|uses| G["Shared GPU context and sprite atlas"]
    B -->|uses| G
```

### Scene assembly and GPU work

- Scene primitives sort by draw order. Within each order, sprites
  (textured rectangles that draw glyphs and images from the atlas) are
  grouped by atlas texture. The sort reuses buffers across frames and
  takes advantage of sorted runs from cached chunks. See
  [scene.rs](../../crates/ev-gui/src/scene.rs).
- Quads, the rectangular drawing primitives, receive an empty content mask
  when later large opaque flat quads cover them entirely, avoiding shading
  hidden pixels. See [Rendering](rendering.md) for the culling rules.
- An opaque window marks the layer it draws into with Metal, Apple's GPU
  interface, as opaque, so macOS does not blend the window with the content
  behind it. See
  [metal_renderer.rs](../../crates/ev-gui/src/platform/mac/metal_renderer.rs).
- Glyphs of text that is still streaming in, such as a model reply, carry
  the time they appeared, so the GPU advances their fade-in without
  rebuilding the scene. In Low Power Mode, or when macOS reports a serious
  or critical thermal state, the window presents fade-only frames every
  other refresh. See [Animation](lists-and-animation.md#animation),
  [mac/window.rs](../../crates/ev-gui/src/platform/mac/window.rs), and
  [input_frames.rs](../../crates/ev-gui/src/window/input_frames.rs).

### Lists and long sessions

The `list` element keeps item heights in a `SumTree`, a tree that summarizes
item counts and heights so it can locate rows by scroll position. It builds
row elements near the visible region and does not reuse those elements
across frames. Use [Lists and animation](lists-and-animation.md) for list
selection and scrolling behavior; the implementation is in
[list.rs](../../crates/ev-gui/src/elements/list.rs).

The ev server, the process `ev serve` runs, owns each session. To follow a
session is to stream its events. The initial replay contains the events so
far; folding applies those events to build state. The viewer folds its first
replay on the follow's background thread and moves the needed event payloads
into the feed's `Transcript` state rather than copying them. The view takes
the completed fold instead of repeating it on the drawing thread. This keeps
long session replay work out of rendering; see
[Feed](../ev-view/feed.md) and
[following.rs](../../crates/ev-view/src/session/following.rs).

## Approaches that cost more than they save

These look like wins but measure slower, so check new ideas against them.
Figures are instruction counts from the stress and session cases.

- A stable counting sort of scene primitives, applied by swapping: fresh
  frames improve 2% to 4%, but `stress.windows_idle` grows 4.3%. Swapping
  sprites of about 100 bytes costs more than merging sorted chunks.
- Sorting (key, index) pairs, then permuting primitives: 2% to 46% more
  instructions, because a frame is mostly sorted chunks that the merging
  sort joins in about one pass.
- Counting diff lines in the background prefold: replay applies 16% faster,
  but opening a session costs 12% more, since the prefold counts every diff
  and the view counts only those in open turns.
- Moving replay events into the prefold instead of copying them: the prefold
  gets cheaper, but applying the replay on the view's thread costs 5% to 23%
  more.
- Dropping invisible quads in `paint_quad`: no GPU time saved, because flat
  quads shade cheaply, and 1.6% to 3.2% more CPU.
- Keeping each div's computed style in the frame arena: 1% to 3% slower,
  because cloning the 624-byte `Style` costs more than it saves.

Reusing unchanged rows between scroll frames would cut an estimated 60% to
70% of transcript draw, about 2.5% of a 120 Hz frame on macOS. It needs a
content key per row and translation of absolute-positioned output, so it
pays only if a macOS `EV_VIEW_TRACE=chrome:PATH` trace shows scroll frames
missing cadence. Scrolling as a scene property below the view tree saves
less still and adds a second owner of the scroll offset.

## Rules for your views

- **Keep idle windows idle.** Do not notify from a timer when nothing changes.
  Route viewer animations through `ev_view_ui::perf::animate` in
  [ev-view-ui/src/perf.rs](../../crates/ev-view-ui/src/perf.rs); see the
  [idle check](testing.md#a-real-example-the-idle-check).
- **Keep blocking work out of rendering.** Render, prepaint, and paint run
  on the main thread. Read files, decode images, and run processes on the
  background executor, then notify with the result. Read [Async](async.md)
  for executor and task lifetimes.
- **Avoid full-session scans in rendering paths.** Keep derived row lists,
  counts, and layout keys next to the view and update them when their inputs
  change. Caches are derived data, never an independent authority.
- **Notify the narrowest view.** Put fast-changing content in a small cached
  view rather than calling `window.refresh()` for the whole window.
- **Use list elements for long content.** Splice changed ranges rather than
  resetting the entire list; see [Lists and animation](lists-and-animation.md).
- **Keep the element tree small.** Each wrapper `div` adds layout, prepaint,
  and paint work. Keep wrappers that express a needed layout or interaction,
  and measure before adding complexity to remove others.

## Measuring a change

Compare the same workload before and after on the same machine and build
profile, with the machine quiet. Use
[Performance runs](../ev-view/development.md#performance-runs) to run the
benchmarks and interpret their gates. Keep evidence for complexity introduced
to optimize a measured hot path; fewer lines or one noisy run do not prove a
speedup.

For scrolling complaints, capture consecutive frame start times during
continuous wheel input in a visible window. Compare the same input rate,
display, window geometry, and feed position, and check missed refresh slots
even when individual frames execute quickly. These measurement rules come
from the [Performance section of
CONTRIBUTING.md](../../CONTRIBUTING.md#performance).

Linux headless tests do not establish real font or frame performance. Read
[What headless tests prove, and what
they do not](testing.md#what-headless-tests-prove-and-what-they-do-not)
before using a headless result as performance evidence.
