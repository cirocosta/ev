# Phase-aware candidate filtering: dense commentary control

Exact dbd75aa03d34b71bfb1120a50c4b173e90a3ffad vs f55835d2017c870e9fe2e0113995cb3216adadb5. Both copied Release binaries built with identical default features, with the same ignored test-only probe appended. Reused the earlier owned synthetic 125,893,293 B reopened/loaded predecessor, mostly commentary after a two-message exchange. Six alternating pairs; same request oracle and zero current-journal offsets pass.

| Metric | Broad candidate index | Phase-aware index |
|---|---:|---:|
| Retained candidate count | 121,862 | 2 |
| Retained index vector capacity | 1,048,576 B | 32 B |
| First model request median | 57.206 ms | 44.125 µs |
| Competing reader median observed maximum wait | 337.667 µs | 0.1045 µs |

This is a 1,296× shorter first request in this intentionally adversarial synthetic loaded-history case, not typical conversation latency, provider time or physical frame pacing. Explicit loading is outside the timer; no cold-app startup claim. 21/21 assistant unit tests pass including updated append/reopen candidate assertions. The earlier EV Profiler recording establishes reverse projection as the hot path; the new operation is below reliable sampling resolution and direct timing is appropriate. All prior data and logs are preserved; new evidence is not a claim of whole-system improvement.
