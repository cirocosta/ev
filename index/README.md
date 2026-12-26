# Independent matched review of the assistant-chat index

Before exact 71598cb32ee7272f8fda9fd850fe64c10d90293f, after exact dbd75aa03d34b71bfb1120a50c4b173e90a3ffad. Same unchanged benchmark (identical fixture byte counts), fresh locked release builds and distinct copied binaries on Mac mini 27.2.1. Three alternating AB/BA pairs, each process runs all four original perf cases with one warmup and a two-second per-case budget. Exact author test oracles pass. Values are medians of the three per-run medians (p90s likewise), not a pooled p95. Allocation traffic counts from the benchmark per projection, not RSS.

| Case | Before median | After median | Before p90 | After p90 | Allocations before/after | Bytes before/after |
|---|---:|---:|---:|---:|---:|---:|
| Many turns cold | 45.851 ms | 42.754 ms | 46.025 ms | 42.901 ms | 192840 / 156443 | 80,528,896 / 71,470,343 |
| Many turns loaded | 1.608 ms | 38.459 µs | 1.634 ms | 39.833 µs | 37241 / 739 | 9,272,864 / 199,326 |
| One long turn cold | 72.902 ms | 43.523 ms | 74.402 ms | 43.713 ms | 817285 / 144895 | 224,423,899 / 55,892,040 |
| One long turn loaded | 28.353 ms | 8.042 µs | 28.561 ms | 8.584 µs | 672600 / 112 | 168,566,029 / 27,275 |

Tests on exact after: 21 assistant, 140 peer tests passed; manual benchmark ignored in ordinary tests and executed separately six times across both modes. 
EV Profiler actual process recording after: 8.44 s, 8,368 thread samples, 3,983 focused on previous_exchange, of which folded was 3.98 s (99.92%) and recent_chat was 2 ms (0.05%). Before recording 4,989 focus samples, recent_chat 1.78 s (35.62%). Dynamic benchmark repetition counts changed: total sampled weight is attribution, **not** a normalized latency comparison; direct per-sample timings above are the comparable result. The remaining cold time is overwhelmingly authoritative folding; do not bypass validation for a speculative win.

## Orthogonal commentary-heavy density check

The earlier merged bf5e37911 dense fixture (125,893,293 bytes, 121,867 records with a delivered exchange followed by small commentary records) was reused. Same held-reader model-request oracle, six alternating pairs, distinct copied test-only binaries: original landed dense-bin and dbd75aa index-density-bin with the attached read-wait test and an extra candidate count before timing. New index retains 121,862 candidates, 1 MiB retained vector capacity; it does not exclude commentary on this revision. This workload therefore sees similar request/lock times and added index storage; it does not share the dramatic gain of the tool-heavy benchmark. Raw logs include all pairs. No claim this fixture represents typical user journals. This is a bounded follow-up control; preserve parity if narrowing candidate admission later.
