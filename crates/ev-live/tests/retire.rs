//! What `Hub::retire` does while the runtime frees slower than the UI
//! retires: the UI thread never frees a snapshot, and the backlog stays
//! within `RETIRE_BACKLOG`. A held `stall_retirement` stands for a runtime
//! that is busy elsewhere, so the overload does not depend on timing.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_live::hub::{RETIRE_BACKLOG, RetireStats};
use ev_live::{Config, Firehose, Hub, Params, SessionSnap, Wakes};

fn hub() -> Hub {
    let source = Arc::new(Firehose::new(Params {
        sessions: 1,
        summary_changes_per_sec: 0.0,
        ..Params::default()
    }));
    Hub::new(source, Wakes::new(|| {}), Config::default())
}

/// Spins until the runtime freed `count` snapshots.
fn runtime_freed(hub: &Hub, count: u64) -> RetireStats {
    let start = Instant::now();
    loop {
        let stats = hub.retire_stats();
        if stats.runtime_frees >= count {
            return stats;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the runtime freed {} of {count}",
            stats.runtime_frees
        );
        std::thread::yield_now();
    }
}

#[test]
fn an_overload_is_queued_for_the_runtime_and_never_freed_by_the_caller() {
    let hub = hub();
    let snap = Arc::new(SessionSnap::connecting("s".into()));
    // well past the 256 the first design queued, well within the bound.
    let count = RETIRE_BACKLOG / 2;
    assert!(count > 256);
    let stall = hub.stall_retirement();
    for _ in 0..count {
        hub.retire(Arc::clone(&snap));
    }
    let stats = hub.retire_stats();
    assert_eq!(stats.caller_frees, 0, "the caller freed a snapshot");
    assert_eq!(stats.peak_backlog, count);
    drop(stall);
    let stats = runtime_freed(&hub, count as u64);
    assert_eq!(stats.caller_frees, 0);
    assert_eq!(Arc::strong_count(&snap), 1);
}

#[test]
fn the_backlog_never_exceeds_its_bound() {
    let hub = hub();
    let snap = Arc::new(SessionSnap::connecting("s".into()));
    let extra = 5;
    let stall = hub.stall_retirement();
    for _ in 0..RETIRE_BACKLOG + extra {
        hub.retire(Arc::clone(&snap));
    }
    let stats = hub.retire_stats();
    assert_eq!(stats.peak_backlog, RETIRE_BACKLOG);
    // a runtime that frees nothing across the whole bound is wedged:
    // only then does the caller free, and it is counted.
    assert_eq!(stats.caller_frees, extra as u64);
    drop(stall);
    runtime_freed(&hub, RETIRE_BACKLOG as u64);
    assert_eq!(Arc::strong_count(&snap), 1);
}
