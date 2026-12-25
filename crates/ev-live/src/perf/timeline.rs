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
    for n in 0..10 {
        folder.watch_timeline(false);
        folder.snapshot(Duration::ZERO);
        let snap = run.sample(|| {
            folder.watch_timeline(true);
            folder.snapshot(Duration::ZERO)
        });
        spans = snap.timeline.turns.iter().map(|t| t.nodes.len()).sum();
        if n == 9 {
            metadata_notes(run, &snap.timeline);
        }
    }
    run.note("spans", count(spans));
    run.note("node_bytes", count(std::mem::size_of::<Node>()));
}

/// Watched timing derivation only: a fixed rich history and one open
/// shell invocation after a long idle gap. The finished prefix stays shared.
pub(super) fn derive_active_tail_100k(run: &mut Run) {
    let (folder, journal) = history(100_000, "derive-tail");
    let mut transcript = folder.transcript().clone();
    let at = chrono::DateTime::parse_from_rfc3339("2099-01-01T00:00:00Z").unwrap();
    let previous = transcript.turns().last().expect("history turn").id.clone();
    for (offset, kind, payload) in [
        (
            0,
            "turn.end",
            serde_json::json!({"id": previous, "reason": "done"}),
        ),
        (1, "turn.start", serde_json::json!({"id": "active-tail"})),
        (
            2,
            "message",
            serde_json::json!({"role": "user", "text": "active tail"}),
        ),
        (
            3,
            "message",
            serde_json::json!({"role": "assistant", "tool_calls": [{
                "id": "tail", "name": "shell", "arguments": {"command": "cargo test", "action": "run"}
            }]}),
        ),
    ] {
        let mut value = serde_json::json!({"seq": journal.seq() + offset + 1, "time": at,
            "type": kind});
        value[kind.replace('.', "_")] = payload;
        transcript.fold_owned(Box::new(serde_json::from_value(value).unwrap()));
    }
    let mut log = crate::timeline::TimelineLog::default();
    log.watch(true);
    let first = log.current(&transcript, at);
    let entry = transcript.entries.len() - 1;
    let prefix = Arc::clone(first.turns.get(0).expect("prefix"));
    for n in 1..=120 {
        log.touched(entry);
        let next =
            run.sample(|| log.current(&transcript, at + chrono::Duration::milliseconds(n * 10)));
        assert!(Arc::ptr_eq(&prefix, next.turns.get(0).expect("prefix")));
        run.note(
            "rebuilt_nodes",
            count(next.turns.get(next.turns.len() - 1).unwrap().nodes.len()),
        );
    }
    metadata_notes(run, &first);
    run.note(
        "prefix_nodes",
        count(
            first
                .turns
                .iter()
                .map(|turn| turn.nodes.len())
                .sum::<usize>()
                - 2,
        ),
    );
    run.note("node_bytes", count(std::mem::size_of::<Node>()));
}

fn metadata_notes(run: &mut Run, timeline: &SessionTimeline) {
    let mut labels = rustc_hash::FxHashMap::default();
    let mut nodes = 0;
    for turn in &timeline.turns {
        nodes += turn.nodes.len();
        for node in &turn.nodes {
            if let Some(label) = node.graph.operation() {
                labels
                    .entry(Arc::as_ptr(label).cast::<u8>())
                    .or_insert(label.len());
            }
        }
    }
    run.note(
        "node_array_bytes",
        count(nodes * std::mem::size_of::<Node>()),
    );
    run.note(
        "graph_meta_inline_bytes",
        count(nodes * std::mem::size_of::<crate::timeline::graph::GraphMeta>()),
    );
    run.note("graph_label_arrays", count(labels.len()));
    run.note(
        "graph_label_bytes",
        count(
            labels
                .values()
                .map(|len| {
                    (2 * std::mem::size_of::<usize>() + len)
                        .next_multiple_of(std::mem::align_of::<usize>())
                })
                .sum(),
        ),
    );
}

/// New Graph-only work, with no pre-metadata comparator: derive aggregate
/// frames from watched timing nodes. Returned-frame destruction is outside
/// the sample; builder maps, clipping, union and stable sorting are inside.
pub(super) fn aggregate_100k<const HOT_PATHS: bool>(run: &mut Run) {
    let (mut folder, _journal) = history(100_000, "graph-timeline");
    folder.watch_timeline(true);
    let timeline = folder.snapshot(Duration::ZERO).timeline;
    let key = crate::SessionKey::new("m", "graph-timeline");
    for _ in 0..30 {
        let graph = run.sample(|| {
            if HOT_PATHS {
                crate::timeline::graph::aggregate_hot_paths(&key, &timeline)
            } else {
                crate::timeline::graph::aggregate(&key, &timeline, &[], None, timeline.at)
            }
        });
        run.note(
            "aggregate_ms",
            count(usize::try_from(graph.aggregate_ms).unwrap_or(usize::MAX)),
        );
        run.note(
            "spans",
            count(timeline.turns.iter().map(|t| t.nodes.len()).sum()),
        );
    }
    metadata_notes(run, &timeline);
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
            graph: crate::timeline::graph::GraphMeta::Span,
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
