# Phase-aware candidate filtering: dense commentary control

Exact dbd75aa03d34b71bfb1120a50c4b173e90a3ffad vs f55835d2017c870e9fe2e0113995cb3216adadb5. Both copied Release binaries built with identical default features, with the same ignored test-only probe appended. Reused the earlier owned synthetic 125,893,293 B reopened/loaded predecessor, mostly commentary after a two-message exchange. Six alternating pairs; same request oracle and zero current-journal offsets pass.

| Metric | Broad candidate index | Phase-aware index |
|---|---:|---:|
| Retained candidate count | 121,862 | 2 |
| Retained index vector capacity | 1,048,576 B | 32 B |
| First model request median | 57.206 ms | 44.125 µs |
| Competing reader median observed maximum wait | 337.667 µs | 0.1045 µs |

This is a 1,296× shorter first request in this intentionally adversarial synthetic loaded-history case, not typical conversation latency, provider time or physical frame pacing. Explicit loading is outside the timer; no cold-app startup claim. 21/21 assistant unit tests pass including updated append/reopen candidate assertions. The earlier EV Profiler recording establishes reverse projection as the hot path; the new operation is below reliable sampling resolution and direct timing is appropriate. All prior data and logs are preserved; new evidence is not a claim of whole-system improvement.

## Ordinary non-assistant journal control

Same copied perf-feature Release binaries, unchanged full session_perf::bench_server_session_load on ordinary (non-assistant) journals. Two alternating matched process pairs; each case uses the author's min-five/two-second budget. All four runs pass, same event/byte counts and exact allocation count/byte parity for fold-from-text.

| Ordinary fold-from-text | Pair 1 index → phase | Pair 2 index → phase |
|---|---:|---:|
| Real 1,007 | 2.208 → 2.244 ms | 2.244 → 2.255 ms |
| Real 10,002 | 22.432 → 22.691 ms | 23.487 → 22.846 ms |
| Small 10,005 | 8.629 → 13.768 ms | 8.631 → 8.652 ms |
| Small 100,001 | 89.458 → 105.813 ms | 87.361 → 87.631 ms |

Pair 1's phase Small cases had substantial unrelated control drift (e.g. read+UTF-8 0.252→0.401 ms and Value parse 7.842→10.648 ms on 10,005 records, neither operation uses the new candidate predicate); all data retained, not pooled with pair 2. Pair 2's text-fold medians were within ~3% and exact allocations equal. Therefore no reproducible regression in these controls, but this is not a strict isolated-host ±1% non-regression claim. Use stable host controls or repeat the ordinary check before a strict performance gate. No native UI claim.
