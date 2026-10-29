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
