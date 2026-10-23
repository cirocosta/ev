//! Headless model timings; these do not measure UI layout or font shaping.

use std::time::{Duration, Instant};

use super::Sample;

/// repeats batches with setup excluded by the caller's timer.
pub fn measure(name: &str, input_bytes: usize, mut batch: impl FnMut() -> (Sample, u32)) {
    batch();
    let until = Instant::now() + Duration::from_millis(150);
    let mut total = Sample::default();
    let mut operations = 0u64;
    while Instant::now() < until {
        let (sample, count) = batch();
        total = total + sample;
        operations += u64::from(count);
    }
    println!(
        "EV_BENCH {}",
        serde_json::json!({
            "workload": name,
            "input_bytes": input_bytes,
            "ops": operations,
            "ns_total": total.took.as_nanos(),
            "allocs_total": total.allocs.allocs,
            "bytes_total": total.allocs.bytes,
            "ns_per_op": total.took.as_nanos() / u128::from(operations),
            "allocs_per_op": total.allocs.allocs / operations,
            "bytes_per_op": total.allocs.bytes / operations,
        })
    );
}
