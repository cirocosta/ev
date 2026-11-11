//! Always-on duration histograms: journal syncs, and the time threads
//! block on a contended lock in the session code (most often a session's
//! own), read through `GET /v1/server/timing`.
//!
//! A record costs two relaxed atomic adds. A sync adds one clock pair
//! around the fsync. An uncontended lock reads no clock; only a lock that
//! would block does. Not counted: a condvar's re-acquire inside
//! `wait_timeout` does not go through `lock`, and syncs made outside the
//! journal code, such as blobs and stores, do not pass the journal's
//! `sync`.
use ev_protocol::timing::{Histogram as Wire, Timing};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

const BUCKETS: usize = 24;

/// Durations counted in buckets that double from 1 us: bucket 0 is below
/// 2^10 ns, bucket i is [2^(9+i), 2^(10+i)) ns, and the last is 2^32 ns
/// (about 4.3 s) and above. Aligned like the perf harness's `Shard`, so
/// two histograms never share a cache line.
#[repr(align(128))]
pub struct Histogram {
    counts: [AtomicU64; BUCKETS],
    sum_ns: AtomicU64,
}

impl Histogram {
    // const for the statics; a Default would add nothing
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        Self {
            counts: [const { AtomicU64::new(0) }; BUCKETS],
            sum_ns: AtomicU64::new(0),
        }
    }

    pub fn record(&self, elapsed: Duration) {
        let ns = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
        // ilog2 of 1024 is 10, so bucket 1 starts there
        let bucket = usize::try_from(ns.checked_ilog2().unwrap_or(0).saturating_sub(9))
            .map_or(BUCKETS - 1, |b| b.min(BUCKETS - 1));
        self.counts[bucket].fetch_add(1, Relaxed);
        self.sum_ns.fetch_add(ns, Relaxed);
    }

    fn read(&self) -> Wire {
        let counts: Vec<u64> = self.counts.iter().map(|c| c.load(Relaxed)).collect();
        Wire {
            upper_ns: (10..=32).map(|bits| 1_u64 << bits).collect(),
            count: counts.iter().sum(),
            counts,
            sum_ns: self.sum_ns.load(Relaxed),
        }
    }
}

/// Every journal sync.
pub static SYNC: Histogram = Histogram::new();
/// Contended waits in `lock`.
pub static LOCK_WAIT: Histogram = Histogram::new();

pub fn snapshot() -> Timing {
    Timing {
        journal_sync: SYNC.read(),
        lock_wait: LOCK_WAIT.read(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_split_at_their_edges() {
        let histogram = Histogram::new();
        let cases = [
            (0, 0),
            (1023, 0),
            (1024, 1),
            (2047, 1),
            (2048, 2),
            ((1 << 32) - 1, 22),
            (1 << 32, 23),
        ];
        for (ns, bucket) in cases {
            let one = Histogram::new();
            one.record(Duration::from_nanos(ns));
            let read = one.read();
            assert_eq!(read.counts[bucket], 1, "{ns} ns");
            assert_eq!(read.count, 1);
            histogram.record(Duration::from_nanos(ns));
        }
        let huge = Histogram::new();
        huge.record(Duration::MAX);
        let read = huge.read();
        assert_eq!(read.counts[BUCKETS - 1], 1);
        assert_eq!(read.sum_ns, u64::MAX);
    }

    #[test]
    fn snapshot_counts_and_edges_are_consistent() {
        let histogram = Histogram::new();
        for ns in [5, 1500, 1500, 3_000_000] {
            histogram.record(Duration::from_nanos(ns));
        }
        let read = histogram.read();
        assert_eq!(read.counts.len(), BUCKETS);
        assert_eq!(read.upper_ns.len(), BUCKETS - 1);
        assert_eq!(
            (read.upper_ns[0], read.upper_ns[BUCKETS - 2]),
            (1 << 10, 1 << 32)
        );
        assert!(read.upper_ns.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(read.count, 4);
        assert_eq!(read.count, read.counts.iter().sum::<u64>());
        assert_eq!(read.sum_ns, 5 + 3000 + 3_000_000);
    }

    #[test]
    fn a_free_lock_records_nothing() {
        let waits = Histogram::new();
        let mutex = std::sync::Mutex::new(1);
        assert_eq!(*crate::lock_into(&mutex, &waits), 1);
        assert_eq!(waits.read().count, 0);
    }

    #[test]
    fn a_contended_lock_records_one_wait() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let waits = Histogram::new();
        let mutex = std::sync::Mutex::new(());
        let entering = AtomicBool::new(false);
        let held = crate::lock_into(&mutex, &waits);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                entering.store(true, Ordering::SeqCst);
                drop(crate::lock_into(&mutex, &waits));
            });
            while !entering.load(Ordering::SeqCst) {
                std::thread::yield_now();
            }
            // long enough for the waiter to block on the mutex
            std::thread::sleep(Duration::from_millis(100));
            drop(held);
        });
        let read = waits.read();
        assert_eq!(read.count, 1);
        assert!(read.sum_ns >= 50_000_000, "waited {} ns", read.sum_ns);
    }

    #[test]
    fn a_poisoned_lock_still_yields_its_guard() {
        let waits = Histogram::new();
        let mutex = std::sync::Mutex::new(7);
        let _ = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let _guard = mutex.lock().unwrap();
                    panic!("poison the mutex");
                })
                .join()
        });
        assert!(mutex.is_poisoned());
        assert_eq!(*crate::lock_into(&mutex, &waits), 7);
        assert_eq!(waits.read().count, 0);
    }
}
