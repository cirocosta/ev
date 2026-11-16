//! Timeline: the first walk a watch makes of a long session's spans, a
//! publish while they are watched, and the layout the watch makes of
//! them, from scratch and again after one more batch.

use std::time::Duration;

use ev_gauge::Run;

use crate::Tree;
use crate::firehose::journal::Journal;
use crate::session::Folder;
use crate::source::Signal;
use crate::timeline::layout::{Children, Layout};
use crate::timeline::{Busy, Endpoint, Kind, Node, SessionTimeline, Span, TimelineSnap, TurnSpans};
use std::sync::Arc;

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
        let snap = run.sample(|| Layout::default().build(&spans, &NoChildren, false, true, None));
        placed = snap.spans;
        index_notes(run, &snap);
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
    drop(layout.build(&first, &NoChildren, false, true, None));
    for _ in 0..300 {
        let mut batch = Vec::with_capacity(8);
        journal.step(&mut batch, false);
        folder.apply(batch);
        let spans = folder.snapshot(Duration::ZERO).timeline;
        let snap = run.sample(|| layout.build(&spans, &NoChildren, false, true, None));
        index_notes(run, &snap);
    }
}

/// The children a watch with "Subagent details" on follows, found again
/// at a publish of a session of 100,000 events whose spans did not
/// change (a streamed delta, a status). Measures `ChildKeys::of` only;
/// follow reconciliation and the rest of `Task::sync` are outside it.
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

fn index_notes(run: &mut Run, snap: &TimelineSnap) {
    let memory = snap.index_probe.memory();
    run.note("endpoint_bytes", count(std::mem::size_of::<Endpoint>()));
    run.note(
        "index_entries",
        count(snap.endpoints.iter().map(|row| row.len()).sum()),
    );
    run.note("index_handle_capacity", count(snap.endpoints.capacity()));
    run.note(
        "index_handle_bytes",
        count(snap.endpoints.capacity() * std::mem::size_of::<Arc<crate::timeline::RowIndex>>()),
    );
    run.note(
        "index_bytes",
        count(snap.endpoints.iter().map(|row| row.bytes()).sum()),
    );
    run.note("index_rebuilt_spans", count(snap.index_build.rebuilt_spans));
    run.note(
        "index_rebuilt_arrays",
        count(snap.index_build.rebuilt_arrays),
    );
    run.note("index_reused_arrays", count(snap.index_build.reused_arrays));
    run.note("index_live_arrays", count(memory.arrays));
    run.note("index_live_bytes", count(memory.bytes));
    run.note("index_peak_arrays", count(memory.peak_arrays));
    run.note("index_peak_bytes", count(memory.peak_bytes));
}

/// Fixed finished prefix, a folded idle gap, and an advancing open tail.
/// Each new layout borrows its predecessor as a real watch does.
pub(super) fn active_tail_100k(run: &mut Run) {
    fn turn(start: i64, end: i64, finished: bool, many: bool) -> Arc<TurnSpans> {
        let operation = |start, end, kind, depth| Node {
            span: Span {
                start,
                end,
                kind,
                open: !finished,
                label: "operation".into(),
                target: None,
                nested: false,
            },
            depth,
            child: None,
        };
        let mut nodes = vec![operation(start, end, Kind::Turn, 0)];
        for i in 0..if many { 9 } else { 1 } {
            nodes.push(operation(
                start + i * 10,
                if finished { start + (i + 1) * 10 } else { end },
                Kind::Model,
                1,
            ));
        }
        Arc::new(TurnSpans {
            entry: 0,
            finished,
            nodes: nodes.into_boxed_slice(),
            bounds: vec![(start, end)].into(),
            busy: Busy::default(),
        })
    }
    let prefix: Tree<_> = (0..10_000)
        .map(|n| turn(n * 1000, n * 1000 + 100, true, true))
        .collect();
    let mut own = SessionTimeline {
        turns: prefix,
        running: true,
        ..Default::default()
    };
    let tail = 10_100_000;
    own.turns.push(turn(tail, tail + 1000, false, false));
    let mut layout = Layout::default();
    let mut previous = layout.build(&own, &NoChildren, false, true, None);
    previous.index_probe.reset_peak();
    for n in 1..=120 {
        own.turns.truncate(10_000);
        own.turns
            .push(turn(tail, tail + 1000 + n * 10, false, false));
        let next = run.sample(|| layout.build(&own, &NoChildren, false, true, Some(&previous)));
        index_notes(run, &next);
        previous = next;
    }
    run.note("spans", count(previous.spans));
}
