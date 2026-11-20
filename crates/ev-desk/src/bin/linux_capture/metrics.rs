//! Allocation-free lab counters. Neither SDL times nor swap returns
//! are compositor presentation timestamps.

use std::time::{Duration, Instant};

const UPPER: [u64; 32] = [
    25, 50, 100, 125, 250, 500, 750, 1_000, 1_250, 1_500, 2_000, 2_500, 3_000, 4_000, 5_000, 6_000,
    7_000, 8_333, 10_000, 12_000, 16_666, 20_000, 25_000, 33_333, 40_000, 50_000, 66_666, 83_333,
    100_000, 150_000, 500_000, 1_000_000,
];

pub struct Histogram {
    counts: [u64; UPPER.len() + 1],
    n: u64,
    max: u64,
}

impl Default for Histogram {
    fn default() -> Self {
        Self {
            counts: [0; UPPER.len() + 1],
            n: 0,
            max: 0,
        }
    }
}

impl Histogram {
    pub fn record(&mut self, duration: Duration) {
        // Round up rather than classifying a deadline overrun as on time.
        let us = u64::try_from(duration.as_nanos().div_ceil(1_000)).unwrap_or(u64::MAX);
        self.counts[UPPER.partition_point(|&limit| limit < us)] += 1;
        self.n += 1;
        self.max = self.max.max(us);
    }

    fn upper(&self, p: u64) -> u64 {
        let rank = (self.n * p).div_ceil(100);
        let mut preceding = 0;
        for (i, &count) in self.counts.iter().enumerate() {
            preceding += count;
            if preceding >= rank {
                return UPPER.get(i).copied().unwrap_or(self.max).min(self.max);
            }
        }
        self.max
    }

    pub fn report(&self, label: &str) {
        if self.n > 0 {
            println!(
                "native lab {label} us n={} p50_upper={} p95_upper={} p99_upper={} max={}",
                self.n,
                self.upper(50),
                self.upper(95),
                self.upper(99),
                self.max
            );
        }
    }
}

#[derive(Default)]
pub struct Graphics {
    pub swap: Histogram,
    pub worker: Worker,
}

#[derive(Default)]
pub struct Worker {
    pub queue: Histogram,
    pub issue: Histogram,
    pub fence: Histogram,
    ack_gap: Histogram,
    previous_ack: Option<Instant>,
    pub retire: Histogram,
}

impl Worker {
    pub fn note_ack(&mut self, at: Instant) {
        if let Some(previous) = self.previous_ack.replace(at) {
            self.ack_gap.record(at - previous);
        }
    }
}

#[derive(Default)]
pub struct Frontend {
    pub input_queue: Histogram,
    pub input_dispatch: Histogram,
    pub frame_callback: Histogram,
    pub input_alloc: [u64; 2],
    pub frame_alloc: [u64; 2],
    pub captures: u64,
}

impl Frontend {
    pub fn record_alloc(target: &mut [u64; 2], before: (u64, u64)) {
        let after = ev_gauge::alloc::thread_counts();
        target[0] += after.0 - before.0;
        target[1] += after.1 - before.1;
    }

    pub fn report(&self, gfx: &Graphics) {
        if self.captures != 0 {
            println!(
                "native lab timing suppressed: diagnostic readback requested {} time(s)",
                self.captures
            );
            return;
        }
        self.input_queue
            .report("SDL stamp to dequeue (millisecond clock)");
        self.input_dispatch.report("foreground input dispatch");
        self.frame_callback.report("foreground frame callback");
        gfx.worker
            .queue
            .report("graphics admission to worker dequeue");
        gfx.worker.issue.report("graphics GL issue");
        gfx.worker
            .retire
            .report("graphics admission to observed GL completion");
        gfx.worker
            .fence
            .report("graphics explicit GL retirement wait");
        gfx.worker
            .ack_gap
            .report("graphics consecutive swap-return gaps (includes idle)");
        gfx.swap.report("graphics swap API");
        println!(
            "native lab Rust foreground allocations input={}/{} B frame={}/{} B; no driver counts; no scanout timestamps",
            self.input_alloc[0], self.input_alloc[1], self.frame_alloc[0], self.frame_alloc[1]
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histogram_preserves_tail_and_rounds_up_deadlines() {
        let mut h = Histogram::default();
        for _ in 0..95 {
            h.record(Duration::from_micros(125));
        }
        for _ in 0..4 {
            h.record(Duration::from_nanos(8_333_001));
        }
        h.record(Duration::from_millis(1_500));
        assert_eq!(h.upper(95), 125);
        assert_eq!(h.upper(99), 10_000);
        assert_eq!(h.upper(100), 1_500_000);
    }
}
