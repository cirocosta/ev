# Performance work informed by Zed

The [second pass](performance-second-pass.md) covers loaded listing cursors,
reference previews and streaming row shapes.

This pass reduces session metadata work and makes the native viewer's headless
checks usable on Linux. It preserves the event log and the single fold in
`internal/event`. It adds no dependency or durable session snapshot.

## What transfers from Zed

The reference is Zed commit
[`9e84b06`](https://github.com/zed-industries/zed/tree/9e84b066b55bc3609a30dd965075c12255b38b45),
inspected on 2026-10-22. These are source comparisons, not benchmarks against Zed.

| Mechanism | Zed source | Application to ev |
| --- | --- | --- |
| Platform boundaries | [`gpui/platform.rs`](https://github.com/zed-industries/zed/blob/9e84b066b55bc3609a30dd965075c12255b38b45/crates/gpui/src/platform.rs) gates platform types and visual tests. | Keep macOS GPU, signpost and instruction telemetry behind target gates. Other platforms report unavailable measurements. This unblocks Linux headless checks. |
| Work limited to visible content | [`editor/element.rs`](https://github.com/zed-industries/zed/blob/9e84b066b55bc3609a30dd965075c12255b38b45/crates/editor/src/element.rs) passes visible row ranges through layout. | Preserve ev's viewport row cache in `file_editor/rows.rs`, including eviction outside nearby rows. Test proposed bounded selection against ordered and amended histories before adopting it. |
| Shared indexed text | [`rope.rs`](https://github.com/zed-industries/zed/blob/9e84b066b55bc3609a30dd965075c12255b38b45/crates/rope/src/rope.rs), [`sum_tree.rs`](https://github.com/zed-industries/zed/blob/9e84b066b55bc3609a30dd965075c12255b38b45/crates/sum_tree/src/sum_tree.rs) and [`BufferSnapshot`](https://github.com/zed-industries/zed/blob/9e84b066b55bc3609a30dd965075c12255b38b45/crates/text/src/text.rs) use shared trees and text summaries. | Ev's file editor has a `String` and line-offset index. Editing near the start can move text and adjust later offsets. A rope is a candidate only after edit-size and position benchmarks establish the crossover and Unicode tests protect coordinates. No representation change in this pass. |
| Replace stale background work | [`project_search.rs`](https://github.com/zed-industries/zed/blob/9e84b066b55bc3609a30dd965075c12255b38b45/crates/search/src/project_search.rs) replaces a debounce task and skips repeated input signatures. | Ev already coalesces search requests and checks generations and buffer revisions in `file_editor/search.rs`. Highlighting also checks revisions and requested ranges. Preserve these guards; a generic debounce is not a substitute for cancellation. |

The common principle is to avoid keeping or recomputing data that the consumer
does not need. Here that leads to streaming metadata replay and bounded owned
line storage, rather than importing Zed's editor structures into session state.

## Session metadata changes

`Manager.describe` reads metadata for an unloaded journal. Results are cached by
file size and modification time; these changes affect cache misses, not every
listing.

- Tail scanning borrows the decoder's input buffers and keeps eight reusable
  owned line buffers. Metadata lines do not replace the operational tail.
- Companion labels stream through the same `eventReader` and `event.State.Apply`
  used by journal replay. This avoids retaining a second event vector and its
  offset vector. The fold still validates every accepted event and owns its
  ordinary state.
- Unterminated or malformed final lines retain the existing recovery behavior.
  Interior corruption and invalid event transitions still return errors.

## Local measurements

Measurements compare original main `7257e20` with Go changes at `8031fd2` on one Linux
x86_64 host: Intel i9-9900K, Go 1.27.1, CPU 2, `GOMAXPROCS=1`, warm page cache,
and journal fixtures on persistent ext4. `/tmp` is tmpfs on this host and was
not used for timed journal data. Setup is outside benchmark timing.

Five baseline controls established noise. Five alternating baseline/candidate
pairs screen the changes; five separate pairs confirm them. Both binaries use
the same test and benchmark sources. Scores run without concurrent builds,
tests or profiling. The retention gate is at least 10% lower primary median
latency, with no small/decode/list guard regression over 5% outside baseline
noise. Allocation volume is secondary evidence.

Confirmation medians (five samples per variant; MB uses decimal units):

| Workload | Original ms/op | Final ms/op | Time change | Original MB/op | Final MB/op |
| --- | ---: | ---: | ---: | ---: | ---: |
| `Describe/turns=10/observed=false` | 2.332 | 2.040 | -12.5% | 0.758 | 0.042 |
| `Describe/turns=10/observed=true` | 7.228 | 6.365 | -11.9% | 3.624 | 2.200 |
| `Describe/turns=100/observed=false` | 23.003 | 20.052 | -12.8% | 7.408 | 0.148 |
| `Describe/turns=100/observed=true` | 78.573 | 67.860 | -13.6% | 46.791 | 26.629 |
| `ListUnloaded` | 1.451 | 1.468 | +1.2% | 0.849 | 0.745 |
| `ReadEvents/long` | 10.793 | 10.808 | +0.1% | 9.968 | 9.968 |
| `ReadEvents/short` | 1.956 | 1.985 | +1.5% | 1.762 | 1.762 |

The first alternating round improved the two 100-turn reads by 16.6%
without observations and 14.4% with observations. The confirmation round
improved them by 12.8% and 13.6%. No decoder/list guard regressed by more
than 3% in the first round or 2% in confirmation.

The tail-only screen reduced the 100-turn unobserved read from 24.32 ms to
20.70 ms and allocation volume from 7.41 MB to 148 KB. Final results compare
the combined changes directly with the original, rather than multiplying
intermediate percentages.

The fixtures contain 40 shell calls per turn and about 1 KiB per tool result.
They represent uncached journal reads, not UI frame time or cold-disk latency.
The list guard uses 300 journals. It includes the first cache fill followed by
cached reads, so allocation counts vary with iteration count. Treat it as a
regression guard rather than a pure cache-hit latency measurement.

The initial collapsed-milestone candidate was rejected. Keeping only four
references helped shuffled histories but made a naturally ordered 10,000-entry
history about five times slower in the screening harness. The production stable
sort remains unchanged, including its source-order tie behavior.

Reproduce the Go workloads from the compared checkout:

```sh
mkdir -p .agi.local/perf/tmp
go test -c ./internal/session -o .agi.local/perf/session.test
TMPDIR="$PWD/.agi.local/perf/tmp" GOMAXPROCS=1 taskset -c 2 \
  .agi.local/perf/session.test -test.run '^$' \
  -test.bench '^Benchmark(Describe|ReadEvents|ListUnloaded)$' \
  -test.benchtime=300ms -test.count=5
```

For a comparison, build both revisions with the same benchmark source, alternate
binary order for five pairs, then repeat independently. Resolve `TMPDIR` to its
mount before running. Use an allowed quiet CPU on another host. Keep CPU profiles
separate from score runs. Local raw scores, profiles, binary hashes, environment
and rejected trials are retained in the task workspace's `.agi.local/perf/`.

## Verification and limits

The Linux headless viewer suite passes 1,038 tests, with one ignored. Shortcut
fixtures use the platform's modifier spelling. The notification day-group
fixture uses a current timestamp, and the composer confirmation fixture checks
its action hint rather than assuming mouse-only wording.

Native GPU/UI performance and macOS behavior were not measured in this pass.
The existing macOS frame baseline was not rewritten. GPUI headless tests do not
establish real font shaping or frame latency. Hardware performance counters are
unavailable on this host (`perf_event_paranoid=4`); missing counts remain absent,
not zero-valued results. A dependency (`proc-macro-error2`) emits a future Rust
compatibility warning.

Next measurements should target large-file edits at the beginning and end of a
document, shared search input costs, and viewport shaping with real fonts on a
host with a UI. Those results should decide whether an indexed text structure
or another cache earns its complexity.
