# Performance log

Each entry compares ev-view built on nanogpui with ev-view built on
gpui-upstream (`ev` branch), on the same Mac (Apple M2, Mac14,2, macOS
15.6.1), with `ev-view perf`: the base build writes the baseline, then
the nanogpui build runs against it. Instruction and allocation counts
are per sample and load-independent; timings warn only.

## 1. The cut (nanogpui 4957c17, ev 33503a50's parent a5dad8be)

Removing Linux, Windows, blade, screen capture, and dead gates. 152 of
153 cases compared; all passed.

| Measure | Median change | Range |
| --- | --- | --- |
| Instructions | 0% | -3.0% (editor.syntax_delimiter) to +1.3% (timeline.first_frame) |
| Allocations | 0% | unchanged in every case but one with none in the base |
| p95 time | 0% | noise; load 3.07 to 4.32 |

The cut neither costs nor gains at run time on macOS, as expected: the
removed code was never built there. Gains must come from internals.

## 2. One GPU context for every window (ev 7b55e114 against b51ecf0a)

The device, shader library, pipelines, command queue, sprite atlas, and
CoreVideo texture cache are made once and shared; path textures are
made on the first frame that draws paths. Instructions per sample:

| Case | Instructions | Allocations |
| --- | --- | --- |
| window.open | -31.8% | -2.9% |
| session.first_frame | -49.5% | -14.8% |
| transcript.first_frame | -49.9% | -14.1% |
| sidebar.first_frame | -40.9% | -16.4% |
| session.open_300k | -25.7% | -1.8% |

Frames after the first are unchanged; timings ran at a high load.

## 3. Cached views reused as sealed scene chunks (b67825a7 against 01138432)

A cached view paints into a chunk with its own bounds tree, sealed and
sorted; reusing it inserts the chunk with one bounds-tree leaf. Chunk
buffers are recycled when no frame holds them. Instructions per
sample; allocations within +0.4% everywhere:

| Case | Instructions |
| --- | --- |
| stress.windows_idle | -57.9% |
| stress.windows_stream | -49.6% |
| window.halo | -45.2% |
| window.type | -33.1% |
| window.scroll | -17.3% |
| window.resize_answers | -7.9% |
| stress.huge_scroll, transcript.scroll, session.stream | -6.8% to -7.5% |

## 4. Glyph tiles cached per window (c9174ece)

One lock-free map per window from glyph parameters to raster bounds and
atlas tile, instead of two locked lookups per glyph per frame:
transcript.scroll and stress.huge_scroll -3.2%, session.stream and
window.scroll -2.5%, diff.scroll -2.2%; allocations unchanged.

## 5. Element ids as a 64-bit path hash (ef372353)

`GlobalElementId` was the whole id path, a SmallVec of 32 ids: 1288
bytes inline in every element's draw state, moved about six times per
element per frame. Now a Copy u64, mixed per push with splitmix64's
finalizer. A text element's draw state went from 1408 to 128 bytes.

| Case | Instructions |
| --- | --- |
| stress.windows_idle | -37.9% |
| stress.windows_stream | -32.1% |
| window.scroll | -22.4% |
| transcript.scroll, stress.huge_scroll | -20.4% |
| sidebar.scroll | -17.2% |
| session.stream | -16.5% |
| palette.type | -14.3% |
| session.first_frame, sidebar.first_frame | -5% |

## 6. Four decoration runs inline in a shaped line (8e3c7124)

32 runs inline made `WrappedLine` and `ShapedLine` 2984 bytes; now 408:
markdown.scroll -10.8%, session.stream -6.3%, window.resize_answers
-5.6%, stress.huge_stream -5.4%, scrolling cases -3.5%.

## 7. One text layout cache for every window (d85cf58b)

Shaped and wrapped lines live app-wide, evicted after about 30 s unused
or past a 16 MiB estimate, and wrapping at a width is a binary search
over break points kept with each line. Against 664106c9 on the M2:
session.settle_25k -53% instructions, session.settle_300k -40%,
window.halo -27%, session.first_frame -15%, stress.windows_idle -12%,
session.stream -6%; window.open +1.3%, no case allocated more.

## 8. Opening a long session (e9efa03b, and the parallel reader)

The background prefold adds up the summary of finished turns, so the
view only adds the running one: applying the replay -17% instructions,
-62% bytes allocated. A follow decodes its replay on a reader thread
and several decoders, delivering in order before it waits: decoding an
18 MB replay 30.5 ms to 9.9 ms (p50; instruction and allocation counts
see only the calling thread).

## 9. Rendering measured, and quads shaded cheaply (761aa92e, 1c2d0304)

Perf cases now render off the screen (render.stream, render.scroll,
render.represent) and report GPU time. On the M2 at 2880x1800, a frame
of the long transcript spent ~0.5 ms of its ~0.69 ms GPU time on 77
quads and 0.035 ms on 1477 glyphs; solid quads without borders or
rounding now skip reading the quad: GPU -17% to -23%. Frames shown
again after input are now presented only on variable-rate displays.

## 10. Folding a replay while it is read

A follow's reader now decodes on a thread of its own while the calling
thread delivers what was decoded before, and a session view's follow
folds its first replay on that thread as each event arrives, leaving the
fold for the view before it hands the replay over. Reading and folding
the long session's 18 MB replay: 26.2 ms to 19.7 ms (p50), against 16.1
ms for the fold alone, so the fold is now the open's critical path.
The fold now moves each event's payload into the transcript rather than
copying it (17.9 ms, -61% allocations), and keeps shell output as its
JSON string until a terminal reads it: folding 3,000 shell results of
2 KB, 22.6 ms to 17.2 ms on Linux. Unescaping the skipped string by hand
instead was 11% slower than serde_json's single pass.

## 11. Scroll cases that scroll (#584)

The transcript scroll cases stepped up from views that opened at the
top of their transcript, where every step is clamped: transcript.scroll,
render.scroll, diff.scroll, inspector.scroll, window.scroll and
stress.huge_scroll drew the same frame on every sample, and
markdown.scroll and the image scroll cases did for about half of
theirs. workbench.three_peers scrolled a hidden tab every third frame,
as its second and third peers shared a column. The scroll entries above
(3 to 5) therefore measured a static redraw. The cases now start at the
end and fail when a frame does not move. Headless on Linux, a moving
frame of the long transcript costs 14% to 18% more than the static one;
the Mac baseline for these cases is still to be re-recorded.

The stream cases had the same flaw: their views never saw `live`, so
the streamed answer stayed a preview below the window and no frame
showed it grow. They now replay `live` and watch from the end.

## 12. Where a scroll frame goes, and keeping rows between frames

Measured at f2205a56, headless on an i9-9900K, in `cargo test --release`
with the test platform: every allocation's stack, phase timers and a
1 kHz sampling profiler over the `transcript`, `markdown` and `inspector`
scroll cases. There is no shaping, renderer or vsync here, so trust shares
and A/B deltas, not microseconds. Mac numbers are the baseline's, recorded
at f7cf4e59.

A `transcript.scroll` frame is p50 509 us, 82% of it in rows, and flat:
layout is 28% of samples and nothing else stands out. Allocations are not
the lever. Moving 273 a frame into the arena (style boxes, hover styles,
handlers, measure closures) cut malloc from 254 KB to 115 KB and left p50
at 517 to 523 us. Zero overdraw on the transcript was worse: 23% more
allocations, p50 +7.6%. Sharing dispatch nodes did pay: nodes per frame
fell from 449 to 142 (2556 to 142 in the inspector case), and
`inspector.scroll` p50 went from 574 to 530 us, as replaying a cached pane
moves fewer nodes; `transcript.scroll` moved -0.6%.

Keeping unchanged rows between frames: not built, not worth it now. At 90
px a frame 79% of rendered rows were rendered the frame before, and a frame
replaying every pane costs 39 us against 509 us, which puts row reuse at
an estimated 60-70% off draw. By ratio that takes the Mac's
`transcript.scroll` from 329 to about 125 us and `render.scroll` from 1101
to about 890 us: 2.5% of a 120 Hz frame. It needs a content key per row,
since rows all read one `SessionView` and redraw for hover under a still
pointer; translation for primitives, hitboxes and listeners, which are in
absolute coordinates; and a way past `AnyViewState`, which keys on absolute
bounds and misses for every view nested in a pane that missed.

Scrolling as a scene property below the view tree, as Servo does: no. Mac
draw is p50 329 us and p95 511 us, 4-6% of the 8333 us budget, and even
`workbench.three_peers` is p95 758 us. It leaves about 770 us of upload and
encoding in `render.scroll`; rows entering the view must still be built;
and it adds a second owner of the offset beside `List`'s anchors. After row
reuse it would save about 94 us here. Its real gain, scrolling while the
main thread is blocked, needs an off-thread compositor.

What would change this: a macOS `EV_VIEW_TRACE=chrome:PATH` trace of real
wheel input on real sessions, with frames missing cadence and draw at
several ms. First-pass scrolling with CoreText misses and peers with
several streaming sessions are the places to look, as headless shaping
costs nothing. Then build row reuse in `List` before anything in the
scene. A higher display target or a viewport with many more rows would too:
cost is about 23 us per row. For the arena moves, an instruction count from
`make view-perf` on macOS would settle what Linux could not.

## Tried and dropped

- A stable counting sort for scene primitives, applied in place by
  swapping: fresh frames -2% to -4%, but stress.windows_idle +4.3% and
  stress.windows_stream +2.4%; swapping ~100-byte sprites costs more
  than the merging sort on frames assembled from sorted chunks.
- Sorting (key, index) pairs, then permuting primitives in place: 2% to
  46% more instructions (stress.windows_idle +46%, windows_stream +31%),
  as a frame is mostly sorted chunks that the merging sort joins in
  about one pass, while the pairs are sorted from scratch.
- Working out each diff's line count in the background prefold:
  applying a long replay -16% instructions, but opening +12% in all,
  since the prefold counts every diff while the view counts only those
  in open turns.
- Moving replay events into the prefold's transcript instead of copying
  them: the background prefold -21% instructions and -71% bytes, but
  applying the replay on the view's thread +5% to +23% instructions
  (session.open 2.7 ms to 4.1 ms), for reasons the profile did not show.
- Dropping quads that show nothing (transparent, borderless) in
  paint_quad: no GPU time saved, as the flat solid path shades them
  cheaply, and 1.6% to 3.2% more CPU instructions, likely from the draw
  orders the scene then sorts.
- Each div's style computed once and kept in the frame arena: every
  case 1% to 3% slower; cloning the 624-byte Style costs more than the
  refinements it saved.
