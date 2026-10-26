# macOS performance evidence

This page covers scroll-clock continuity, completed-shell waiter termination
and session listings without per-listing threads. Row retention from PR #554
was rejected. Lower thread counts are not evidence of faster rendering; each
mechanism was measured separately.

## Scroll cadence

Host: Apple M2, macOS 15.6.1, built-in 60 Hz Retina display. Each native window
has 1440 x 900 content points at 2x scale. Browser playback was paused for scoring;
there were no concurrent builds, tests, or profilers. Other personal processes
were not stopped. The 1-minute load before scoring was 2.49.

The public `scroll-preview short|long` fixture is offline and immutable. It uses
10 or 100 copies of the recorded multi-turn fixture already in the repository,
not the user's private session. The same fixture, geometry and input sequence
were used in both builds. Native screenshots confirmed the feed moved.

Both builds used Rust's release profile, `CARGO_PROFILE_RELEASE_DEBUG=1`,
`CARGO_INCREMENTAL=0`, and `--features perf`. Both contain the same measurement
helpers. The control uses the original frame policy, represented by
`InputFrames.keep_clock_running: present`; the candidate uses `recent`. Thus the
control is the original behavior with the common policy extraction and harness,
not an unmodified historical executable. The source baseline was main at
`3562d2ebde06632ab86f5c3f095f9f0c3c25c436`.

Five paired trials per fixture were selected before scoring. Odd pairs ran
control first; even pairs ran candidate first. Each variant warmed up with 120
upward and 120 downward events. Each scored trial posted 600 pixel-wheel events
at 120 Hz over about five seconds. Odd pairs moved upward; even pairs moved back
down, preserving matching traversals without changing the fixture.

| Fixture | Control frames, all five runs | Candidate frames, all five runs | Control gaps >25 ms | Candidate gaps >25 ms |
| --- | --- | --- | ---: | ---: |
| Short | 295, 296, 298, 266, 185 | 296, 299, 296, 299, 296 | 146 | 5 |
| Long | 296, 176, 168, 288, 298 | 295, 299, 297, 297, 298 | 261 | 5 |
| Total | 2566 | 2972 | 407 | 10 |

Every candidate trial's p95 frame-start gap was below 17.665 ms. Four of ten
control trials exceeded 33 ms at p95; the worst was 33.447 ms. Some controls were
already smooth. These results support removal of an intermittent pacing failure,
not a claim that all frame execution becomes faster. The candidate's worst
trial execution p95 was 4.731 ms; its clock policy does not optimize row rendering.

Raw per-frame start timestamps and durations, all trial summaries, units, input
settings and executable SHA-256 hashes are in [scroll-short.json](scroll-short.json)
and [scroll-long.json](scroll-long.json). The evidence unit test recomputes the
published p95 values and long-gap counts from those samples. Frame-start gaps
include trial boundaries; they have not been trimmed to hide outliers. They are
CPU frame/submission opportunities, not physical display presentation timestamps.
Capture also includes activation/helper startup and up to 0.2 seconds after input;
recorded frame spans range from 5.08 to 5.63 seconds. Counts are capture totals,
not frames divided by an exact five-second interval. The near-60 Hz observation
comes from inter-frame cadence, not that division. No live variable-refresh
display or other OS was measured.

A separate diagnostic on the original live reproduction counted 288 display-link
starts and 288 stops during a five-second control gesture, versus one start and
no stops in the candidate. That instrumented diagnostic is not part of the scored
offline table. The candidate clock stopped after the input grace period; fixed
refresh does not request unchanged-scene presents merely to keep the clock alive.

### Reproduce

Build both variants with identical measurement sources and flags, preserving each
executable and its hash before replacing build outputs. For the control, change
only `keep_clock_running: recent` to `keep_clock_running: present` in
`crates/ev-gui/src/window/input_frames.rs`; restore `recent` for the candidate.
The fixed-refresh regression test must fail under that control policy.

```sh
CARGO_PROFILE_RELEASE_DEBUG=1 CARGO_INCREMENTAL=0 \
  cargo build --release -p ev-view --features perf
swiftc scripts/view-scroll-input.swift -o /tmp/ev-scroll-input
EV_VIEW_TRACE=chrome:/tmp/ev-scroll-trace.json \
  target/release/ev-view scroll-preview long
```

Use a private ad-hoc-signed macOS app bundle if needed for normal app activation.
Focus its window, identify its PID, and choose an absolute screen point inside the
feed (not the composer or sidebar). Then, from another terminal:

```sh
python3 scripts/view_scroll_perf.py \
  --trace /tmp/ev-scroll-trace.json --pid PID \
  --input /tmp/ev-scroll-input --output /tmp/ev-scroll-run.json \
  --x SCREEN_X --y SCREEN_Y --pixels 5
```

The Swift helper requires desktop input permission, checks the target remains
frontmost before every event, and aborts if focus is lost or a modifier is held.
It posts real desktop wheel events. Keep other input out of the measurement
window. Restart the fixture after an interrupted trial rather than assuming its
position. Repeat with `--pixels -5` and `scroll-preview short` using the pairing
and warmup protocol above. Visually verify actual movement and matching positions.

## Completed shells

The same ignored unit benchmark was compiled before and after the shell change
and run in five alternating pairs on this Mac. It retained 1, 8 and 32 ordinary
completed shells, waited for their output readers to exit, and counted unfinished
waiter JoinHandles while the processes remained retained. Each baseline retained
one live waiter per shell; every candidate retained zero. Descendants may still
retain an output reader, which is a different resource.

For the 32-shell case, median cleanup over the five runs changed from 596 to 201
microseconds. Shell startup/observation timings are noisy and do not establish a
startup speedup. [shell-retention.txt](shell-retention.txt) contains all samples,
including the slower first candidate startup sample. The before/after executable
hashes are `7625b7ec01df1eccd4579086990c0eeb65aa1f1f0b8ddc852fb112660aed7c84`
and `0868fd93e983ba2f08e13c82cc55d71ef10b688ec8178487974cf238512b417c`.

```sh
TMPDIR=/private/tmp CARGO_PROFILE_RELEASE_DEBUG=1 CARGO_INCREMENTAL=0 \
  cargo test --release -p ev-tools --lib bench_retained_completed_shell_threads \
  -- --ignored --nocapture --test-threads=1
```

Two regressions fail on the old implementation: the completed waiter must finish
before cleanup, including when a descendant holds stdout. The tests also check
that the exited leader remains waitable before stop and is reaped afterward.
The unreaped leader intentionally anchors the process-group id until the final
signal. This change does not eliminate that ownership requirement or zombie
retention before cleanup. Local verification is macOS only.

## Session listings

A listing serves kept summaries on the calling thread and folds only journals
without a usable kept summary, on up to eight threads, the caller included. An
id with nothing kept goes to a worker without a metadata read on the caller, so
cold listings keep parallel stats. Two earlier attempts, a serial prepass and a
prefix that stopped at the first cold journal, regressed cold or mixed listings
and were rejected ([prepass](rejected-listing-prepass.txt),
[prefix](rejected-listing-prefix.txt)).

Same Mac, release profile, `make server-perf`'s `bench_server_session_listing`
with a mixed case added (1% of journals changed since their summaries were
kept). Five alternating pairs against main at `084cce68`; medians of each run's
median, and the pairs in which the change was faster:

| Case, 1000 sessions | Main | Change | Faster |
| --- | ---: | ---: | ---: |
| Warm `Manager::list` | 4.55 ms | 3.09 ms | 5/5 |
| Loaded `Manager::list` | 4.09 ms | 1.96 ms | 5/5 |
| Route, one changed | 10.89 ms | 8.32 ms | 5/5 |
| Route, restart with kept summaries | 16.15 ms | 14.81 ms | 5/5 |
| Mixed `Manager::list` | 14.62 ms | 14.24 ms | 5/5 |
| Route, cold | 78.51 ms | 78.37 ms | 4/5 |

At 100 sessions, warm `Manager::list` went from 533 to 308 us; cold stayed at
11.9 ms. Unchanged 304 polls do not list and stayed at 34 us. All samples are in
[listing-ab.txt](listing-ab.txt).

## Rejected mechanisms

PR #554's list row retention reported 3-7% worse scrolling. Independent source
review found retained paint ranges replayed against a later frame, which can hit
already-taken listeners, and stale hover and tooltip state on rows the mouse
left. Its chunk sealing also copied every cached child's primitives. The
headless `transcript.scroll` case draws a frame in about 0.5 ms of a 16.7 ms
refresh, so cadence matters more than row reuse. It was closed without merging.
