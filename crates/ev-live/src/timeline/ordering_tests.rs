//! End-time searches require every row to remain ordered as open spans grow.

use super::layout::{Children, Layout};
use super::*;

fn node(kind: Kind, start: i64, end: i64, depth: u8, open: bool) -> Node {
    Node {
        span: Span {
            kind,
            start,
            end,
            open,
            label: "operation".into(),
            target: None,
            nested: false,
        },
        depth,
        child: None,
    }
}

fn session(nodes: Vec<Node>) -> SessionTimeline {
    let mut turns = Tree::new();
    turns.push(Arc::new(TurnSpans {
        entry: 0,
        finished: true,
        nodes: nodes.into_boxed_slice(),
        busy: Busy::default(),
        bounds: Box::default(),
    }));
    SessionTimeline {
        turns,
        ..Default::default()
    }
}

struct Child<'a>(&'a SessionTimeline);
impl Children for Child<'_> {
    fn get(&self, _: &str, _: &str) -> Option<&SessionTimeline> {
        Some(self.0)
    }
}

fn ordered(snap: &TimelineSnap, now: i64) {
    for row in snap.rows.iter().chain(&snap.processes) {
        let mut end = i64::MIN;
        for span in row {
            assert!(
                span.start >= end,
                "open span overlaps later work: {span:?}, previous end {end}"
            );
            end = span.end_at(now);
        }
    }
}

#[test]
fn an_open_child_keeps_its_row_when_later_parent_work_arrives() {
    let child = session(vec![
        node(Kind::Turn, 5, 10, 0, true),
        node(Kind::Model, 5, 10, 1, true),
    ]);
    let mut call = node(Kind::Subagent, 0, 10, 1, false);
    call.child = Some(("".into(), "child".into()));
    let own = session(vec![
        node(Kind::Turn, 0, 40, 0, false),
        call,
        node(Kind::Tool, 20, 30, 1, false),
        node(Kind::Shell, 21, 25, 2, false),
    ]);
    let snap = Layout::default().build(&own, &Child(&child), true, true);
    ordered(&snap, 100);
}

#[test]
fn an_open_process_keeps_its_row_when_a_later_process_starts() {
    let own = SessionTimeline {
        processes: vec![
            node(Kind::Process, 0, 10, 0, true).span,
            node(Kind::Process, 20, 30, 0, false).span,
        ]
        .into(),
        ..SessionTimeline::default()
    };
    let snap = Layout::default().build(&own, &Child(&SessionTimeline::default()), false, true);
    ordered(&snap, 100);
}

#[test]
fn a_folded_gap_with_a_scale_above_one_is_not_busy_time() {
    let axis = Axis::new(&[(0, 600_000), (661_000, 1_261_000)]);
    assert_eq!(
        axis.busy().collect::<Vec<_>>(),
        [(0, 600_000, 0.0), (661_000, 1_261_000, 672_000.0)]
    );
}
