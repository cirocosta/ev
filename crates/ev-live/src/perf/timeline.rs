//! Timeline: the first walk a watch makes of a long session's spans, a
//! publish while they are watched, and the layout the watch makes of
//! them, from scratch and again after one more batch.

use std::time::Duration;

use ev_gauge::Run;

use crate::firehose::journal::Journal;
use crate::session::Folder;
use crate::source::Signal;
use crate::timeline::SessionTimeline;
use crate::timeline::layout::{Children, Layout};

/// A session of `events` events with tool calls and turns as a real one
/// has them (the firehose's rich journal), folded.
fn history(events: u64, id: &str) -> (Folder, Journal) {
    let mut journal = Journal::new(7, id, "/work").rich(true);
    let mut folder = Folder::new(id.into());
    folder.apply(vec![Signal::Connected]);
    let mut batch = Vec::with_capacity(1100);
    while journal.seq() < events {
        journal.step(&mut batch, false);
        if batch.len() >= 1024 {
            folder.apply(std::mem::take(&mut batch));
        }
    }
    folder.apply(batch);
    drop(folder.snapshot(Duration::ZERO));
    (folder, journal)
}

struct NoChildren;

impl Children for NoChildren {
    fn get(&self, _: &str, _: &str) -> Option<&SessionTimeline> {
        None
    }
}

fn count(n: usize) -> f64 {
    f64::from(u32::try_from(n).unwrap_or(u32::MAX))
}

/// The one-time walk a first watch makes on a session of 100,000
/// events: the snapshot that holds every span.
pub(super) fn watch_100k(run: &mut Run) {
    let (mut folder, _journal) = history(100_000, "timeline");
    let mut spans = 0;
    for _ in 0..10 {
        folder.watch_timeline(false);
        folder.snapshot(Duration::ZERO);
        let snap = run.sample(|| {
            folder.watch_timeline(true);
            folder.snapshot(Duration::ZERO)
        });
        spans = snap.timeline.turns.iter().map(|t| t.nodes.len()).sum();
    }
    run.note("spans", count(spans));
}

/// One more batch folded into a watched session of 100,000 events, with
/// the snapshot that publishes it: the walk covers what the batch
/// touched, not the session.
pub(super) fn publish_watched_100k(run: &mut Run) {
    let (mut folder, mut journal) = history(100_000, "publish-timeline");
    folder.watch_timeline(true);
    drop(folder.snapshot(Duration::ZERO));
    let batches: Vec<Vec<Signal>> = (0..300)
        .map(|_| {
            let mut batch = Vec::with_capacity(8);
            journal.step(&mut batch, false);
            batch
        })
        .collect();
    for batch in batches {
        drop(run.sample(|| {
            folder.apply(batch);
            folder.snapshot(Duration::ZERO).timeline
        }));
    }
}

/// The rows of a session of 100,000 events laid out from scratch: what a
/// watch does once, and again when "Subagent details" turn.
pub(super) fn layout_100k(run: &mut Run) {
    let (mut folder, _journal) = history(100_000, "layout-timeline");
    folder.watch_timeline(true);
    let spans = folder.snapshot(Duration::ZERO).timeline;
    let mut placed = 0;
    for _ in 0..10 {
        let snap = run.sample(|| Layout::default().build(&spans, &NoChildren, false, true));
        placed = snap.spans;
    }
    run.note("spans", count(placed));
}

/// One more batch laid out by a watch that laid the session out before:
/// the leading finished turns keep their places.
pub(super) fn relayout_100k(run: &mut Run) {
    let (mut folder, mut journal) = history(100_000, "relayout-timeline");
    folder.watch_timeline(true);
    let mut layout = Layout::default();
    let first = folder.snapshot(Duration::ZERO).timeline;
    drop(layout.build(&first, &NoChildren, false, true));
    for _ in 0..300 {
        let mut batch = Vec::with_capacity(8);
        journal.step(&mut batch, false);
        folder.apply(batch);
        let spans = folder.snapshot(Duration::ZERO).timeline;
        drop(run.sample(|| layout.build(&spans, &NoChildren, false, true)));
    }
}

/// The children a watch with "Subagent details" on follows, found again
/// at a publish of a session of 100,000 events whose spans did not
/// change (a streamed delta, a status): what each such publish costs.
pub(super) fn child_keys_100k(run: &mut Run) {
    let (mut folder, _journal) = history(100_000, "kids-timeline");
    folder.watch_timeline(true);
    let spans = folder.snapshot(Duration::ZERO).timeline;
    let root = crate::directory::SessionKey::new("m", "kids-timeline");
    let mut kids = crate::timeline::watch::ChildKeys::default();
    let mut found = 0;
    for _ in 0..300 {
        found = run.sample(|| kids.of(&spans, &root).len());
    }
    run.note("children", count(found));
}
