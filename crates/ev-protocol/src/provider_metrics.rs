//! Bounded, process-local native logical provider call telemetry.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderMetrics {
    pub started_at: String,
    pub window_seconds: u64,
    /// Actual observed exposure, clipped to the retained minute window.
    pub observed_seconds: u64,
    pub bucket_seconds: u64,
    pub coverage: String,
    pub rows: Vec<ProviderMetricRow>,
    pub dropped_series_calls: u64,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderMetricRow {
    pub provider: String,
    pub model: String,
    pub effort: String,
    pub calls: u64,
    pub errors: u64,
    pub cancelled: u64,
    pub in_flight: u64,
    pub retries: u64,
    pub p50_ms: Option<u64>,
    pub p95_ms: Option<u64>,
    pub p99_ms: Option<u64>,
    pub buckets: Vec<ProviderMetricBucket>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderMetricBucket {
    pub start: String,
    /// Zero means this minute has not been observed, not a zero call rate.
    pub observed_seconds: u64,
    pub calls: u64,
    pub errors: u64,
    pub cancelled: u64,
    pub p50_ms: Option<u64>,
}
