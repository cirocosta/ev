# Desk palette on the display

The [faster worker](../palette-rounds/README.md) improves how soon Desk adopts a result. On this 60 Hz display the median visible result was still about 44 ms after a regular key on both builds. The empty-query catalog reached the display sooner in the slowest cold openings. At 4 ms intervals the main thread could not keep up with dispatch. That is a separate problem from ranking.

## Explore a key

This is the middle burst pair, in execution order. The profiler shows **elapsed time**. The first segment starts at the key's scheduled deadline and ends at dispatch into Desk. The last key in launch 12 waited 107.63 ms for dispatch, 48.83 ms for the field and another 16.67 ms for fresh rows.

| [PR, launch 12](traces/12-burst-merge.json) | [Main, launch 13](traces/13-burst-main.json) |
| --- | --- |
| [![Last key on PR](last-merge.png)](last-merge.png) | [![Last key on main](last-main.png)](last-main.png) |

[![Driver frame calls in launch 12](frames.png)](frames.png)

Across the six bursts, 96.7% to 99.0% of the interval between first key due and last key dispatch fell inside frame calls. The receipts locate the long calls. They do not split CPU work from waits inside the renderer.

Download a recording from [the 30 timelines](traces) and open it with the [ev-ui profiler](https://github.com/cirocosta/ev-ui/tree/492bf985574f68e248e0adedf4afe4a79ca9ba77/crates/ev-ui/examples/profiler). I imported all 30 and captured these screenshots in the viewer. In an ev-ui checkout run

```sh
cargo build -p ev-ui --release --example profiler
p=target/release/examples/profiler
"$p" load /path/to/12-burst-merge.json --track 12 --timeline
```

Track 1 shows actual frame calls, including calls that reused the prior drawing. Track 2 runs from each displayed serial to the next. The last state has no known end. Track 3 follows Cmd-K, then tracks 4 onward cover individual characters. These are derived Trace Event spans. Time zero is the scheduled Cmd-K deadline for that launch. Overlapping key waits share the same clock. Do not add them together.

## Every launch, including the slow ones

On each side 15 fresh processes opened the palette over an already visible Desk. Clock starts at dispatch. The shell may contain partial results. Catalog requires fresh empty-query results over all 50,000 sessions. Percentiles use nearest rank, median averages the middle pair. With 15 openings, p95 and p99 both equal the maximum.

| Cold open in ms | Main median | PR median | Main max | PR max |
| --- | ---: | ---: | ---: | ---: |
| First palette frame | 58.27 | 58.28 | 61.04 | 61.44 |
| Full catalog | 59.78 | 58.28 | 74.97 | 61.44 |

The primary typing metric counts **all** keys from dispatch to the first displayed fresh result for the prefix or a later prefix containing it. A field echo alone never qualifies. Each cell below gives median / p95 / p99 in ms. The pooled distribution mixes different typing rates. The candidate’s pooled p95 was one refresh slower. The per-case p95 differences were below 1 ms.

| Query and schedule | Keys per side | Main | PR | Exact prefix displays per side |
| --- | ---: | ---: | ---: | ---: |
| `session 1`, 32 ms | 54 | 44.24 / 80.56 / 81.66 | 43.79 / 81.16 / 82.03 | 48 |
| `se ss si on`, 32 ms | 66 | 44.83 / 111.85 / 112.96 | 43.92 / 112.06 / 112.30 | 42 |
| `session 1`, 4 ms | 27 | 82.29 / 165.44 / 165.49 | 98.78 / 165.61 / 165.62 | 9 |
| All keys | 147 | 45.75 / 115.63 / 165.44 | 45.82 / 132.12 / 165.61 | 99 |

In the PR bursts the field kept showing the `se` result count and rows for keys 3 through 9 until the final query returned. Main usually showed a more recent intermediate result. The candidate supersedes older answers before it can act on the wrong directory. All final result sets were correct. The visible burst tradeoff warrants follow-up.

| p95 in ms, main / PR | Dispatch to field | Timer receipt to fresh | Deadline to fresh | Deadline to dispatch |
| --- | ---: | ---: | ---: | ---: |
| Regular | 33.26 / 32.89 | 80.56 / 81.16 | 80.87 / 81.66 | 0.97 / 0.90 |
| Four terms | 32.81 / 32.77 | 111.85 / 112.06 | 112.30 / 112.35 | 1.77 / 0.95 |
| Burst | 48.96 / 48.95 | 165.44 / 165.61 | 196.91 / 197.43 | 107.50 / 107.94 |

### Unchanged drawing

The strict clock can run past the next key when the fresh rows are identical to the field echo. A separate verifier reproduced all 294 strict observations, then tested a conservative reuse rule. It required an adjacent fresh, elided frame to validate the displayed echo with the same hit count, selection, top and ordered visible IDs. Both the adoption and display must finish before the next input is received. Intervening submissions, drops, sequence mismatches and absent receipts disqualify the echo. This credited 24 additional keys per arm. Six other unchanged echoes per arm reached the screen too late for credit. This credits equivalent visible state without assuming a new drawable.

| Reuse-qualified p95 in ms | Main | PR |
| --- | ---: | ---: |
| Regular | 49.93 | 49.56 |
| Four terms | 65.50 | 66.11 |
| Burst | 165.44 | 165.61 |

### Revisions and controls

- [Main](https://github.com/cirocosta/ev/commit/1ab86f8349919480bfe89365220b832bbe2e87d1) vs merge tree `77701f3d214f86956a6eb7e475d9949c6149d061` of [eceaa5c8](https://github.com/cirocosta/ev/commit/eceaa5c8f300076cc9befe1a7102a3473a43850a). Both pin [ev-ui 103e204e](https://github.com/cirocosta/ev-ui/commit/103e204ef4479bc197c03302c5ed0a6834b9c069). I checked the delta to [7c874fcf](https://github.com/cirocosta/ev/commit/7c874fcf8323fbd56069a40984c3212803cb11bb) over [e3e79697](https://github.com/cirocosta/ev/commit/e3e7969787b7f1ba1c85bd68dbcbb3f17dc64714), tree `1100029bcf51aa54fd481b8ef0c8f230fd7b0740`. Only the palette test module and Home integration test changed.
- Instrumented Release Desk, AppKit, Metal, 960 by 680 points at 2x, 3 ms lead, one prepare thread. Accessory windows stayed inactive. Synthetic staged Firehose, seed 11, fixed time, one open tab, stable summaries. No worker barrier, forced frame per character or framebuffer readback. This excludes process startup and physical keyboard delivery.
- Six adjacent pairs for each 32 ms workload, three for burst. Order alternates within each case. Cmd-K was due 21 ms after initial readiness. First key was due 7 ms after observing full catalog presentation. Subsequent deadlines were fixed. Each key entered the normal driver as a separate text commit. The host recorded dispatch, serial and Metal presentation time on one monotonic clock.
- 30/30 launches and 294/294 keys validated. No retries or missing receipts. The 108 dropped submissions all occurred before Cmd-K. Zero drops during opening and typing. The observer checked ordered visible target IDs, selected row, hit count and query against a separate fresh search after timing. This checks state at row declaration and presentation. It cannot establish pixel equality or rule out a shared search bug.
- [All metrics](latency.csv), [launches](opens.csv), [phase counts](phases.csv), [strict key times](keys.csv), [qualified key times](qualified.csv) and [reuse summaries](reuse.csv). CSV duration columns ending in `_ns` use nanoseconds. The Chrome traces use microseconds. A blank exact latency means no separately presented fresh result for that precise prefix.
