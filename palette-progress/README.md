# Progress through an entire palette round

I tested tree `805c119ff45a77c6276a44a3a850808f87df3961`, the projection of ev #2036 at `79ca0384` onto `635859b6`. Both builds used the same lockfile and baseline, ev-ui `103e204e`, release mode and the perf feature. Each launch had isolated state. The data come from the offscreen fixture. No results below establish a speedup.

## Ranked progress

The [palette suite](all.log) ran 11 cases. The six changing All and query cases each observed a maximum of one directory advance without a new ranking. The three Files cases ranked zero sessions. The steady case reported zero frame allocations. The separate keystroke case exceeded its 2 ms p95 budget, so the command returned 1. [Suite JSON](all.json).

The [three additional query rounds](rounds.log) over 50,000 sessions returned 0. The [JSON](rounds.json) includes notes from the best round. The log preserves the counters from each 200-sample round.

| Round | Directory changes | Ranked changes | Longest gap |
| --- | ---: | ---: | ---: |
| 1 | 199 | 198 | 1 |
| 2 | 200 | 197 | 1 |
| 3 | 199 | 194 | 1 |

The benchmark rejects a run of 50 directory advances without a new ranking, even if it later recovers. This catches a stale fixture. A gap of one does not promise one refresh of latency. A worker may combine changes.

## Keystroke control

The suite's keystroke p95 was 4.21 ms. A [separate five-round retry](keystroke.log) also missed at 2.54 ms. I then ran five rounds per launch in the order below. All four launches returned 1. The load readings exceeded the runner's limit of 6. The absolute p95 budget still fails under load. The runner downgrades comparisons with prior timings and the pooled tail check to warnings. The [comparison code](https://github.com/cirocosta/ev-ui/blob/103e204ef4479bc197c03302c5ed0a6834b9c069/crates/ev-gauge/src/compare.rs#L135-L161) distinguishes those cases.

| Arm | Load | Best round p95 | Pooled p99 | Samples above 8 ms / 1,000 |
| --- | ---: | ---: | ---: | ---: |
| [Main 1](abba/1-main.log) | 15.48 | 9.32 ms | 12.6 ms | 104 |
| [PR 1](abba/2-pr.log) | 20.67 | 2.53 ms | 3.21 ms | 0 |
| [PR 2](abba/3-pr.log) | 20.32 | 2.68 ms | 3.49 ms | 0 |
| [Main 2](abba/4-main.log) | 15.05 | 2.47 ms | 2.67 ms | 0 |

The same budget failed on both revisions. The spread on main alone makes attribution unsafe. The keystroke case waits for adoption of a typed query after resetting the search against 50,000 sessions. Both versions pause the summary feed for that case. [The earlier profile](../palette-wakes/README.md) shows one rank worker. Native key dispatch is measured [separately](../palette-drawable/README.md).

Run `ev-view perf desk.palette_ --rounds=1`, `ev-view perf desk.palette_query_50k --rounds=3` and `ev-view perf desk.palette_keystroke --rounds=5` against the same baseline. The logs keep the runner's original warning text. Each matching JSON file contains the raw summary counters.

| Binary | SHA-256 |
| --- | --- |
| Main | `92140c8668cbbc72290f2ffef0d73af26ee405cba0c59f113d6c156f3f5e1204` |
| PR | `65bc599df8a2b16fd2c53bade691ad8979ba10bc883ddf07182d089bfc6c99d6` |
