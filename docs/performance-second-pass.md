# Second Zed performance pass

This pass compares ev at `724710b` with bounded-work changes suggested by five
GPT-6-luna researchers and checked by a sixth independent reviewer. The work
uses one Linux machine and headless code paths. It does not measure real UI
frames, font shaping, or Zed's own performance.

## Design evidence

The Zed reference remains
[`9e84b066`](https://github.com/zed-industries/zed/tree/9e84b066b55bc3609a30dd965075c12255b38b45).
Its [`TextSummary`](https://github.com/zed-industries/zed/blob/9e84b066b55bc3609a30dd965075c12255b38b45/crates/rope/src/rope.rs#L1280)
stores byte, character and line summaries alongside indexed text. Its editor
[limits point-diagnostic queries to visible rows](https://github.com/zed-industries/zed/blob/9e84b066b55bc3609a30dd965075c12255b38b45/crates/editor/src/element.rs#L5742).
These support two transferable ideas: maintain small derived summaries where
changes already pass, and bound expensive work to what a consumer needs.

Ev applies the first idea inside `event.State.Apply`. Loaded-session listing
cursors advance only after accepted events. Replay reconstructs them. Unknown
events and backward timestamps keep their previous semantics. The event log
remains authoritative; there is no durable snapshot or second fold. Long-lived
companion sessions benefit because their exchange events are never eligible
observation sources: the old listing path scanned their entire history to
return zero.

Reference previews now derive the command without decoding its result again.
The preview scans output lines backward until it has six nonblank lines, then
restores their display order. Unicode truncation, CRLF handling, multiline
commands and poll-result selection keep the same behavior. This changes the
first preview-cache fill; it is not a claim about every rendered frame.

Streaming row shapes skip diagram traversal when no diagram is shown as source.
With any source toggle, the existing hash checks remain. The fast path tests
whether the set is empty; it does not scan unrelated toggles or add an index.
Row construction and incremental Markdown parsing still run.

## Local results

The retained production changes are `f74a87e`, `e629763` and `e7fc930`.
The host is Linux x86_64 on an Intel i9-9900K, with Go 1.27.1 and Rust 1.99.1.
Comparisons use CPU 2 (SMT sibling 10), `GOMAXPROCS=1` for Go, release Rust
builds with `perf`, and identical benchmark sources in original/candidate binaries.
Journal fixtures use workspace ext4; `/tmp` is tmpfs and is excluded from timed
journal data. The viewer workloads operate in memory. Setup is outside timers.
Task-owned builds, tests and profiles run separately from score runs.

Five baseline controls precede five counterbalanced pairs and five independent
confirmation pairs. A fixed five-pair follow-up checks suspicious guard results.
Go controls were repeated after builds settled. The table uses the final Go
follow-up and Rust confirmation medians, five samples per variant. It does not
select each workload's fastest run. MB means decimal megabytes.

| Operation | Original | Candidate | Allocated bytes, original/candidate |
| --- | ---: | ---: | ---: |
| Companion listing, 1,000 exchanges | 1.517 us | 0.130 us | 16 / 16 |
| Loaded listing, 100 turns then 10,000 metadata events | 36.877 us | 0.197 us | 99 / 99 |
| Reference preview, 1.104 MB JSON shell output | 4.065 ms | 0.768 ms | 11.604 MB / 4.754 MB |
| Reference preview, 1 KiB JSON shell output | 4.992 us | 2.219 us | 11,488 / 5,312 |
| Reference preview, small latest poll after large output | 764.784 us | 0.817 us | 4.754 MB / 669 |
| Streaming shape update, 1,000 nested blocks, no toggles | 38.357 us | 3.681 us | 186,951 / 186,951 |
| Streaming shape update, 1,000 plain blocks, no toggles | 7.986 us | 2.634 us | 185,113 / 185,113 |

The metadata-tail case is a stress fixture. Ordinary loaded listing and replay
are guards, not claimed wins. The companion CPU profile attributes 88% of its
sampled CPU time to the removed source scan. The source and update cursors add
one sequence value and one timestamp to the in-memory fold.

These timings are diagnostic local results. Most baseline control ranges exceed
10% (about 13-54% for the final primary cases), so precise speedup percentages
and small guard differences remain inconclusive on this shared host. The large
changes repeat across paired rounds and follow directly from removed traversal
or decoding. Reference-preview allocation reductions are stable across runs.
In the final Rust follow-up, the two 1,000-block cases with source toggles
were 9.1% and 10.6% slower by median, within their 25.4% and 13.8% baseline
ranges; the independent confirmation had been +2.8% and -3.0%. A strict 5%
latency bound for those cases remains unverified. Their allocation counts are
unchanged. The final Go guards were within 0.5% or faster. No threshold or
macOS frame baseline was changed to turn these uncertain timings into a pass.

The excerpt-only attribution case drops from about 0.95 ms and 2.10 MB allocated
to 0.61 us and 552 bytes. It stops after six nonblank tail lines; long trailing
blank runs still require scanning. Full JSON result decoding also remains, so
the complete preview cost is higher than the excerpt-only cost.

A proposed per-stream lookup through all source toggles was rejected before
implementation: it could make a tiny stream scan unrelated history. The retained
empty-set guard has constant lookup cost. Reference-call indexing, a rope and
observation-state redesign remain deferred.

Reproduce the workloads:

```sh
mkdir -p .agi.local/perf/tmp
go test -c ./internal/session -o .agi.local/perf/session.test
TMPDIR="$PWD/.agi.local/perf/tmp" GOMAXPROCS=1 taskset -c 2 \
  .agi.local/perf/session.test -test.run '^$' \
  -test.bench '^Benchmark(Info|InfoCompanion|ListLoaded|Load)$' \
  -test.benchtime=200ms -test.count=5

cd view
cargo test --release --features perf -p ev-view --no-run
# use the ev_view-* executable path printed by Cargo:
taskset -c 2 /absolute/path/to/ev_view-TEST_HASH \
  bench_swarm --ignored --nocapture --test-threads=1
```

For comparisons, apply the same benchmark sources to the original revision and
alternate the binaries. The Rust tests emit `EV_BENCH` JSON. The shared helper
counts allocations only on the measured thread. Hardware instruction counters
are unavailable here (`perf_event_paranoid=4`). Raw samples, binary hashes,
benchmark-only patch, environment and reviews remain in the task workspace's
`.agi.local/perf/` and `.agi.local/swarm/`.

## Verification

`make fmt check test` passes, including the full Go race suite.
`make view-check` passes with all targets/features and warnings denied.
The Rust workspace passes 1,361 tests, with two ignored; the viewer accounts
for 1,048 passing tests and one ignored. Focused optimized tests pass on both
original and candidate binaries. Independent Luna reviews found no actionable
correctness issues.

A scratch installation under `/tmp/ev-check-411/bin` passes the local companion
integration through the real CLI and HTTP protocol: six observed turns, stable
request prefixes, zero calls on unchanged refresh, and identical recovered
labels after restart. The provider is a synthetic local fixture. Evidence is
in `/tmp/ev-companion-integration-411/evidence.json`; task-owned services stopped.
The installed `e7fc930-dirty` version differs from the committed source only by
the documentation edits being finalized during installation.

These are headless model tests and measurements. Real viewer frames, fonts,
GPU performance and other machines remain unmeasured. The existing macOS
performance baseline is unchanged. The dependency `proc-macro-error2` still
emits its pre-existing future Rust compatibility warning.

## Next experiments

These are source-level leads, not measured gains:

- Measure editor edits at the start, middle and end of 1, 10 and 100 MiB files.
  Separate text movement from suffix line-index updates before choosing a rope
  or lazy index. Zed's rope summaries do not encode grapheme boundaries or
  tab-expanded display columns; those need separate Unicode coverage.
- Profile retained observation memory during long replay. Rust currently keeps
  a deep copy of the latest observation as well as its exchange-history copy.
  Sharing may help, but exchange-ID validation must still detect reuse of old
  IDs with different content. Go source-evidence pruning also needs replay and
  duplicate-observation proofs.
- Profile optional-field JSON decoding and reference lookup before adding
  decoding shortcuts or a call-ID index. Preserve malformed-field tolerance
  and the existing ordering of repeated call IDs.
- Measure search with sparse and dense matches and canceled query prefixes.
  Full match counts and navigation currently require global results. The
  syntax worker also copies its initial source twice; measure parse/reset
  allocation before changing ownership.
- Measure session-lock wait during durable writes and many-viewer fanout before
  changing journal publication order or subscriber behavior.

The [first pass](performance.md) documents earlier journal-reader gains and the
rejected milestone-selection trial.
