# Where the palette spends a 4 ms key burst

I replayed the merged ev tree `346dd2ea2` with its locked ev-ui `103e204e`. Each launch used a synthetic 50,000-session catalog, seed 11, a 960 x 680 point nonactivating AppKit window at 2x, one prepare thread, a 3 ms frame lead and a 60 Hz display. The run consists of 30 launches, 147 text inputs and 147 Down/Up inputs. All launches completed. This is a single build with controls. There is no candidate comparison.

## Read the middle burst

The last text key in [launch 13](traces/native-first-13-baseline.json) waited 109.381 ms for dispatch. The field appeared 48.932 ms after dispatch. A current result reached the display another 16.668 ms later. The [paired navigation control](traces/native-first-12-baseline.json) changed the selection with no query. Its last key waited 0.082 ms for dispatch.

[![Last text key from scheduled deadline through display](13-14.png)](13-14.png)

[![Metal stages for the same text burst](13-3.png)](13-3.png)

[![Last Down key without a new query](12-14.png)](12-14.png)

Open each trace using ev-ui profiler `a80d0029`. Use `--track 14 --timeline --range-ms 66..277` for the final key in these two launches and `--track 3` for Metal. The timeline clips each view to that track's end. Compare the time labels. The three horizontal scales differ. The `drawable` span brackets [the layer's nextDrawable call](https://github.com/cirocosta/ev-ui/blob/103e204ef4479bc197c03302c5ed0a6834b9c069/crates/ev-draw/src/metal/mod.rs#L802-L809). The bar measures elapsed time including waiting.

## Measured stages

| Text schedule | Launches | Keys | Due to dispatch p95 | Dispatch to field p95 | Dispatch to fresh p95 | Maximum consecutive stale presentations |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Regular, 32 ms | 6 | 54 | 0.50 ms | 32.93 ms | 66.34 ms | 2 |
| Four terms, 32 ms | 6 | 66 | 0.61 ms | 34.09 ms | 113.50 ms | 3 |
| Burst, 4 ms | 3 | 27 | 109.46 ms | 49.06 ms | 148.88 ms | 6 |

The three text bursts spent 98.08%, 98.08% and 97.52% of the interval from first key due to last dispatch in drawable acquisition. The navigation bursts spent 0.04%, 0.05% and 0.08%. Text burst acquisition p95 was 16.71 ms per submitted frame. Submission (presentDrawable plus commit) p95 was 0.008 ms. Rank computation p95 was 2.59 ms. All 36 text burst submissions and all nine navigation burst submissions reached the display. Eighteen navigation inputs had no separate frame. Changing the selection can coalesce between refreshes. The control changes both the work and the submission count.

Results use confirmed display times. A fresh result covers the same or a longer prefix. Exact results require the same prefix. Supplemental reuse credits only an adjacent confirmed echo with matching visible results and a fresh elision completed before display. No timeout or elision creates a timestamp. The 98 drops were during startup. Scheduled input uses timers on the UI thread. It does not measure a physical keyboard.

The export added in-memory time stamps around the existing measured Metal path, worker requests and adoption without activating a draw probe that would force presentation. Retained and elided frames remained possible. Data is written after capture. Launches overlapped other host work. Percentiles are descriptive and keys from a launch are correlated.

See [launch counters](launches.csv), [stage totals](stages.csv), [per-key results](per-key.csv), [percentiles](summary.csv), [capture identity](status.json) and the [individual profiles](traces). Individual key delays can overlap. Use `drawable_overlap_ns / window_ns` per launch for the fractions above.
