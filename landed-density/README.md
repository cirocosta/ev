# Additional record-density control for merged EV #2332

Exact merged revision bf5e3791126f2198c860079f55dadec2c61970bb. Same test-only held-reader probe as the earlier landed evidence, plus dense-probe.rs (append both to ev-session/src/assistant/tests.rs). No production change. Fresh locked release build on Mac mini. The previous PR revision 30e107b1f2388656a271deae4511b93af781b91a (new-bin in the earlier lock review) cloned no snapshot and decoded while holding the owner lock. Both binaries use the same exact two-message oracle and zero current-journal offsets.

Prepare two synthetic closed assistant journals by real session append_group batches; use sparse 256 KiB commentary and dense 900-byte commentary, same first delivered exchange at the beginning. Total file bytes differ by 0.21%. Reopen and explicitly load each closed predecessor before timing, fresh process and manager per sample. The same observer tries the actual owner lock (50 microsecond sleep between attempts). Six AB/BA pairs per comparison.

| Exact merged revision | Sparse | Dense |
|---|---:|---:|
| Journal bytes | 126,155,307 | 125,893,293 |
| Record handles | 488 | 121,867 |
| Snapshot handle-array bytes (size_of * len; no payload copies) | 15,616 | 3,899,744 |
| Clone p50 (median of 31-probe p50s across six processes) | 0.750 µs | 212.542 µs |
| Clone p95 (median of six per-process p95s) | 0.792 µs | 233.979 µs |
| First request (median) | 9.363 ms | 57.493 ms |
| Maximum observed competing reader wait (median) | 0.084 µs | 306.938 µs |

Separate matched AB/BA dense fixture comparison: prior in-lock-decode first request 53.088 ms vs landed 57.182 ms; observed competing reader wait 52.983 ms vs 0.318 ms (167x shorter); observer acquisitions median 2 vs 732. Exact output oracle passed in all cases. This demonstrates the earlier fix is still valuable at substantially higher record density, not that lock copying is constant-time. Snapshot clone probe times just lines.to_vec() inside Manager::passive; not full lock hold nor total allocations; the handle array is the known vector payload. First-request cost still grows with record count due to reverse decoding. No claim about real record distribution, warm model request timing, user-facing UI, physical FPS, or production providers. Existing EV Profiler CPU evidence covers the earlier sparse fixture; these are direct lock/timing measurements, not profiler-derived frame results. Do not reopen the merged PR or add speculative indexes on this basis.

Reproduce:
```sh
cargo test --locked --release -p ev-session --lib --no-run
DOT_HISTORY_ROOT=OWNED_NEW_PATH DOT_HISTORY_MODE=prepare DOT_HISTORY_FILLER=900 BINARY --ignored --exact assistant::tests::dot_history_density --nocapture --test-threads=1
DOT_HISTORY_ROOT=OWNED_NEW_PATH BINARY --ignored --exact assistant::tests::dot_loaded_predecessor_read_wait --nocapture --test-threads=1
DOT_HISTORY_ROOT=OWNED_NEW_PATH DOT_HISTORY_MODE=clone BINARY --ignored --exact assistant::tests::dot_history_density --nocapture --test-threads=1
```
Repeat with filler 262144 and alternating order. All data are synthetic; raw source journals are not uploaded.
