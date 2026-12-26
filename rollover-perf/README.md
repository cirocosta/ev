# EV #2332: model request construction with large predecessor journals

Exact production `ev-session` from `97abb838e4abb7e575514fabe5533dbe21276802`. Scratch tests only, no actual provider, no live user session, no application deploy. `probe.rs` adds a test in `crates/ev-session/src/assistant/tests.rs`, using the existing fixture helpers and real `Session::append`, normal assistant rollover, `Manager` restart, `request_without_tools`. Preparation runs separately, on an owned temp directory. The user/assistant pair `which color?` / `blue` is followed by 192 or 480 256 KiB synthetic commentary messages. Commentary is ignored by previous-exchange projection. The actual prior journals were 50,357,820 and 125,893,021 bytes, with new current chapters empty. Both cases return exactly the expected two messages and zero current journal records; predecessor remains unloaded throughout. Forced rollover threshold follows the existing test helper; the synthetic journals meet or exceed 48 MiB. This repetitive commentary-heavy shape exercises full replay and reverse scan, not all real-world mixtures of tools and chat.

Build `cargo test --locked --release -p ev-session --lib --no-run` at the exact head with test appended. `DOT_HISTORY_MODE=prepare DOT_HISTORY_ROOT=OWNED_EMPTY_PATH DOT_HISTORY_MIB=48|120 BINARY --exact assistant::tests::dot_previous_exchange_cost --nocapture --test-threads=1` creates each synthetic dataset. Then six alternated AB/BA runs per size, with `DOT_HISTORY_MODE=run` and `/usr/bin/time -l`, same prepared fixture and fresh process per sample. The first request is measured after reopening the manager/current session: cold application caches, warm OS cache (did not evict system caches). Subsequent 1,000 requests check unchanged two-message output and no additional passive fold. Peak RSS is whole measurement-process maximum, not a retained-heap measurement. Median of six independent runs (warm percentiles are medians of their run percentiles).

| Metric | 48 MiB predecessor | 120 MiB predecessor |
|---|---:|---:|
| First request median | 14.705 ms | 36.690 ms |
| First request min–max | 14.649–24.940 ms | 36.477–36.889 ms |
| Passive folds per first request | 1 | 1 |
| Warm p50 | 3.167 µs | 3.146 µs |
| Warm p95 | 3.292 µs | 3.229 µs |
| Warm p99 | 4.355 µs | 4.271 µs |
| Peak RSS | 61.03 MiB | 133.24 MiB |

Measured first request cost follows journal size; repeated requests are cheap and all 1,000 warm samples use the cached history without a refold. This does not imply any GPU or UI-thread latency. No cold OS-cache read/write resource contention test, actual provider call, Desk opening/paging or physical presentation here.

## Actual EV Profiler capture

Self-built standalone `ev-profiler` at `384f3fc42b9363c68314bda3465e528fc5cad42a` (hash in evidence), with `profile-probe.rs` repeating the same exact test's open/request/1,000 warm requests/shutdown 100 times in a single own process. Command `DOT_HISTORY_REPEATS=100 DOT_HISTORY_MODE=run DOT_HISTORY_ROOT=FIXTURE DOT_HISTORY_MIB=48|120 ev-profiler record DIR --time-limit 60s -- BINARY --exact assistant::tests::dot_previous_exchange_cost --nocapture --test-threads=1`. Both recorded only launched synthetic test processes (PIDs 76469 and 76482). No app/user data or system-wide capture.

Selected named test thread: 1779 / 3911 samples. Cumulative `Session::previous_exchange` 1.29 s / 3.04 s, `Manager::folded` 927 ms / 2.15 s, `journal::decode` 354 ms / 887 ms. Multiple stack costs can overlap; they are statistical samples, not additive latency. JSON scanning dominates own cost. Warm requests do not refold. This supports measuring the first context construction separately and using a bounded projection only if actual user-facing latency warrants it. At most a small bounded carry-forward history is relevant; avoid a new general cache or unbounded work. Desk's separate chapter-scrollback path still needs real user-shaped data and presentation evidence; this test is model-side only.
