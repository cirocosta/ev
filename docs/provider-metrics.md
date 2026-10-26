# Provider call metrics

The server exposes `GET /v1/provider-metrics?window=15m|1h`.
See the [HTTP API](http-api.md) for transport authentication and client access.

The snapshot includes `started_at`, `window_seconds`, `point_seconds: 60`,
`observed_seconds`, `coverage: "native-provider-calls"`, `dropped_series_calls`,
and `rows` grouped by `provider`, `model`, and `effort`. Rows report `calls`,
`errors`, `cancelled`, `in_flight`, successful-response `retries`, `successes`,
`latency_complete`, nullable `p50_ms`, `p95_ms`, `p99_ms`, and `points`.
Calls are logical native complete/compact operations, including preparation,
stream consumption and retries, not physical HTTP attempts. Constructors and
unsupported compaction are excluded. Claude Code's external runtime is unmeasured.

Calls include successes, failures, and cancellations; cancellation is not an
error. Durations cover successes only, captured before the collector lock and
truncated to integer milliseconds. Percentiles are nearest-rank observed samples,
without interpolation or histogram estimates. p50 needs one success, p95 needs 20,
p99 needs 100. If capacity omits any duration in an interval, `latency_complete`
is false and all its percentiles are null, not biased subset estimates.

One monotonic-clock timestamp T anchors the snapshot. Calls belong to completion
seconds in `(T-W, T]`, W=900 or 3600. Rates use actual exposure:
`observed_seconds = max(0, T-max(started,T-W))`; startup can be partial.
Chart endpoints are `T-W, T-W+60, ..., T` (16 or 61 points). Each has `at`,
`observed_seconds`, `successes`, `latency_complete`, and nullable `p99_ms` for
the same rolling window ending there, not a per-minute percentile. The last point
equals the row p99. Idle periods retain p99 while enough successes remain;
insufficient samples are gaps, not zeros.

Telemetry resets on restart and never reads journals. Limits: 128 series, 7200
nonempty completion-second buckets and 8192 successful durations per series across
two hours (the extra hour supports historical one-hour windows). Raw duration
payload is at most 8 MiB overall; vector allocation overhead, bucket maps, counters,
labels, and snapshot clones add memory. These are bounds, not measured budgets.
At capacity the oldest retained duration makes room for each new one, never a
counter, so recent intervals keep their percentiles and older intervals lose them. Excess new series increment
`dropped_series_calls` until capacity expires. Labels allow 96 ASCII identifier
characters; invalid labels become `other`. No requests, prompts, session IDs,
error messages, credentials, or endpoint URLs are retained.
