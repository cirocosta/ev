# macOS performance evidence

This change keeps two mechanisms: scroll-clock continuity and completed-shell
waiter termination. The listing optimization from PR #553 and row retention from
PR #554 are intentionally excluded. Lower thread counts are not evidence of
faster rendering; the two included mechanisms were measured separately.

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

## Rejected mechanisms

PR #553's serial listing prepass improved warm listings but regressed cold
1,000-session listings from roughly 6.95 to 7.6 ms. A bounded revision stopped
at the first cold journal and used the existing parallel path afterward. It
removed that cold regression, but its mixed-workload p95 still regressed in four
of five pairs. Both implementations were excluded rather than selecting only
warm results. Complete experimental output is in
[rejected-listing-prepass.txt](rejected-listing-prepass.txt) and
[rejected-listing-prefix.txt](rejected-listing-prefix.txt). The benchmark used 10
and 1,000 cloned synthetic journals, 20 timed samples after one warmup, and
warm/mixed (1% invalidated)/cold summary-cache states.

PR #554 already reported 3-7% worse scrolling, and independent source review found
unresolved paint-dependency and moved-row/cached-parent lifecycle risks. Its row
retention machinery is not included. No claim of a retention speedup is made.
