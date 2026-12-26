# EV #2332: post-merge matched toolkit-pin performance matrix

Purpose: separate the EV UI dependency refresh from the full PR on a real Metal backend without opening a foreground window or claiming physical display timing. GPU is the Mac's actual Metal GPU, through the existing Desk `MetalPresenter::offscreen` (2400×1600, 2x Core Text), scripted host, owned synthetic Firehose replay. Actual code's `FrameStart::observed` checks completed positive GPU time for every submitted sample. No real sessions, credentials, external service, user interaction or display capture. This is not a native on-display/input-to-present benchmark.

Three locked release builds of `ev-view` with `--features perf`:

| Variant | Exact source | Toolkit |
|---|---|---|
| Base | `a76e695c61f17fa49d0be5402b4b9953bbbcd34b` (merged PR's parent main) | `2609f87187b9a21e564bd4febf8a1a741c8ef8ea` |
| Pin | same base plus **only** `Cargo.toml` and `Cargo.lock` patch (5 crate pins) | `a061cc55eaa3be05413783af47654284af37727c` |
| Final | merged `bf5e3791126f2198c860079f55dadec2c61970bb` | `a061cc55eaa3be05413783af47654284af37727c` |

`git diff` proves `crates/ev-desk/src/perf.rs` and Firehose fixture files unchanged from base to final; `ev-gauge` files identical between the two toolkit pinned checkouts. Output binary hashes distinct. All three builds explicitly rebuilt application source. Workspace manifests for pin-only differ solely by supplied `pin-only.patch`. No baseline files overwritten.

## Deterministic scroll and resize

Six independent processes per variant in all six permutations of base/pin/final, three timed rounds after a warm-up round: `BINARY perf desk.scroll desk.resize --rounds=3 --baseline=NONEXISTENT_SCRATCH_PATH --json=OUTPUT`. Base/pin/final see same scenario and geometry size, same machine and run order counterbalancing. `desk.scroll` 300k-event session with prepared wheel path; `desk.resize` 100k-event session and same 300 widths. Every run emitted actual GPU completions (scroll 96 in best round, resize 300). All 18 processes exited 0. The gauge p50/p95 are best-round values, p99 and max pool all timed samples; below is median of six process percentiles, not pooled percentiles. GPU value is mean recorded elapsed GPU time within the selected round, not GPU tail. No sample over 8 ms or 16 ms. The first process briefly waited for gauge quiet-host threshold; reported load 5.75→3.54 across matrix, no high-load warning. All raw JSONs and logs included.

| Case/metric | Base | Pin only | Final |
|---|---:|---:|---:|
| Scroll CPU p50 (µs) | 15.396 | 15.188 | 15.459 |
| Scroll CPU p95 (µs) | 16.458 | 16.188 | 16.250 |
| Scroll CPU p99 (µs) | 52.729 | 53.625 | 52.771 |
| Scroll GPU mean (µs) | 75.782 | 74.576 | 77.129 |
| Scroll median/max allocations per frame | 0/0 | 0/0 | 0/0 |
| Scroll median instructions | 285,923.5 | 286,468.5 | 289,608.5 |
| Resize CPU p50 (µs) | 34.771 | 34.730 | 35.188 |
| Resize CPU p95 (µs) | 38.334 | 37.833 | 38.230 |
| Resize CPU p99 (µs) | 47.375 | 44.083 | 46.792 |
| Resize GPU mean (µs) | 87.721 | 87.394 | 91.282 |
| Resize median/max allocations per frame | 116/118 | 116/118 | 117/119 |
| Resize median requested bytes/frame | 9644 | 9644 | 9860 |
| Resize median instructions | 771,160.5 | 770,403.5 | 775,880 |

Pin-only is effectively stable on these scenarios; final scroll and resize CPU p95 unchanged vs base. Final resize has **one extra allocation and 216 requested bytes** per frame and modest GPU mean increase (~4%); not a claim of zero regressions, but absolute values are small (no new perceptible or budget-level regression demonstrated by these isolated workloads). Final scrolling instances can differ due actual changed UI geometry; this isn't a pixel-identical base↔final assertion or a native visual gate. No extra index/cache justified on this data.

## EV Profiler capture

Self-built standalone EV Profiler exact `384f3fc42b9363c68314bda3465e528fc5cad42a`, hash supplied. `ev-profiler record DIR --time-limit 60s -- BINARY perf desk.scroll --rounds=15 --baseline=NONEXISTENT_SCRATCH_PATH --json=OUTPUT`, one owned launched PID per variant (83702/83722/83759). 1,240/1,250/1,230 total samples, named Main Thread 170/193/173 samples; strongest `ev-live` worker 591/592/591 samples. These include replay/setup and benchmark control, not an interval-only UI trace: selected thread coverage differs slightly, no statistically compelling hotspot regression claim. Actual profiler run CPU p95 16.2/16.0/16.1 µs and zero scroll allocations, positive GPU completions. Full summaries, raw compressed XML exports and profiler output JSON included. The gauge measurements, not summation of CPU sample weights, establish per-frame encode work.

## Streaming and idle controls

Three independent processes per variant in balanced order (base/pin/final, pin/final/base, final/base/pin), two timed rounds after warm-up: `BINARY perf desk.stream desk.idle --rounds=2 --baseline=NONEXISTENT_SCRATCH_PATH --json=OUTPUT`. Live Firehose traffic is synthetic, time-driven and non-identical in event counts, so these are comparable scenarios, not exact per-event rates; e.g. selected sample GPU frames 62/64/64 medians. All 9 processes exited 0. Median of the three process results:

| Metric | Base | Pin only | Final |
|---|---:|---:|---:|
| Stream CPU p95 (µs) | 410.917 | 407.667 | 403.625 |
| Stream CPU p99 (µs) | 620.209 | 625.791 | 636.292 |
| Stream GPU mean (µs) | 262.175 | 257.871 | 275.691 |
| Stream mean allocations/frame (within selected round) | 6.91 | 7.40 | 7.08 |
| Idle CPU p95 (µs) | 6.750 | 6.875 | 6.750 |
| Idle allocations | 0 | 0 | 0 |
| Idle frames drawn | 0 | 0 | 0 |
| Idle wakes delivered (median) | 44 | 44 | 44 |

No measured CPU sample over 8 ms. These are not scheduled-display samples. The final stream GPU mean is somewhat higher than base, with variable work/submitted frame counts, so do not treat this as a precise GPU regression estimate. The pin-only control is stable. Zero idle draws and allocations survived all repetitions, a stronger criterion than the median alone. Readable main-thread-only EV Profiler top output (`--track 1` explicitly selected, rather than the default busiest ev-live worker) is also included.
