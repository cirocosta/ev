//! The activity summary on a long session: from scratch, and as it is
//! kept while events arrive.

use std::sync::Arc;
use std::time::Duration;

use ev_gauge::Run;

use crate::summary::summarize;

use super::stream::history;

/// The summary of a session of 100,000 events from scratch: the cost of
/// the first publish of a session that is opened, when the memo is empty.
pub(super) fn cold_100k(run: &mut Run) {
    let (folder, _journal) = history(100_000, "cold");
    let transcript = folder.transcript();
    let now = chrono::DateTime::UNIX_EPOCH.fixed_offset();
    let mut stretches = 0;
    for _ in 0..20 {
        let summary = run.sample(|| summarize(transcript, now));
        stretches = summary.bar.segments.len();
    }
    run.note(
        "segments",
        f64::from(u32::try_from(stretches).unwrap_or(u32::MAX)),
    );
    run.note(
        "turns",
        f64::from(u32::try_from(transcript.turn_count()).unwrap_or(u32::MAX)),
    );
}

/// One more batch of events folded into a session that holds 100,000,
/// with the snapshot that publishes it: the memo keeps the finished
/// turns, so a publish does not pay for the session's length. The note
/// says how many of the snapshots computed a new summary.
pub(super) fn publish_100k(run: &mut Run) {
    let (mut folder, mut journal) = history(100_000, "publish");
    let batches: Vec<Vec<crate::source::Signal>> = (0..300)
        .map(|_| {
            let mut batch = Vec::with_capacity(8);
            journal.step(&mut batch, false);
            batch
        })
        .collect();
    let mut last = folder.snapshot(Duration::ZERO).summary;
    let mut fresh = 0.0;
    for batch in batches {
        let summary = run.sample(|| {
            folder.apply(batch);
            folder.snapshot(Duration::ZERO).summary
        });
        if !Arc::ptr_eq(&summary, &last) {
            fresh += 1.0;
        }
        last = summary;
    }
    run.note("computed", fresh);
}
