//! What `Hub::retire` does while the runtime frees slower than the UI
//! retires: the queue stays within `RETIRE_BACKLOG`, the caller releases
//! a handle only past it, and the runtime drains the rest. A held `stall_retirement` stands for a runtime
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
fn a_stalled_runtime_queues_to_the_bound_then_the_caller_frees_and_all_drains() {
    let hub = hub();
    let snap = Arc::new(SessionSnap::connecting("s".into()));
    let extra = 5;
    let stall = hub.stall_retirement();

    // as many as the list holds: all of them wait for the runtime.
    for _ in 0..RETIRE_BACKLOG {
        hub.retire(Arc::clone(&snap));
    }
    let stats = hub.retire_stats();
    assert_eq!(stats.caller_frees, 0, "the caller freed a snapshot");
    assert_eq!(stats.peak_backlog, RETIRE_BACKLOG);

    // past the bound the caller releases the handle, and it is counted;
    // the queue does not grow.
    for _ in 0..extra {
        hub.retire(Arc::clone(&snap));
    }
    let stats = hub.retire_stats();
    assert_eq!(stats.caller_frees, extra as u64);
    assert_eq!(stats.peak_backlog, RETIRE_BACKLOG);

    // the runtime comes back and takes everything that was queued.
    drop(stall);
    let stats = runtime_freed(&hub, RETIRE_BACKLOG as u64);
    assert_eq!(stats.caller_frees, extra as u64);
    assert_eq!(Arc::strong_count(&snap), 1);
}
