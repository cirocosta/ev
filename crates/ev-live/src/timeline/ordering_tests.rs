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
        graph: graph::GraphMeta::Span,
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
    let snap = Layout::default().build(&own, &Child(&child), true, true, None);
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
    let snap =
        Layout::default().build(&own, &Child(&SessionTimeline::default()), false, true, None);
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

#[test]
fn fractional_axis_positions_round_down_for_inclusive_end_searches() {
    let axis = Axis::new(&[(0, 600_000), (661_000, 1_261_000)]);
    for position in [0.1, 42.8, 600_000.2, 635_123.7, 672_000.4, 1_272_000.5] {
        let time = axis.time_before(position);
        let mut hint = 0;
        assert!(axis.at(time, &mut hint) <= position + 1e-6);
        assert!(axis.at(time + 1, &mut hint) > position - 1e-6);
    }
}

#[test]
fn a_busy_piece_lookup_skips_many_folded_gaps_and_extends_only_the_last_piece() {
    let busy: Vec<_> = (0..100_000)
        .map(|n| (i64::from(n) * 100_000, i64::from(n) * 100_000 + 10_000))
        .collect();
    let axis = Axis::new(&busy);
    Axis::reset_lookup_comparisons();
    let mut hint = 0;
    let at = axis.at(7_500_050_000, &mut hint);
    let next = axis
        .busy_at_or_after(at, 9_999_910_000)
        .expect("next busy piece");
    assert_eq!((next.0, next.1), (7_500_100_000, 7_500_110_000));
    assert!(Axis::lookup_comparisons() < 80);
    let last = axis
        .busy_at_or_after(axis.length + 1.0, 10_000_000_000)
        .expect("open last piece");
    assert_eq!(last.1, 10_000_000_000);
    assert!(
        axis.busy_at_or_after(axis.length + 100_000.0, 9_999_910_000)
            .is_none()
    );
}
