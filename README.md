# Independent EV search-cap performance verification

Exact prior main df41897a97526764c5f28ce5f814adbf4028e6b1 vs landed c4934fa51e4a33c2888ca04cb8871c43d5084d72. Only test-only probe added to each separate worktree. Old code calls the actual Snapshot::find_all and truncates at the existing 100k worker cap, new calls actual Snapshot::find_up_to at the same cap. No user documents, provider calls, foreground interaction, or production code changes.

Mac ARM64, same pinned Rust 1.99.1 and toolkit. Build cargo test --locked --release -p ev-edit --lib --no-run then copy distinct registered test binary. Because the shared scratch target reused equal timestamps, an initial head build falsely reused baseline; discarded that result, forced fresh head source compilation via touch of scratch source, confirmed new bounded_find test present and both binary hashes distinct. No timings were taken with the stale head executable.

- Baseline binary SHA256 a29eafc2120c6220688f8478aac87b16acd52076c69d841be7412a2934601923
- Head binary SHA256 7e87f25e4844dea28bc792bd4de3fa13a303601811eb527714094dd07aec2c42

Run each with DOT_FIND_WORKLOAD=dense/sparse DOT_FIND_ROUNDS=100 binary --exact buffer::dot_find_probe::dot_find_cap_probe --nocapture --test-threads=1. Six AB/BA pairs per workload. Buffer/snapshot construction outside timed search. Dense: 2,000,000 bytes of 1M nonoverlapping é matches, capped to first 100k. Sparse: same 2,000,000 bytes comprising 2000 é matches separated by 998 ASCII bytes, all kept. Every exact result range validated outside timed region; allocations measured from actual gauge thread counters, requested cumulative bytes not retained heap. Two warmup rounds omitted. Percentiles below medians of six per-process percentile values, not pooled distribution.

| Workload | p50 old→new | p95 old→new | p99 old→new |
|---|---:|---:|---:|
| Dense | 2.933→0.1895 ms | 3.197→0.1992 ms | 3.354→0.2103 ms |
| Sparse | 328.81→327.73us | 337.56→334.31us | 346.67→345.60us |

Dense allocation calls 297→52, cumulative requested bytes 39,605,336→4,995,424; returned capacity 1,048,576→131,072 ranges (~16 MiB→2 MiB vector payload); cancellation poll calls 31→4. Sparse 288 allocation calls/6,116,440 requested bytes, capacity 2048 and 31 cancellation polls both unchanged. No need to reserve a blanket cap for sparse queries.

Actual EV Profiler 3000 dense searches each, same task-owned probe binaries. ev-profiler record DIR -- BINARY --exact buffer::dot_find_probe::dot_find_cap_probe --nocapture --test-threads=1 with DOT_FIND_WORKLOAD=dense DOT_FIND_ROUNDS=3000, then summary/top. Profiler binary SHA256 33047e1eebd03c106ee6c52a9b12f535a1c539ec4bb3c117fa311f9ec7507183. Sole task PIDs 68908/68989; named test thread samples 9263→700; inclusive actual find functions 8.83 s→604 ms. Actual sampled CPU attribution, not UI input-to-display/gpu/FPS. Only owned-process exported XML, no raw trace bundles.

Final exact head all ev-edit unit tests, excluding the benchmark probe: 54 passed, 1 existing ignored. Existing new bounded match test passed. This proves capped search behavior and reduced allocation/time in the dense workload; sparse controls unchanged. Does not measure entire asynchronous publication or native editor painting.
