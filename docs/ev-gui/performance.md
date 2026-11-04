# Performance work in ev-gui

You will learn what keeps the viewer cheap to run, how ev measures performance,
and how to keep your own views cheap. For the frame model these mechanisms act
on, read [frames.md](frames.md) and [rendering.md](rendering.md) first.

## Goal and evidence

The [ev-gui README](../../crates/ev-gui/README.md) states the goal: "the
fastest renderer we can make for very large sessions, many sessions at
once, and many windows".

| Source | What it holds |
| --- | --- |
| [perf-log.md](perf-log.md) | measured gains per change, and ideas tried and dropped |
| `ev-view perf` ([bench.rs](../../crates/ev-view/src/bench.rs)) | the regression gate, against [perf-baseline.json](../../perf-baseline.json) |
| `EV_VIEW_TRACE` ([perf.rs](../../crates/ev-view-ui/src/perf.rs)) | per-frame phase timings, signposts, Chrome traces |

The perf log and commit messages are the record of what landed. The log's
header says its entries compare `ev-view perf` runs on one Apple M2 (Mac14,2,
macOS 15.6.1); a few entries name other conditions.

## How ev measures

`make view-perf` builds `ev-view` in release with the `perf` feature and
runs `ev-view perf`. Its cases (124 have baseline entries today) draw real
views through the macOS platform in a hidden window, with CoreText shaping
text but no GPU; the `render.stream`, `render.scroll` and
`render.represent` cases also render the scene off screen and report GPU
time. Scroll cases start at the end of their transcript and fail when a frame
does not move. For each case the run records
p50, p95, p99 and max time, allocations per sample (a counting global
allocator), and instructions retired per sample on the drawing thread.

How the gate decides, from the constants in `bench.rs`:

- Timing fails when p95 grows more than the case's tolerance (30% unless
  the case sets its own) and more than 50 us over the baseline, when max
  more than doubles (by over 1 ms, with 20 or more samples), or when p95
  exceeds the case's absolute budget.
- Only cases with an allocation tolerance gate their counts: allocations
  fail beyond that tolerance (and 4 per sample), instructions beyond the
  larger of it and 10% (and 50,000 per sample). These counts barely move
  with machine load, so they gate even on a busy machine and against
  provisional entries.
- Above a 1-minute load of 3.0, timing regressions only warn, and the
  report prints an `UNVERIFIED` block naming the cases to rerun quietly.
  Against a provisional baseline entry, timing regressions also only warn;
  the absolute budget still fails.
- A lock directory, `/tmp/ev-perf.lock`, keeps two runs on one machine
  apart.

Flags: `--write-baseline` (what `make view-perf-baseline` runs),
`--provisional`, `--write-counts`, `--rounds=N` to keep a case running under
a profiler, `--history` to print past runs on this machine, and case-name
prefixes to run a subset. Build steps are in
[development.md](../ev-view/development.md).

For live behavior, `EV_VIEW_TRACE=1` prints a line a second summing frames
and their layout, prepaint and paint phases; `json`, `signpost` and
`chrome:PATH` select other outputs, and the `trace` feature adds ev-gui's
own `gui draw`, `gui present` and `gui event` spans.

## What keeps frames cheap

Measured gains are in [perf-log.md](perf-log.md); `git log -- crates/ev-gui`
has the commits.

### Idle windows stay idle

The frame callback says whether it wants another frame; the display link stops
when it does not, and anything needing a frame restarts it. After input,
unchanged frames are presented again only on variable-rate (ProMotion)
displays. The clock keeps running for a second after input, also in unfocused
windows and without presenting unchanged scenes, because restarting it between
wheel events missed refresh slots. It also keeps running 250 ms after a drawn
change. Input that arrives with the clock stopped draws that frame at once. The
test window models the display link, so tests can see it stop and restart; see
[testing.md](testing.md#visualtestcontext).

The rule behind all of these is in
[window.rs](../../crates/ev-gui/src/window.rs) and
[input_frames.rs](../../crates/ev-gui/src/window/input_frames.rs): draw when
dirty; present an unchanged scene only when the platform requires it, a
variable-rate display needs it after input, or a glyph fade runs; and keep
the clock only while changes, next-frame callbacks, recent input, recent
draws or fades need it.

### Reusing cached views

- A cached view paints into a sealed chunk with its own bounds tree; reuse
  inserts the chunk with one leaf, which may span several draw orders.
- A press, click or tooltip marks only its view and ancestors dirty instead of
  calling `window.refresh()`, which disables every cache in the window.
- Each cached render captures the entities it reads and restores their union on
  reuse, so window invalidation still sees them.
- Randomized draw-order oracle tests guard this, because the renderer has no
  depth buffer and batch order is what the window shows.

### Smaller per-element state

- Element ids are a `Copy` 64-bit path hash (splitmix64's finalizer per push).
- Listeners and drag, hover and tooltip state sit behind one box made on first
  use.
- A shaped line holds four decoration runs inline.

### Text

- The app-wide `TextSystem` holds one line layout cache, swept every 64 frames.
- Cache hits do not allocate or copy text, a window's text scratch sits behind
  one lock, plain text builds no run vector, and text styles share one default
  `FontFeatures`.
- Wrap points are kept per cached line, so wrapping at a new width is a binary
  search; a macOS test checks it against real CoreText glyphs.
- A text element shapes its lines once per frame, however many widths layout
  measures it at.
- One per-window map goes from glyph parameters to raster bounds and atlas tile.
- Lines with no background run skip the background layer and its bounds-tree
  search.

### Scene assembly and the GPU

- Sprites sort by atlas texture, with compact keys above 2048 sprites. The sorted
  runs that chunks produce are merged, and the sort buffers persist across frames.
- Each draw-order search is seeded with the last leaf, since paint is local, and
  glyph sprites insert without copies.
- All windows share one GPU context.
- Flat solid quads skip reading the quad in the fragment shader.
- Opaque windows get opaque Metal layers, so the system need not composite them
  over what lies behind.
- Streaming text fades in on the GPU from per-glyph times, so a fade frame
  presents without rendering anew (see
  [lists-and-animation.md](lists-and-animation.md#animation)).

## Tried and dropped, or not built

The perf log keeps a "Tried and dropped" list so nobody repeats it: a
counting sort for scene primitives, sorting key-index pairs, computing diff
line counts in the background prefold (the session view folding its first
replay into a transcript off the drawing thread), moving replay events into
the prefold, dropping invisible quads in `paint_quad`, and computing each div's
style once into the frame arena ("every case 1% to 3% slower").

Not built: `list` keeps heights in a `SumTree` rather than a Fenwick tree, and
has no retained rows or `row_key`.

## Keeping frames cheap

The first three rules come from the contributing guide's performance
section; the last three are ev-gui practice that follows from the mechanisms
above.

- **Keep idle clients idle.** An idle window must draw nothing. Every
  `cx.notify()` re-renders a view and its ancestors; a timer that notifies
  for nothing redraws the window on every tick. Animate only through
  `ev_view_ui::perf::animate`, so the idle check in
  [idle.rs](../../crates/ev-view/src/root/idle.rs) counts the frames. Its
  `animations_are_counted` test scans only `crates/ev-view/src` for direct
  animation calls; other viewer crates are not checked.
- **No blocking I/O in render.** `render`, `prepaint` and `paint` run on the
  main thread inside the frame. Read files, decode images and run
  processes on the background executor, then `notify` with the result
  ([async.md](async.md)).
- **No full-history scans in rendering paths.** Keep derived data (row
  lists, counts, layout keys) next to the view and update it when the data
  changes, as `SessionView` keeps `(Row, u64)` rows and splices the
  `ListState` instead of resetting it. Caches are derived data, never an
  independent authority.
- **Notify the narrowest view.** Avoid `window.refresh()`; it turns off view
  caching for the whole window. Put fast-changing parts (a clock, a spinner,
  a streaming tail) in their own small, cached view.
- **Use the list elements** for anything long, and splice rather than reset
  when only some rows change.
- **Keep elements few.** Each wrapper `div` is one more element to lay out,
  prepaint and paint every frame; the baseline's note records several
  rounds of removing wrapper divs from rows.

## Measuring a change

1. Run `make view-perf` before and after on the same Mac, same build
   profile, with a quiet machine. Compare instructions and allocations
   first; they hold under load.
2. Do not infer a speedup from fewer lines or one noisy run. Keep the
   evidence for any complexity added for speed.
3. For scrolling or streaming complaints, frame execution time is not
   enough: capture consecutive frame start times during continuous input
   in a visible window and check missed refresh slots.
4. Include the table and any `UNVERIFIED` result in the PR. Change
   `perf-baseline.json` with `make view-perf-baseline` only for an
   intentional, explained change; do not raise budgets to hide a
   regression.

Linux headless tests do not establish real font or frame performance; see
[testing.md](testing.md#what-headless-tests-prove-and-what-they-do-not).
