//! The hand-off of replaced snapshots: what the UI thread pays when it
//! retires large snapshots, in a burst and at the pace of frames.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_gauge::Run;

use crate::firehose::{Firehose, Params};
use crate::hub::{Config, Hub, RETIRE_BACKLOG};
use crate::row::Row;
use crate::session::SessionSnap;
use crate::slot::Wakes;
use crate::tree::Tree;

/// Four times what the list holds, so a case cannot pass by matching the
/// bound: what the caller frees past it is reported.
const SNAPS: u64 = 4 * RETIRE_BACKLOG as u64;

/// `SNAPS` snapshots of 2,000 rows each (about 0.55 MB apiece), each the
/// last reference to its rows, and the bytes one of them holds.
fn snapshots() -> (Vec<Arc<SessionSnap>>, u64) {
    const ROWS: u64 = 2000;
    let (_, before) = ev_gauge::alloc::thread_counts();
    let snaps: Vec<Arc<SessionSnap>> = (0..SNAPS)
        .map(|n| {
            let rows: Tree<Row> = (0..ROWS).map(|r| super::row(n * ROWS + r)).collect();
            Arc::new(SessionSnap {
                rows,
                ..SessionSnap::connecting("s".into())
            })
        })
        .collect();
    let (_, after) = ev_gauge::alloc::thread_counts();
    (snaps, (after - before) / SNAPS)
}

fn hub() -> Hub {
    let source = Arc::new(Firehose::new(Params {
        sessions: 1,
        summary_changes_per_sec: 0.0,
        ..Params::default()
    }));
    Hub::new(source, Wakes::new(|| {}), Config::default())
}

/// Where the handles were released and how deep the queue got. The
/// megabytes are what this fixture's unshared snapshots held at that
/// depth, not a bound on memory: real snapshots share rows with the live
/// one.
#[cfg_attr(not(feature = "probe"), allow(unused_variables))]
fn report(run: &mut Run, hub: &Hub, per_snapshot: u64) {
    #[cfg(feature = "probe")]
    {
        let stats = hub.retire_stats();
        #[allow(clippy::cast_precision_loss)] // counts here stay far below 2^52.
        {
            run.note("freed_on_caller", stats.caller_frees as f64);
            run.note("peak_backlog", stats.peak_backlog as f64);
            run.note(
                "fixture_mb_at_peak",
                (stats.peak_backlog as u64 * per_snapshot) as f64 / 1e6,
            );
        }
    }
}

/// Four times the bound in snapshots, retired back to back with the
/// runtime freeing as fast as it can. A sample is one `Hub::retire` call
/// on this thread. A loop that outruns the runtime for more than the
/// bound is not a frame of the application (see `retire_frames`): the
/// case reports what then happens in its notes. Past the bound the
/// caller releases the handle, and the budget is what one such free may
/// cost.
pub(super) fn retire_burst(run: &mut Run) {
    let (mut snaps, per_snapshot) = snapshots();
    let hub = hub();
    while let Some(snap) = snaps.pop() {
        run.sample(|| hub.retire(snap));
    }
    report(run, &hub, per_snapshot);
    hub.shutdown();
}

/// The same snapshots retired at the pace of frames: 16 every 8.3 ms,
/// as a window showing 16 changing slots would. The runtime frees them
/// between frames, so nothing may be freed on this thread.
pub(super) fn retire_frames(run: &mut Run) {
    const PER_FRAME: usize = 16;
    const FRAME: Duration = Duration::from_micros(8333);
    let (mut snaps, per_snapshot) = snapshots();
    let hub = hub();
    let mut next = Instant::now();
    while !snaps.is_empty() {
        next += FRAME;
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        for _ in 0..PER_FRAME {
            if let Some(snap) = snaps.pop() {
                run.sample(|| hub.retire(snap));
            }
        }
    }
    report(run, &hub, per_snapshot);
    hub.shutdown();
}
