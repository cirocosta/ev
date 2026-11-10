# Performance

ev-gui's goal is the fastest renderer ev can have for very large
sessions, many sessions at once, and many windows. This page explains
where a frame's time goes, what ev-gui already does to keep it small,
what your view must do to benefit, and how to measure a change. Read
it before you add a view that draws often or a list that can grow
without bound.

The budget is one display refresh for everything on the main thread:
8.3 ms at 120 Hz and 16.7 ms at 60 Hz. A draw that takes longer drops
a frame. Work that does not need the `App` does not belong in that
budget; move it to the background executor ([Async](async.md)).

## Where the time goes

A draw has the steps described in [Rendering](rendering.md). Each one
has a cost that grows with something you control.

| Step | Grows with | What limits it |
| --- | --- | --- |
| Render | Views rendered and elements built | View caching; virtual lists |
| Layout | Layout nodes, and how often a parent measures a child | Per-node measure cache; cached views skip layout |
| Text | Lines shaped for the first time | The app-wide line layout cache |
| Prepaint and paint | Elements, hitboxes, listeners, primitives | View caching replays ranges of the last frame |
| Scene finish | Primitives to sort | Sealed chunks arrive sorted |
| Present | Primitives, batches, pixels covered | Batching by draw order; covered quads are clipped away |

The recorded cost of each viewer case, with the machine it was
measured on, is in [perf-baseline.json](../../perf-baseline.json).

## What ev-gui does

**Idle windows do not draw.** A window's frame clock stops when the
window is clean and no input, frame callback, recent draw, or text
fade needs it, and starts again when the window becomes dirty. A
background window with a finished session costs no CPU. See
[Rendering](rendering.md#when-a-window-draws).

**Cached views are replayed.** A view wrapped in
`AnyView::cached(style)` that did not change is not rendered, laid
out, or painted. Its hitboxes, listeners, and dispatch nodes are
copied from the last frame by range, and its primitives arrive as one
sealed chunk that is already sorted.

**A change redraws a narrow path.** `cx.notify()` dirties the view and
the views around it, not its siblings. Hover, press, focus, and
tooltip changes redraw only the views whose appearance depends on
them, without `window.refresh()`. The tests in
[invalidation_tests.rs](../../crates/ev-gui/src/window/invalidation_tests.rs)
pin this down.

**Per-frame memory is reused.** Elements live in an arena that is
reset after each present, not freed one by one. The layout tree keeps
its vectors across frames. The scene keeps its primitive buffers, its
sort scratch space, and the buffers of chunks that no frame holds any
more.

**Layout answers each question once.** A flex parent may ask a child
for its size several ways. Each node caches its answers for the frame,
so a subtree is laid out once per distinct question.

**Text is shaped once.** Shaped and wrapped lines live in one cache
for the whole app, so text that scrolls away and back, or that shows
in two windows, is not shaped again. Glyphs are rasterized once into
an atlas shared by all windows.

**Streaming text fades on the GPU.** A `Reveal` stamps glyphs with
the time they appeared and the shader computes the fade, so a fade
costs a present of the same scene, not a draw.

**The GPU setup is shared.** All windows use one Metal device, shader
library, set of pipelines, and atlas. Shaders compile on their own
thread while the app launches.

**Lists build what is visible.** `list` and `uniform_list` render the
rows near the viewport and remember measured heights.

**Input keeps its cadence.** The frame clock keeps running for one
second after input and for 250 ms after a drawn change, so scrolling
and streamed updates are not delayed by clock restarts.

## Rules for your views

These follow from the mechanisms above.

1. **Split by rate of change, then cache.** Put content that changes
   often (a streaming answer, a clock) in its own view, and wrap the
   stable views around it with `AnyView::cached`. A cached view needs
   a size that does not depend on its content, because the parent lays
   it out from the style you pass. A cached view that renders again
   renders every view inside it, so the cache pays for the stable
   siblings of a change, not for its descendants.
2. **Notify the narrowest view.** Call `cx.notify()` on the view that
   shows the change, not on the root. Every view on the path to the
   root renders again.
3. **Do not notify when nothing visible changed.** Compare before you
   assign. A notification from a view draws a frame.
4. **Keep render cheap.** `render` runs on every draw of its view. Do
   not parse, sort, allocate large collections, or format long strings
   there. Compute in an update and store the result.
5. **Use a virtual list for unbounded content.** A `div` with ten
   thousand children builds, lays out, and paints all of them.
6. **Keep cache keys stable.** A cached view is reused only at the
   same bounds, clip, and text style. A parent that moves it by a
   pixel every frame defeats the cache.
7. **No perpetual motion.** A repeating animation or a timer that
   notifies keeps the window drawing forever. Stop it when its element
   is no longer meaningful. In the viewer, animate through
   [perf.rs](../../crates/ev-view-ui/src/perf.rs), which lets the idle
   check count the frames.
8. **Avoid `window.refresh()` and `cx.refresh_windows()`.** They
   bypass every view cache for a frame.
9. **Stay off the main thread.** Decoding, parsing, and I/O go to the
   background executor.

## Measure a change

Timing needs macOS: the perf cases draw real views through the macOS
platform in a hidden window, so CoreText shapes the text. The headless
test platform shapes nothing and would hide that cost. Run on a quiet
machine in a GUI session.

```sh
make view-perf            # build with --features perf, run every case
make view-perf-baseline   # record a new baseline
```

`make view-perf` runs `ev-view perf`
([bench.rs](../../crates/ev-view/src/bench.rs)). You can pass case
name prefixes to the binary to run a subset, and `--rounds=N` to keep
a case running under a profiler. Each case returns one sample per
frame or unit of work. The run does a warmup round and then five
rounds over all cases, and keeps each case's best p95.

A case fails when one of these holds:

| Check | Limit |
| --- | --- |
| p95 against the baseline | More than 30% (a case can set its own tolerance) and more than 50 microseconds slower |
| p95 against the case's own budget | Over the budget, whatever the baseline says |
| Maximum, for cases with at least 20 samples | More than twice the baseline and more than 1 ms over it |
| Allocations per sample | More than the case's tolerance (1% by default) and more than 4 over the baseline |
| Instructions per sample | More than 10% (or the case's allocation tolerance, if larger) and more than 50,000 over the baseline |

The run waits up to 30 seconds for the machine's 1-minute load to
fall to 3.0. When the load stays above that, timing regressions only
warn, because other work skews them, and a baseline is not written
unless you pass `--force`. Allocation and instruction counts
hold at any load and still fail. The report also shows how many
samples exceeded 8.3 and 16.7 ms, which a good p95 can hide.

Warning: `make view-perf-baseline` rewrites
[perf-baseline.json](../../perf-baseline.json), the reference for
every later run. Record a baseline only for an intended change in
expected performance, on a quiet machine, and explain it with the
measurements.

Only one perf run happens at a time on a machine: runs take the lock
directory `/tmp/ev-perf.lock` and wait up to five minutes for it.

### Cheaper signals

These work without a full perf run, and the first two work on Linux.

- **Render counts.** In a test, `cx.view_renders(id)` before and after
  an interaction shows which views a change redraws
  ([Testing](testing.md#drawing-in-tests)).
- **The idle check.** The viewer test `an_idle_window_draws_no_frames`
  in [idle.rs](../../crates/ev-view/src/root/idle.rs) lets time pass
  and fails if the window drew.
- **Frame times.** `EV_GUI_MEASUREMENTS=1` prints `frame duration:
  <time>` to stderr for every drawn frame.
- **Traces.** `EV_VIEW_TRACE` makes the viewer report frames, their
  phases, and spans; its values are documented at the top of
  [perf.rs](../../crates/ev-view-ui/src/perf.rs).

A headless test can prove that less work happens (fewer renders, no
frames while idle). It cannot prove that a frame is fast.

## Adding a perf case

A case is a function `fn(&mut App) -> Vec<Sample>` listed in a
module's `CASES` with a name and a p95 budget in microseconds:
`Case::new("window.open", 20_000, window_open)`. The helpers `window`,
`draw`, and `render` in
[bench.rs](../../crates/ev-view-ui/src/bench.rs) open a hidden window
and time frames. Add a case when you add a view whose cost grows with
session size, then record its baseline entry.

## Related

- [Rendering](rendering.md): the mechanisms in detail.
- [Build, test, and measure the viewer](../ev-view/development.md)
- [Viewer internals](../ev-view/architecture.md)
