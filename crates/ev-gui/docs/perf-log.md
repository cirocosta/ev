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
