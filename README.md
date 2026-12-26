# EV #2334 independent review

Exact draft 2ca7b85a7044b7f6d5bde4712eb8f78032dbae9d. Mac mini macOS 27.2.1/26B131: locked release 43 lifecycle and 48 volume tests passed. XPS Linux x86_64: cargo check --locked --offline -p ev-cli -p ev-server -p ev-session -p ev-client passed with one unused setting helper warning. ev-client tests 246 passed, 3 ignored. Scratch paths, fake providers, no actual retired runtimes or live SSH bootstrap. The source changes are not approved for deployment.

## Retired record cost during an ordinary volume preflight

Goal: quantify the cost of coexistence with a retired disjoint journal, without changing production code or any real session. Append retired-perf.rs as a single manual test to crates/ev-session/src/volumes/tests.rs. Same actual Manager::exportable entrypoint as the ordinary volume preflight and the existing disjoint-journal lifecycle test. A scratch ordinary empty volume is created and closed. A synthetic retired header is disjoint from that volume; the only workload variable is its history payload. No runtime created, no deletion or data transfer, no user state touched. The two fixtures use one retired record vs 193 physically valid JSON records. Every preflight succeeds and the fixture's size is unchanged.

Fresh locked Release test-only build, Mac mini 27.2.1. Three alternating AB/BA pairs, 20 repeated preflights after one warmup each, fresh process per size, OS cache warm. Median of each process's median and p95:

| Disjoint retired history | 252 bytes | 50,356,946 bytes |
|---|---:|---:|
| Median | 0.1025 ms | 8.5488 ms |
| p95 | 0.1077 ms | 8.8253 ms |

This is a scaling control on the **same draft**, not before/after or a frame benchmark. A single 48 MiB retired journal adds about 8.45 ms to this local preflight on the measured machine.

EV Profiler recording, same copied binary, 500 preflights: 4.10 s, 4,016 samples on the benchmark thread. readable_state accounts for 3.09 s statistical weight (76.92% of all benchmark-thread samples), capture_lifecycle_state 2.23 s (55.43%), second Journal::fold for readable_state 868 ms (21.61%), read_to_end 1.01 s aggregate. 841 samples lack a stack; percentages are sample weights, not precise durations or disjoint functions. Initial scan_working_in focus returned zero (inlined); kept the empty output and selected readable_state instead. This supports reducing repeat validation and read amplification without loosening ownership, damage, or file-identity checks. No physical FPS claim, actual export transfer not timed.

```sh
cargo test --locked --release -p ev-session --lib --no-run
DOT_RETIRED_MIB=0 BINARY --ignored --exact volumes::tests::dot_retired_history_export_cost --nocapture --test-threads=1
DOT_RETIRED_MIB=48 BINARY --ignored --exact volumes::tests::dot_retired_history_export_cost --nocapture --test-threads=1
DOT_RETIRED_MIB=48 DOT_RETIRED_ROUNDS=500 ev-profiler record retired-profile --time-limit 25s -- BINARY --ignored --exact volumes::tests::dot_retired_history_export_cost --nocapture --test-threads=1
ev-profiler top retired-profile --focus readable_state --sort total --limit 40
```
