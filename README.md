# Supported volume export readiness: baseline, no source change

Exact EV main e7380622ef395b80a32d9bc4f3bc7b180798cc81. Mac18,5 / macOS 27.2.1 (26B131), rustc 1.99.1 (58cf8f9c3). Locked release server unit-test executable, same compiled binary for all measurements. App fixtures and disposable temporary directories only; no user journal, actual account/provider calls, or production data. The router is real, but in-process (no network sockets). This is neither physical frame latency nor a before/after code comparison.

An isolated archive checkout appended the included test to crates/ev-server/src/api/tests.rs. A current volume is created through POST /v1/volume-sessions; its files are ordinary scratch payload. It is archived through PUT /v1/sessions/{id}/archive. For the unrelated ordinary session controls, half are idle and half closed; no retired records. The manager reopens as a restart, and one normal GET /v1/sessions warms the validated catalog. Every case initially drains and imports the entire actual tar into a separate scratch volume and compares each file's bytes. Each timed HTTP request asserts success and drains every frame, asserting the exact byte count. The direct measure is Manager::exportable, not tar creation. No other builds/measurements running on this machine during these runs.

3 alternating process-order pairs, each with 40 repeated preflight or small HTTP samples and 20 repeated large HTTP samples after warmup; reported medians of per-process p50/p95. Timings are ms:

| Workload | Ordinary unrelated journals | headers p50/p95 | total p50/p95 |
|---|---:|---:|---:|
| direct preflight, small volume | 0 | — | 0.079 / 0.084 |
| direct preflight, small volume | 128 | — | 1.086 / 1.106 |
| direct preflight, small volume | 1024 | — | 8.588 / 8.685 |
| HTTP small (2,575-byte tar) | 0 | 0.091 / 0.103 | 0.204 / 0.229 |
| HTTP small | 128 | 1.095 / 1.120 | 2.233 / 2.264 |
| HTTP small | 1024 | 8.431 / 8.548 | 16.904 / 17.123 |
| HTTP 256 × 64 KiB (16,909,327-byte tar) | 0 | 0.097 / 0.118 | 3.949 / 4.065 |
| HTTP large | 128 | 1.154 / 1.184 | 6.018 / 6.306 |

EV Profiler real Mac capture: 500 complete small HTTP requests with 1024 unrelated ordinary histories, 9.61s recording, 9,480 samples across 15 tracks. 90.40% cumulative sampled weight in working_in; of those samples 92.91% in open_bounded_with_metadata and 89.96% in __open. Catalog::kept total only 0.64% of all samples. Working_in split evenly between the two required readiness decisions (4.30/4.27s *sample weight*, not wall-clock). The cost is predominantly required current file-identity checking, not JSON materialization or retired diagnostics; no speculative small refactor. Preserve both independent readiness checks because the peer obtains the body after the semaphore wait. No deployment or patch.

Reproduction from scratch at exact revision:

```sh
cat volume-perf.rs >> crates/ev-server/src/api/tests.rs
cargo test --locked --release -p ev-server --lib --no-run
DOT_VOLUME_MODE=preflight DOT_VOLUME_HISTORIES=1024 DOT_VOLUME_ROUNDS=40 BINARY --ignored --exact api::tests::dot_supported_volume_export_cost --nocapture --test-threads=1
DOT_VOLUME_MODE=http DOT_VOLUME_HISTORIES=1024 DOT_VOLUME_ROUNDS=40 BINARY --ignored --exact api::tests::dot_supported_volume_export_cost --nocapture --test-threads=1
DOT_VOLUME_MODE=http DOT_VOLUME_FILES=256 DOT_VOLUME_FILE_BYTES=65536 DOT_VOLUME_HISTORIES=128 DOT_VOLUME_ROUNDS=20 BINARY --ignored --exact api::tests::dot_supported_volume_export_cost --nocapture --test-threads=1
DOT_VOLUME_MODE=http DOT_VOLUME_HISTORIES=1024 DOT_VOLUME_ROUNDS=500 ev-profiler record http-profile --time-limit 25s -- BINARY --ignored --exact api::tests::dot_supported_volume_export_cost --nocapture --test-threads=1
ev-profiler summary http-profile --track all
ev-profiler top http-profile --track all --focus working_in --sort total --limit 40
```

This establishes a real scaling characteristic of a supported cold/reopened-but-warmed session catalog. It does not establish a regression from #2334, a production-volume distribution, a transfer over a network, or a concurrency tail. The old synthetic retired-history case remains separately measured. No code changed because the observed current path spent its time in file identity checks required for correctness, not a removable redundant materialization.

## After #2339

The seven measured route/readiness/journal/catalog/store source files are byte-identical on subsequent main d380c116630c4975164c6fe75d0e8b228c984273 (see source-fingerprints.txt). #2339 removes retired projection fields in protocol and summary; the normal fixture did not contain them. No material change to the dominant measured file identity checks. A separate full post-merge executable benchmark is not claimed, and the evidence remains an exact e7380622 measurement. A future architectural indexing proposal could revisit scaling, but would need to independently demonstrate correctness, freshness, and meaningful latency reduction. No such optimization is established by this data.
