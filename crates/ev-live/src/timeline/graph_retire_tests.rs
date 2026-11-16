//! Actual payload destruction after a forced draining/queued saturation order.

use super::timeline_owner_tests::{done, world};
use super::*;
use crate::timeline::graph::{DropProbe, GraphSnapshot};

fn snapshot(probe: &DropProbe) -> Arc<GraphSnapshot> {
    let mut snap = GraphSnapshot::default();
    snap.observe_drop(probe, 1024);
    Arc::new(snap)
}

#[tokio::test]
async fn draining_and_queued_batches_keep_the_caller_drop_fallback_explicit() {
    let (hub, _streams) = world();
    let probe = DropProbe::default();
    let before = hub.retire_stats();
    let held = hub.hold_retirement().await;
    let batch = hub.hold_next_retirement_batch();
    for _ in 0..RETIRE_BACKLOG {
        hub.retire(Retired::TimelineGraph(snapshot(&probe)));
    }
    drop(held);
    done("256 payloads in actual spare batch", batch.entered()).await;
    for _ in 0..RETIRE_BACKLOG {
        hub.retire(Retired::TimelineGraph(snapshot(&probe)));
    }
    let caller = std::thread::current().id();
    hub.retire(Retired::TimelineGraph(snapshot(&probe)));
    assert_eq!(
        probe.records(),
        [caller],
        "the next exclusive payload drops on caller"
    );
    assert_eq!(hub.retire_stats().caller_frees, before.caller_frees + 1);
    assert_eq!(hub.retire_stats().runtime_frees, before.runtime_frees);
    batch.release();
    done(
        "all payload fields freed before last-field witnesses",
        probe.freed(513),
    )
    .await;
    done(
        "post-free completion of both draining passes",
        hub.retired_after(before.runtime_frees + 511),
    )
    .await;
    let records = probe.records();
    assert_eq!(records.len(), 513);
    assert_eq!(
        records.iter().filter(|&&thread| thread == caller).count(),
        1
    );
    assert_eq!(hub.retire_stats().runtime_frees, before.runtime_frees + 512);
    assert_eq!(hub.retire_stats().peak_backlog, RETIRE_BACKLOG);
}

#[tokio::test]
async fn replacement_and_slot_close_release_their_exclusive_payloads_on_runtime() {
    let (hub, _streams) = world();
    let probe = DropProbe::default();
    let caller = std::thread::current().id();
    let slot = Slot::new(snapshot(&probe), &Wakes::new(|| {}));
    let old = slot.load();
    slot.publish(snapshot(&probe));
    hub.retire(Retired::TimelineGraph(old));
    done("replaced payload freed", probe.freed(1)).await;
    hub.retire(Retired::TimelineGraphSlot(slot));
    done("slot payload freed", probe.freed(2)).await;
    assert!(probe.records().iter().all(|&thread| thread != caller));
}

#[tokio::test]
async fn the_after_swap_probe_gate_observes_root_cancellation() {
    let (hub, _streams) = world();
    let probe = DropProbe::default();
    let batch = hub.hold_next_retirement_batch();
    hub.retire(Retired::TimelineGraph(snapshot(&probe)));
    done("held after swap", batch.entered()).await;
    drop(hub);
    // this observes this tiny gated batch's completion, not a general
    // guarantee that Hub drop joined arbitrary native/blocking work.
    done("gate canceled and actual payload freed", probe.freed(1)).await;
}
