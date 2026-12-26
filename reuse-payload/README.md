# Follow-up on EV #2333 message-field reuse and provider payload baseline

Exact a181f3d8741d0ede20172e495a5923e71c414e10, release authority unit 75/75 and protocol integration 189/189, Mac mini. Corresponding exact f55835d2017c870e9fe2e0113995cb3216adadb5 before vs a181f3d8 after: six alternating pairs of untouched protocol message_fold bench, 20 iterations/case, distinct copied binary fingerprints. 4,001-event coding replay median of per-run medians 4.1545→4.0049 ms (3.6% lower, every matched pair lower); 66-event provider replay 1.16056→1.16169 ms (effectively unchanged). This benchmark is Value-path replay, not actual provider/whole-request latency.

Exact follow-up 302ec3452d35db1704ee2248e79a72160c71f764: fresh locked release provider_payload bench, exact body equivalence assertion passed. In-memory fixture callback returns a fresh 1 MiB Vec for each image read, no provider calls.

| Case | Median | p90 | Output bytes | Alloc calls | Cumulative requested alloc bytes |
|---|---:|---:|---:|---:|---:|
| text Codex encode | 0.917 µs | 1.083 µs | 302 | 15 | 66,439 |
| text chat body | 0.583 µs | 0.667 µs | 136 | 22 | 2,812 |
| 1 MiB image Codex encode | 645.833 µs | 653.667 µs | 1,398,466 | 57 | 15,100,803 |
| 1 MiB image chat body | 310.375 µs | 319.333 µs | 1,398,331 | 75 | 9,448,213 |

Different adapter stages: chat body construction does not serialize the final JSON; do not present as a provider comparison. Allocation byte count is cumulative requested allocation traffic, not RSS. Actual EV Profiler same binary, owned process 4.02 s, 4,010 benchmark-thread samples, Budget::parts 61%, base64 encode 50.50%, Value serialization 26.46% (overlapping sample stack attributions; the two image cases dominate). Text cases hit sample cap and are too short for reliable CPU attribution. Source shows fixed 64KiB reservation in Codex encode: plausible allocation reduction for short cached payloads, not an established latency win. Image case retains several large intermediate buffers; preserving selection limits, cache identity and byte-equivalence is more important than speculative sweeping refactors. No full model call, network, credentials, actual image decoding or physical frame latency.
