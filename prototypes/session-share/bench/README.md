# Synthetic guest Web/iOS contract benchmark

Run with Node 24. No npm, browser, HTTP, EV session or provider required.

```sh
node prototypes/session-share/bench/bench.mjs
node prototypes/session-share/bench/bench.mjs --workload heavy --frames 1024 --warmup 10 --batches 30
# To explicitly select a different checkout of the same contract:
node prototypes/session-share/bench/bench.mjs --contract /path/to/checkout/prototypes/session-share/contract
```

The default prints one JSON record per workload, each in a separate Node
process. It reports OS/architecture, Node/V8, CPU, iteration counts, current
codec/reducer SHA-256, UTF-8 payload bytes, retained data sizes and p50/p95/p99
per-frame and per measured batch. Both profiles use the actual TypeScript
codec and reducer rather than a proxy implementation. A per-frame sample
runs UTF-8 decoding of a pre-encoded Buffer, `decodeFrame` (validation plus
JSON.parse), and `reduce`. Frame construction, serialization, bootstrap and
end-state verification are outside timed regions. Whole-batch times also
include the sample clocks and bookkeeping. Percentiles use nearest rank;
with 15 batches, batch p95/p99 mean the observed maximum, not high-confidence
tail estimates.

| Input profile | Seeded history | Frames per default batch |
|---|---|---|
| Typical | 128 rows, mostly short text, occasional 1.2 KB excerpt | 384 active / 128 durable; 8 atomic remove+append transactions |
| Heavy | 1,800 rows, mostly sub-1.5 KB plus periodic 12/24 KiB excerpts | 342 active / 170 durable; periodic 14 KiB active content, four-row edits and 21 remove+append transactions |

The seed is built by decoding a snapshot and anchored history pages (one
typical page or 28 heavy pages). Per batch, alternating active/durable frames
carry real Unicode and cursor values beyond JavaScript's safe integer range.
Tombstones are bounded because each batch restarts at the same durable seed,
not because the workload silently drops records. All batches assert exact
completion/cursor/row/tombstone counts and the final batch also checks every
record against its expected content.

## Example VM results

Three unpinned default runs in `results.jsonl`: Linux x64, Node v24.22.3,
AMD EPYC 9V74 shared VM (9 available logical CPUs), 6 warmup and 15 measured
batches of 512 frames per workload (7,680 samples/run/profile). Values are the
range of the measured per-run percentiles, not a cross-machine claim.

| Profile | Combined p50/p95/p99, µs | Durable p95, µs | Active p95, µs | JSON UTF-8 bytes / batch |
|---|---:|---:|---:|---:|
| Typical | 4.8–5.1 / 21.0–25.3 / 36.3–56.0 | 26.5–40.3 | 5.6–8.8 | 348,897 |
| Heavy | 7.7–8.7 / 359.9–375.6 / 632.0–1,678.0 | 503.6–579.4 | 70.1–70.8 | 1,156,502 |

Median whole-batch wall time ranged 4.58–5.07 ms typical and 59.0–60.2 ms
heavy. Heavy rare single operation maxima were 5.3–18.2 ms; do not attribute
these to GC, CPU contention, or reducer implementation without profiling.
The final retained UTF-8 text was 44,192 vs 3,716,597 bytes, and the largest
encoded fixture frames (including bootstrap) were 25,417 vs 179,330 bytes.

**Not rendered FPS or an allocation benchmark.** No React, DOM, RN, gesture,
markdown, transport framing, HTTP, or scroll work runs here; the synthetic
batch is not wall-paced. RSS/high-water mark reflects the whole process,
including V8, source loading, Buffers, seed, oracle, JIT, GC history and
timing arrays. The byte counts are actual UTF-8 text/wire payload lengths
(exclude SSE framing and HTTP), not JS heap measurements. This does not
establish bounded memory in a long browser/native run.

## Proposed retained-text-byte cap (not applied)

The existing count caps don't bound text tightly: 2,048 × 32 KiB permits
64 MiB of row UTF-8 payload in theory, plus active and pending data. A logical
byte counter does not require cloning all rows or encoding their text:

1. Have the existing UTF-8 validator return the measured byte length (or
   failure) while it scans each decoded message's text. Keep that integer with
   its normalized message object as internal metadata, not an extra wire
   field. If adding internal metadata complicates the wire/normalized
   split, first try a non-allocating byte-count scan of only touched rows;
   measure it before adding sidecars. Don't use TextEncoder on the reducer
   hot path just to count bytes.
2. Retain an aggregate counter in state. Add accepted new row bytes, subtract
   replaced/removed bytes from their stored lengths, and leave duplicate or
   stale revisions unchanged. Accumulate in a local scalar and enforce the
   final cap atomically with the transaction. Snapshot totals and page
   changes take the same path; assertion tests compare against an independent
   full sum across Unicode, overwrite, delete, stale replay and anchor-page
   cases. This adds O(touched rows) bookkeeping without a separate per-frame
   copy or scan of untouched rows. It doesn't remove the reducer's current
   retained-index rebuild on durable changes.
3. Budget active text and out-of-order pending frames separately (including
   wire ingress bounds), and leave headroom for immutable old/new state
   overlap during updates, reset and rendering. On a page-only cap, stop
   loading older content rather than clearing a good live view. On forward
   overflow, use bounded recovery with a smaller tail, preserving selection
   and anchor when possible. Do not forget tombstones while older pages can
   still reintroduce a deleted row. Measure a product cap on actual RN/Safari,
   not via Node RSS.
