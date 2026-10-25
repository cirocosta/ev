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
