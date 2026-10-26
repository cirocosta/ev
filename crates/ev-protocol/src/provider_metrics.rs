//! Bounded, process-local native logical provider call telemetry.
use serde::{Deserialize, Serialize};

// fields default so a viewer still reads a server that predates them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderMetrics {
    pub started_at: String,
    pub window_seconds: u64,
    /// Actual exposure in the second-resolution (T-window, T] interval.
    pub observed_seconds: u64,
    pub point_seconds: u64,
    pub coverage: String,
    pub rows: Vec<ProviderMetricRow>,
    pub dropped_series_calls: u64,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderMetricRow {
    pub provider: String,
    pub model: String,
    pub effort: String,
    pub calls: u64,
    pub errors: u64,
    pub cancelled: u64,
    pub in_flight: u64,
    pub retries: u64,
    pub successes: u64,
    /// False if the sample capacity omitted any successful duration in this window.
    pub latency_complete: bool,
    pub p50_ms: Option<u64>,
    pub p95_ms: Option<u64>,
    pub p99_ms: Option<u64>,
    pub points: Vec<ProviderMetricPoint>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderMetricPoint {
    /// Endpoint T of the same selected-window (T-window, T] rolling p99.
    pub at: String,
    pub observed_seconds: u64,
    pub successes: u64,
    pub latency_complete: bool,
    pub p99_ms: Option<u64>,
}
