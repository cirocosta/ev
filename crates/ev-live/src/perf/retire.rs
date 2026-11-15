//! The hand-off of replaced snapshots: what the UI thread pays when it
//! retires large snapshots faster than the runtime frees them.

use std::sync::Arc;

use ev_gauge::Run;

use crate::firehose::{Firehose, Params};
use crate::hub::{Config, Hub};
use crate::row::Row;
use crate::session::SessionSnap;
use crate::slot::Wakes;
use crate::tree::Tree;

/// A burst of 1,024 snapshots of 2,000 rows each (about 0.4 MB apiece),
/// every one the last reference to its rows, retired back to back. A
/// sample is one `Hub::retire` call on this thread. The case reports
/// where the destructors ran, the most snapshots that waited at once, and
/// the bytes those held; a destructor on this thread shows as a sample
/// of hundreds of microseconds.
pub(super) fn retire_burst(run: &mut Run) {
    const SNAPS: u64 = 1024;
    const ROWS: u64 = 2000;
    let (_, before) = ev_gauge::alloc::thread_counts();
    let mut snaps: Vec<Arc<SessionSnap>> = (0..SNAPS)
        .map(|n| {
            let rows: Tree<Row> = (0..ROWS).map(|r| super::row(n * ROWS + r)).collect();
            Arc::new(SessionSnap {
                rows,
                ..SessionSnap::connecting("s".into())
            })
        })
        .collect();
    let (_, after) = ev_gauge::alloc::thread_counts();
    let per_snapshot = (after - before) / SNAPS;
    let source = Arc::new(Firehose::new(Params {
        sessions: 1,
        summary_changes_per_sec: 0.0,
        ..Params::default()
    }));
    let hub = Hub::new(source, Wakes::new(|| {}), Config::default());
    while let Some(snap) = snaps.pop() {
        run.sample(|| hub.retire(snap));
    }
    #[cfg(feature = "probe")]
    {
        let stats = hub.retire_stats();
        #[allow(clippy::cast_precision_loss)] // counts here stay far below 2^52.
        {
            run.note("freed_on_caller", stats.caller_frees as f64);
            run.note("peak_backlog", stats.peak_backlog as f64);
            run.note(
                "peak_retained_mb",
                (stats.peak_backlog as u64 * per_snapshot) as f64 / 1e6,
            );
        }
    }
    #[cfg(not(feature = "probe"))]
    let _ = per_snapshot;
    hub.shutdown();
}
