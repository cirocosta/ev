# ev palette on 50,000 sessions

The PR reduced input-to-ranked-row p95 in eight of eight paired launches. Median p95 across launches fell from **8.43 ms to 1.97 ms**. Six candidate launches met the 2 ms budget. The app still had two tail events above 16.667 ms. These runs stop at adoption in the Desk driver. They do not measure the time until a display shows the row.

## What changed in the profile

The [three measured ranking workers](workers/README.md) went from 2,744 observations to 905. The first worker runs the untimed warm-up. I excluded it on each side after inspecting sample times. The original quicksort symbol accounted for 954 self samples (34.77%). It had no self samples after grouping equal scores. The new largest leaf was `palette::rank::step` with 319 observations. Profile widths are normalized independently and each point carries 1 ms of statistical weight. Compare the sample counts as well as the proportions.

| Main | PR |
| --- | --- |
| [![Main, three ranking rounds with a tall stack of recursive quicksort calls](workers/before.png)](workers/before.png) | [![Candidate, three ranking rounds with rank and score in the foreground](workers/profile.png)](workers/profile.png) |

The [main-thread comparison](main-thread/README.md) includes setup, resets and the untimed round. `Palette::take` had 617 self samples and target equality had 469 on main. Neither had self samples under the same name on the candidate. The script yields while the worker runs. About half the main-thread observations in each trace are in `swtch_pri`. Those samples do not describe the native app's event loop.

## Latency, measured without Instruments

[Every launch](runs.tsv) ran five measured rounds of 200 samples for each of two cases. The release binaries ran serially, alternating the order within successive pairs. Each process used empty private state. No result was discarded. The table uses medians of the eight per-process percentiles. As in [ev-gauge](https://github.com/cirocosta/ev-ui/blob/103e204ef4479bc197c03302c5ed0a6834b9c069/crates/ev-gauge/src/stats.rs), p50 and p95 use the round with the lowest p95. Per-process p99, maxima and threshold counts use all 1,000 samples. Counts below sum over 8,000 measured keystrokes per arm.

| `desk.palette_keystroke` | Main | PR |
| --- | ---: | ---: |
| p50 | 3.484 ms | 0.865 ms |
| p95 | 8.426 ms | 1.967 ms |
| p99 | 9.294 ms | 2.762 ms |
| Worst observed | 78.561 ms | 17.316 ms |
| Over 8.333 ms | 985 | 169 |
| Over 16.667 ms | 22 | 2 |
| Passed 2 ms p95 | 0/8 | 6/8 |
| Measuring-thread instructions | 58.53 M | 14.94 M |
| Measuring-thread allocations | 547 | 545 |

Four main launches and one PR launch had a load warning. The candidate won p95 in all four pairs that started below the load gate on both sides. It missed the budget at 2.041 ms in pair 5 and 4.554 ms in pair 6. In pair 6, load rose from 4.52 to 8.48 during the candidate run. That run accounted for 165 of the 169 samples over 8.333 ms. Its p99 was 12.878 ms vs 8.895 ms on main, the one paired p99 loss.

The [fixture](https://github.com/cirocosta/ev/blob/7c874fcf8323fbd56069a40984c3212803cb11bb/crates/ev-desk/src/perf.rs#L1319-L1365) resets to an empty query before each input. Both sides averaged two frames per input. Continuous typing and cold opening require a separate native run.

The changing-directory control, `desk.palette_query_50k`, has a different time boundary. During 100 Hz directory updates, median launch p95 was 43.4 us vs 30.3 us, four paired wins. Median launch p99 **rose from 83 to 185 us**. No frame exceeded 2.77 ms on either side. The benchmark does not prove that both versions showed the same rows. We are investigating that difference separately.

## Reproduction

- Main is [1ab86f83](https://github.com/cirocosta/ev/commit/1ab86f8349919480bfe89365220b832bbe2e87d1), named `base` in the data.
- Candidate is the local merge tree `77701f3d214f86956a6eb7e475d9949c6149d061` of [eceaa5c8](https://github.com/cirocosta/ev/commit/eceaa5c8f300076cc9befe1a7102a3473a43850a) into that main, named `late`. [7c874fcf](https://github.com/cirocosta/ev/commit/7c874fcf8323fbd56069a40984c3212803cb11bb) changes only the test module. Both use ev-ui `103e204e`. [Checksums and aggregate results](stats.txt).
- Apple M6, macOS, release builds with `cargo build --locked --release -p ev-desk --features perf --bin ev-view`. Use fresh result paths, and the same benchmark and baseline for both revisions.

```sh
ev-view perf desk.palette_query_50k desk.palette_keystroke --rounds=5 \
  --baseline=perf/desk-baseline.json --json=results.json
```

The separate CPU captures used [the ev-ui profiler](https://github.com/cirocosta/ev-ui/tree/9e799b6f5cd808a3c53089768eb27722f1563c37/crates/ev-ui/examples/profiler). Both profiled workloads exceeded their latency budget. Both Instruments commands returned status 54 after saving the trace. Loading each saved bundle produced a summary identical to loading its Time Profiler XML export. Each trace contains four disjoint `palette-rank` worker lifetimes. All four combined yielded 3,663 versus 1,207 observations. The [track selector](https://github.com/cirocosta/ev-ui/commit/492bf985574f68e248e0adedf4afe4a79ca9ba77) produced the three-round comparison above.

```sh
profiler record --summary --duration 40 --output run.trace -- ./ev-view \
  perf desk.palette_keystroke --rounds=3 --baseline=perf/desk-baseline.json
profiler load run.trace --summary
# Use the actual worker IDs and image names reported in your own captures.
profiler load after.trace --track 11,15,20 --baseline-track 11,15,19 \
  --compare before.trace --image-alias main3-ev-view=late3-ev-view --report workers
```

The recordings stayed local. This bundle includes reviewed screenshots, reports and numeric results from the synthetic workload.
