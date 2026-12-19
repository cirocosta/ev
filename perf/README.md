# ev-desk perf records

[desk-baseline.json](desk-baseline.json) is the baseline that
`make view-perf` compares with. [ev-desk architecture](../docs/ev-desk/README.md#measuring-ev-gauge)
explains the harness and the cases.

## Current baseline

The baseline covers `desk.scroll`, `desk.tab_switch` and `desk.resize` at
`0bd912ca18ecdd047efdf7bcb74abcf672e82c9a`. Its note records the machine,
toolchain, renderer, profile and rounds. These warmed UI-thread frame cases
passed their budgets and allocation checks; they do not measure input-to-screen
latency or cover every UI workflow. Other cases retain their existing budget
and allocation policies without relative comparisons.

On the same quiet macOS machine, build with `cargo build --release -p ev-desk
--features perf`, then compare with:

```sh
target/release/ev-view perf desk.scroll desk.tab_switch desk.resize --rounds=3
```

Use the same profile and renderer for before/after runs. Inspect the report and
exit status before accepting a baseline update: `--write-baseline` can write
results from a failing run. Do not raise budgets to accept a regression.
Benchmark setup now fails if its readiness predicate times out.

### Reading desk frame notes

The round with the lowest p95 supplies the notes. Phase times, `draw_calls`,
`instances` and `allocs_per_frame` are means over the sampled frames in that
round. A frame that reuses the previous image counts as zero draws and
does not increment `submitted_frames`. An unsuccessful draw fails the run.
Single-frame cases with frame notes wait for offscreen Metal completion
outside the timer. Each submitted Metal frame must advance the serial
exactly once and return a positive GPU time. Otherwise the run fails.
`gpu_us` averages those times. On Metal, `gpu_frames` must equal
`submitted_frames`. The null renderer has no GPU timings. Reports with
zero `gpu_frames` omit `gpu_us`. Older reports used
the last frame's draw counts and a GPU time that could belong to an earlier
frame.

`desk.idle` times each check for a pending wake. `wakes_delivered` counts
checks that found one. The case checks for requested frames outside the
timer and requires `frames_drawn` to stay zero. `desk.palette_keystroke`
times the first input frame through adoption of the requested ranked rows
and reports `frames_per_keystroke`. The empty-query reset waits for its own
rows outside the sample. Both waits require a result over all 50,000
sessions, including sessions omitted from suggestions or filtered out by
the query. A closed palette or a five-second timeout fails the case.
Both cases use per-sample timing and allocation counts and omit frame notes.

The changing `desk.palette_all_*`, `desk.palette_query_*` and
`desk.palette_files_*` cases service scripted wakes during each 10 ms
pause, including warmup. Each sample still times one frame. The separate
`wakes_delivered` count includes callbacks during the pause and just before
the frame. `wake_us_per_frame`, `wake_allocs_per_frame` and
`wake_instructions_per_frame` average that callback work over all sampled
frames. They exclude the wait and the inline pool. The item build counts
cover the entire interval, including wake callbacks.

The changing All and query cases give the first rank five seconds to
finish on a fixed directory snapshot. Before sampling and after every
frame, both cases and `desk.palette_steady` require the requested query,
a selection and a full page of results over the full listing. `ranked_sessions`
counts sessions in the displayed corpus before filtering. Files searches
build no session rows. `generations` counts frames where the sidebar
generation changed and `ranked_generations` counts frames where the
displayed corpus changed. A frame can retain an older complete result
while its replacement is pending. Several updates can count as one.
Every changing round must see a new sidebar generation. All and query
must adopt a new ranked corpus and stay below 50 directory advances
without an adoption (a quarter of the 200 samples). Each advance counts
once. Idle ticks neither increase nor reset the gap. An adoption resets
the gap, even on a tick without a directory change. The runner prints
`longest_rank_gap` for each timed All and query round on stderr. The JSON
notes describe the best round. The checks apply to warmup too.

`desk.machine_page` waits for the completed poll outside the sample.
It requests a frame explicitly and verifies that the timed frame adopted
the report. The earlier poll-start notification cannot start the timer.

The preview expansion fixture sends each requested readiness frame to the
renderer, including an unchanged scene. Metal reports image draws across
the entire frame, including inline content. Its preflight checks the fitted
tile keys in the image store separately. The null renderer tests verify the
exact keys drawn inside the modal clip, including a repeated observation.
`desk.preview_expand_open` includes those submissions in its timing.
`desk.preview_expand_resize` times one resize frame and verifies the
resulting scene afterward. Neither case schedules extra observation frames
to obtain render counters.

### Git review stack adoption

Run `target/release/ev-view perf desk.review_stack --rounds=5` with the
same release build and `perf` feature. The cases add one prepared patch
at the end of a Pinned or Walk stack or above its reading anchor. They
sweep roughly 1k, 10k and 50k resident rows and report the exact row counts.
Timing and allocation traffic cover the foreground adoption call. Patch
preparation and stack setup run outside each sample. Layout, presentation,
network time and total resident memory need separate measurements.

### Cmd-P remote-tree refresh

```sh
CARGO_BUILD_JOBS=4 cargo test --locked --release -p ev-desk \
  --lib headless_refresh_timings -- --ignored --nocapture --test-threads=1
```

Run on an idle machine without another build. The test stages synthetic
remote replies before each mailbox drain.
It measures listing application, path walk/join/sort, worker-slot submission
(including any dropped payload), and elapsed time for the whole drain. It
compares 200 and 10,000 known files, with unchanged-name and badge-only
controls. Each changed drain delivers two listing replies. At 10,000 files,
B fills the pending slot and C replaces it while A is parked before publish;
the same B and C updates also run with the worker idle and its result taken.
The park, reply staging, and waits between drains are outside the samples.
These are stage timings, not native frame time or input-to-present latency.

## Session catalogue burst

The [catalogue burst record](catalogue-burst-1873.md) describes a
reproducible contention experiment and why its prototype was not adopted.

## Foundation Models research

The [activity-summary probe](foundation-models/README.md) compares local
generation with a fixed synthetic corpus for #1103.

## Reference: the viewer that ev-desk replaces

The old viewer was removed from the tree. These numbers are a historical
record measured at the commit they name. Run the new viewer's cases with
`make view-perf` against [desk-baseline.json](desk-baseline.json).

These are the old viewer's numbers (`ev-view perf`, crates `ev-view` and
`ev-gui`) at a3bb2252 on an Apple M4 Pro, macOS 26.7, measured at a
1-minute load of 8, which is above that harness's limit of 3, so the
times are upper bounds. Allocations and instructions do not move with
load. Each row is one frame or unit of work on the main thread.

| Old case | Load | p50 | p95 | Allocations | Instructions |
| --- | --- | --- | --- | --- | --- |
| `transcript.scroll` | Wheel steps over a session | 0.242 ms | 0.300 ms | 954 | 3,604 k |
| `window.scroll` | Wheel steps, whole window | 0.245 ms | 0.317 ms | 965 | 3,593 k |
| `session.stream` | One streaming answer | 0.164 ms | 0.189 ms | 552 | 2,722 k |
| `stress.huge_scroll` | Scroll a 100,000-event session | 0.253 ms | 0.409 ms | 952 | 3,643 k |
| `stress.huge_stream` | Stream into a 100,000-event session | 0.167 ms | 0.276 ms | 582 | 2,707 k |
| `stress.sessions_stream` | 64 sessions streaming, 2,000 in the sidebar | 0.660 ms | 0.773 ms | 3,770 | 9,052 k |
| `stress.windows_stream` | 16 windows streaming | 0.493 ms | 0.563 ms | 1,266 | 7,361 k |
| `window.type` | A key in the composer | 0.078 ms | 0.087 ms | 333 | 1,296 k |
| `model.update.open` | One event into an open session | 0.719 ms | 0.776 ms | 20 | 13,186 k |
| `session.open` | Open a session | 2.101 ms | 2.151 ms | 340 | 15,109 k |
| `session.open_300k` | Open a 300,000-event session | 9.414 ms | 11.442 ms | 50,483 | 97,780 k |
| `session.decode` | Decode a replay | 6.826 ms | 7.036 ms | 1,029 | 5,354 k |
| `scale.10k.listing` | A new listing of 10,000 sessions | 1.225 ms | 2.271 ms | 443 | 8,989 k |
| `scale.50k.listing` | A new listing of 50,000 sessions | 7.848 ms | 15.183 ms | 445 | 39,483 k |
| `scale.50k.frame` | A frame with 50,000 sessions listed | 1.461 ms | 1.580 ms | 174 | 8,826 k |
| `scale.50k.switch` | Switch tabs with 50,000 sessions listed | 2.547 ms | 27.368 ms | 2,982 | 17,874 k |

The old harness draws without the GPU for these cases, so they compare
with ev-desk cases that use the `null` renderer.

## Historical Desk measurements

The [M4 Pro measurements from the viewer migration](https://github.com/cirocosta/ev/blob/9ab1ed7c20831bc1cbb93e2fe41c16319ae360c1/docs/ev-desk/transition.md#performance-what-is-known)
include the full workloads, load ranges, allocation counts and reproduction
steps. On that machine, moving row construction off the frame reduced frames
over 8 ms when opening a 300,000-event session. The directory update case
still exceeded its 50 us budget at 80–100 us p95. Neither result establishes
current frame pacing or physical display latency.

Use [the checked-in baseline](desk-baseline.json) and `make view-perf` for
current comparisons. For native timing and layout, see
[Measuring ev-desk](../docs/ev-desk/measure.md).
