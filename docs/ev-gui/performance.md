# Performance work in ev-gui

You will learn what ev changed in gpui to make the viewer cheap to run, why
each change was made, how ev measures performance, and how to keep your own
views cheap. Every number below is quoted from a commit message or from
[perf-log.md](../../crates/ev-gui/docs/perf-log.md), with its source; none
is a new measurement. For the frame model these changes act on, read
[frames.md](frames.md) and [rendering.md](rendering.md) first.

## Goal and evidence

The [ev-gui README](../../crates/ev-gui/README.md) states the goal: "the
fastest renderer we can make for very large sessions, many sessions at
once, and many windows". Upstream gpui 0.2.2 was imported in commit
`7b55e114` (with one GPU context shared across windows already done in
nanogpui, ev's former fork of gpui), and every later change to
`crates/ev-gui` is in `git log`.

| Source | What it holds |
| --- | --- |
| [perf-log.md](../../crates/ev-gui/docs/perf-log.md) | measured gains per change, and ideas tried and dropped |
| [perf-review-1.md](../../crates/ev-gui/docs/perf-review-1.md) | a read of gpui 0.2.2's hot paths: ten main costs and an order of work |
| [perf-review-2.md](../../crates/ev-gui/docs/perf-review-2.md) | the design for retained scene chunks |
| [perf-review-3.md](../../crates/ev-gui/docs/perf-review-3.md) | measured type sizes; designs for retained rows, text and smaller moves |
| `ev-view perf` ([bench.rs](../../crates/ev-view/src/bench.rs)) | the regression gate, against [perf-baseline.json](../../perf-baseline.json) |
| `EV_VIEW_TRACE` ([perf.rs](../../crates/ev-view-ui/src/perf.rs)) | per-frame phase timings, signposts, Chrome traces |

The reviews are designs and estimates; their own text marks guesses. Treat
the perf log and commit messages as the record of what landed. The log's
header says its entries compare `ev-view perf` runs on one Apple M2
(Mac14,2, macOS 15.6.1); a few entries name other conditions. Its first
entry measured the cut itself (removing Linux, Windows, blade and screen
capture): no change at run time on macOS, "as expected: the removed code
was never built there. Gains must come from internals."

`crates/ev-gui-perf` is Zed's vendored `gpui_perf` support for a `#[perf]`
test attribute, used by `ev-gui-util-macros`; it is not how ev measures.

## How ev measures

`make view-perf` builds `ev-view` in release with the `perf` feature and
runs `ev-view perf`. Its cases (124 have baseline entries today) draw real
views through the macOS platform in a hidden window, with CoreText shaping
text but no GPU; the `render.stream`, `render.scroll` and
`render.represent` cases also render the scene off screen and report GPU
time (commit `901aa386`). Scroll cases start at the end of their
transcript and fail when a frame does not move; before perf log entry 11
most of them measured a static redraw. For each case the run records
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
own `gpui draw`, `gpui present` and `gpui event` spans.

## What ev changed, and why

The changes fall into a few themes. Each row names the commit in this
repository. The perf log's hashes are in this repository too, except entry
3's `b67825a7`, which is not in this history; the same change landed here
as `cd47812a`.

### Idle windows stay idle

| Commit | Change | Evidence quoted |
| --- | --- | --- |
| `e931ad4b` | the frame callback says whether it wants another frame; the display link stops when it does not, and anything needing a frame restarts it | "sixteen windows at 120 Hz made some 1,900 idle wakeups a second" before |
| `56f42c57` | after input, present unchanged frames again only on variable-rate (ProMotion) displays | a fixed-rate display "showed the same frame some 60 times a keystroke, each about 0.3 ms of CPU and 0.6 ms of GPU" |
| `94cd08bc`, `53c64869` | keep the clock running for a second after input, also in unfocused windows, without presenting unchanged scenes | restarting between wheel events missed refresh slots: "59 restarts in 60 vsyncs of the modelled gesture, none now" |
| `30acdc2c` | keep the clock 250 ms after a drawn change | streamed updates waiting over 17 ms: "52 and 46 before, 5 and 4 after" (M2, 60 Hz) |
| `160b7c90` | when input arrives with the clock stopped, draw that frame at once | input-to-draw median "22 ms before, 0.1 ms after" |
| `e0147d4e` | the test window models the display link, so tests can see it stop and restart | see [testing.md](testing.md#visualtestcontext) |

The rule behind all of these is in
[window.rs](../../crates/ev-gui/src/window.rs) and
[input_frames.rs](../../crates/ev-gui/src/window/input_frames.rs): draw when
dirty; present an unchanged scene only when the platform requires it, a
variable-rate display needs it after input, or a glyph fade runs; and keep
the clock only while changes, next-frame callbacks, recent input, recent
draws or fades need it.

### Reusing cached views

Upstream's `.cached()` views skipped `render()` and layout, but review 1
found that reusing one still copied every primitive, reinserted each into
the bounds tree and re-sorted the scene: "a fully cached frame still costs
O(everything in the window)".

- `01138432` added randomized draw-order oracle tests first, because the
  renderer has no depth buffer and batch order is what the window shows.
- `f5d1d793` let one bounds-tree leaf span several draw orders.
- `cd47812a` made a cached view paint into a sealed chunk with its own
  bounds tree; reuse inserts the chunk with one leaf. Perf log entry 3:
  `stress.windows_idle` -57.9% instructions, `window.scroll` -17.3%.
- `e5598d98` made a press, click or tooltip mark only its view and
  ancestors dirty instead of calling `window.refresh()`, which disabled
  every cache in the window ("each click cost two frames drawn from
  scratch").
- `87adcb54` captures the entities each cached render reads on its own and
  restores their union, so window invalidation still sees them on reuse.

### Smaller per-element state

Review 3 measured the sizes with `size_of`: `GlobalElementId` was 1288 bytes
and a text element's draw state 1408 bytes, moved about six times per
element per frame.

- `ef372353`: element ids became a `Copy` 64-bit path hash (splitmix64's
  finalizer per push). Perf log entry 5: `stress.windows_idle` -37.9%,
  `window.scroll` -22.4%, `session.stream` -16.5% instructions.
- `cfdf9d9b`: listeners and drag, hover and tooltip state moved behind one
  box made on first use; "a div is now 432 bytes" (from 800).
- `8e3c7124`: four decoration runs inline in a shaped line instead of 32;
  perf log entry 6 reports 2984 to 408 bytes.

### Text

- `9c18e545`: one line layout cache in the app-wide `TextSystem` instead of
  one per window living two frames, swept every 64 frames. Perf log entry 7
  measured this commit together with the seven text commits after it
  (`664106c9..d85cf58b`, through `8825ccf2` and `d85cf58b` below):
  `session.settle_25k` -53% instructions for the whole series.
- `62b4ca12`, `233a04da`, `af547b7b`, `f40c88a9`, `6f9d33cb`: cache hits
  stopped allocating and copying text, a window's text scratch moved behind
  one lock (a cached call had taken five), plain text stopped building a
  run vector, and text styles share one default `FontFeatures` ("4-5% of
  the allocations of a scroll or stream frame").
- `3347b748`: wrap points kept per cached line, so wrapping at a new width
  is a binary search ("1.4 us instead of 15 us" on a 2 KB paragraph,
  headless); `d85cf58b` checks it against real CoreText glyphs on macOS.
- `8825ccf2`: a text element shapes its lines once per frame, however many
  widths taffy measures it at.
- `c9174ece`: one per-window map from glyph parameters to raster bounds and
  atlas tile, instead of two locked lookups per glyph per frame.
- `ed658de2`: lines with no background run skip the background layer and
  its bounds-tree search.

### Scene assembly and the GPU

- Sprite sorting: `e71de6ed` sorts by atlas texture instead of tile id,
  `b77ab4ef` sorts compact keys above 2048 sprites, `be0de0d9` merges the
  sorted runs that chunks produce, and `fd8379d0` keeps the sort buffers
  across frames ("about 300 KB that every frame allocated and freed").
- `fa0b0452` seeds each draw-order search with the last leaf, since paint
  is local; `6d22aaa5` inserts glyph sprites without copies.
- One GPU context for all windows, from nanogpui (perf log entry 2):
  `session.first_frame` -49.5% instructions.
- `1c2d0304`: flat solid quads skip reading the quad in the fragment shader;
  "render.stream GPU 0.52 ms to 0.40 ms".
- `0437452c`: opaque windows get opaque Metal layers, so the system need
  not composite them over what lies behind.
- `28fae257`: streaming text fades in on the GPU from per-glyph times, so a
  fade frame presents without rendering anew (see
  [lists-and-animation.md](lists-and-animation.md#animation)).

## Tried and dropped, or not built

The perf log keeps a "Tried and dropped" list so nobody repeats it: a
counting sort for scene primitives, sorting key-index pairs, computing diff
line counts in the background prefold (the session view folding its first
replay into a transcript off the drawing thread), moving replay events into
the prefold, dropping invisible quads in `paint_quad`, and computing each div's
style once into the frame arena ("every case 1% to 3% slower").

Some review proposals are not in the code. `list` still keeps heights in a
`SumTree`, not the Fenwick tree review 1 suggested, and has no retained
rows or `row_key` (review 3). ev-gui still lays out with taffy; review 3
advises replacing it only if its time stays high after row retention.

## Keeping frames cheap

The first three rules come from the contributing guide's performance
section; the last three are ev-gui practice that follows from the changes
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
   evidence for any complexity added for speed, as the commits above do.
3. For scrolling or streaming complaints, frame execution time is not
   enough: capture consecutive frame start times during continuous input
   in a visible window and check missed refresh slots.
4. Include the table and any `UNVERIFIED` result in the PR. Change
   `perf-baseline.json` with `make view-perf-baseline` only for an
   intentional, explained change; do not raise budgets to hide a
   regression.

Linux headless tests do not establish real font or frame performance; see
[testing.md](testing.md#what-headless-tests-prove-and-what-they-do-not).
