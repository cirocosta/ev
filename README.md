# EV archives: matched proof of the borrowed-row and bounded index changes

Exact parent main c4934fa51e4a33c2888ca04cb8871c43d5084d72 vs landed fcdd0c019b7dcac014f85f2a0236944c689e4f47, range includes 7bbe571f, dbbd496b, 252f2808, fcdd0c01. Same pinned Rust 1.99.1/EV UI dependency, Mac ARM64. Local disposable Git worktrees, only test modules appended; no archive/delete action, user data, network calls or production code changes. All fixtures are invented in-memory rows.

Build cargo test --locked --release -p ev-live --lib --no-run on each patch, with separate copied test executables. Touch test source before building to avoid incorrect reuse across shared scratch target. Verified distinct binary hashes:
- base a529eacecbd4860a63cebcf9ce8e3e66b7da337be8299ac607c4cd3306bbafdb
- head 281bbe4dd0f59c3e56cfe346450602d77aa129b309209a0c35b8554ac8b034bf

Six AB/BA pairs each100 iterations (two warmup). All outputs validated every time outside timed region. DOT_ARCHIVE_MODE=same/changed DOT_ARCHIVE_ROUNDS=100 BINARY --exact archives::dot_archive_perf::dot_archive_snapshot_probe --nocapture --test-threads=1. Walk: same env rounds and --exact archive_ops::dot_tree_perf::dot_archive_walk_probe. Recheck: DOT_ARCHIVE_MODE=unlisted/none and --exact archive_ops::dot_tree_perf::dot_archive_recheck_probe. Allocation counters are actual EV Gauge thread-local calls/requested bytes. Earlier scratch fixture alternated blank and whitespace and correctly showed variable query-string allocation; final fixture alternates equal-length whitespace strings, no production change relied on varying counts.

## Results

Median of six run percentiles, microseconds (not pooled; no UI-thread timing).

| Actual pure operation (10,000 synthetic rows) | Base p50/p95/p99 | Head p50/p95/p99 | Requested bytes base→head |
|---|---|---|---:|
| Unfiltered snapshot, same rows, alternating equal-length whitespace queries | 23.500/24.396/26.417 | 3.458/3.500/3.563 | 160002→2 |
| Unfiltered snapshot, toggle one offline row | 103.375/107.729/121.021 | 97.000/103.730/116.354 | 1520034→1360034 |
| Archive traversal with 9,999 direct children, expected leaf-first order | 317.001/477.042/508.063 | 225.271/229.521/248.271 | 1925784→1139352 |
| Read-only recheck, 1,000 targets and 9,000 unrelated unlisted parent links | 4014.604/4043.687/4057.480 | 436.396/445.500/454.208 | 304440→339264 |
| Read-only recheck, no unlisted links | 49.292/50.584/53.292 | 49.500/50.146/56.500 | 34440→34440 |

Allocation calls same 2→1, changed 6→5, walk42 both, recheck unlisted19001→19002 (extra lazy ID set buys the 9× compute reduction), recheck none1001 unchanged. Snapshot comparison checks query/index and region, same path shares old Arc row/index; changed toggles one row and exact dirty range; walk checks every planned ID in reverse leaf-first order; rechecks only invoke validation, no execution or server. Important caveat: unchanged query+directory Builder normally builds nothing; same snapshot here measures the actual function when equivalent blank/whitespace query changes, not a steady UI frame. Recheck test fixture intentionally isolates large synthetic dependency comparisons; no general claim on typical deletion latency or permission behavior, actual actions excluded. Result validates simpler ownership and lazy index strategy.

Actual EV Profiler record, self-built binary SHA256 33047e1eebd03c106ee6c52a9b12f535a1c539ec4bb3c117fa311f9ec7507183. 100000 same snapshots, 6000 walks, 1000 unlisted rechecks, both exact builds, same named test-thread selection:
same 1977→338 samples (archive snapshot function cumulative1.96s→323ms); walk1930→1448; recheck3835→429. Sole test PIDs respectively70921/70966,71054/71066,71094/71105; six exact XML exports compressed, no unrelated processes/raw bundles. CPU statistical sampling not a timing/presentation guarantee.

Actual exact head: 305 unit tests green, 1 existing ignored (3 probes filtered); actual locked Release live integration filters archive_ops 11 passed, archives 5 passed, including new known-unlisted-target refusal and whitespace query controls. No real sessions deleted, no external action. This is a positive post-merge review of current changes, not a request for additional abstraction.
