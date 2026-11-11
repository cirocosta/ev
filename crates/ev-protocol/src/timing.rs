//! The server's always-on duration histograms.
use serde::{Deserialize, Serialize};

// fields default so a viewer still reads a server that predates them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Timing {
    /// Time spent in each journal sync.
    pub journal_sync: Histogram,
    /// Time threads blocked on a contended lock in the session code, most
    /// often a session's own.
    pub lock_wait: Histogram,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Histogram {
    /// The exclusive upper edge of every bucket but the last, in
    /// nanoseconds and strictly increasing. The last bucket has no edge.
    pub upper_ns: Vec<u64>,
    /// Durations counted in each bucket: one more than `upper_ns` has.
    pub counts: Vec<u64>,
    /// The sum of `counts`.
    pub count: u64,
    /// The sum of the recorded durations in nanoseconds, wrapping at
    /// 2^64.
    pub sum_ns: u64,
}
