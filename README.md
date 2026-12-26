# EV #2333 draft review: independent Mac baseline

Mac mini, macOS 27.2.1 build 26B131. Exact attachment commit 4900867b9487ef58c8828723d7e5f86a68f8d623: 15/15 attachment tests, no claim of reproducing macOS 15.6.1. Exact benchmark commit 71598cb32ee7272f8fda9fd850fe64c10d90293f, no source changes. Fresh locked release build (54.06 s). The benchmark intentionally uses a deterministic synthetic journal and times previous_exchange, not a provider request. "Cold" is a fresh Manager/unloaded predecessor with warm OS caches. "Loaded" includes explicit preload outside the timer. The allocation counters represent cumulative requested allocation bytes (not RSS, not simultaneously retained memory).

```sh
cargo test --locked --release -p ev-session --lib save_attachment -- --test-threads=1
cargo test --locked --release -p ev-session --features perf --lib assistant::tests::bench_server_assistant_history -- --ignored --exact --nocapture --test-threads=1
ev-profiler record bench-profile --time-limit 25s -- BENCH_BINARY --ignored --exact assistant::tests::bench_server_assistant_history --nocapture --test-threads=1
ev-profiler top bench-profile --focus previous_exchange --sort total --limit 25
```

| Case | Samples | Median | p90 | Allocation calls | Cumulative allocation bytes |
|---|---:|---:|---:|---:|---:|
| Many turns cold (43,783,496 B) | 42 | 46.96 ms | 47.37 ms | 192,840 | 80,528,896 |
| Many turns loaded | 43 | 1.66 ms | 1.69 ms | 37,241 | 9,272,864 |
| One long turn cold (45,401,456 B) | 27 | 74.95 ms | 75.22 ms | 817,285 | 224,423,899 |
| One long turn loaded | 27 | 29.33 ms | 29.49 ms | 672,600 | 168,566,029 |

Independent EV Profiler recording on the same fresh copied binary: 8.63 s, 8,534 samples in the benchmark thread, 4,989 stacks contain previous_exchange (58.46%). Within that selection folded accounts for 3.20 s statistical weight (64.20%), recent_chat 1.78 s (35.62%), serde_json Value deserialization 1.62 s (32.49%). These are aggregate sampled stack costs across four benchmark cases, not individual durations or disjoint percentages beyond the two main call paths. The capture includes setup; focus is essential. Profile-run timing is logged separately, not mixed with non-profiled timings. The sample export is from the owned benchmark process; the native recording remains local. No production sessions, provider requests, or actual frame pacing. This is a baseline for the author's ongoing performance work, not a before/after speedup claim.
