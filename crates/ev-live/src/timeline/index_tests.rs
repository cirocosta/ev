use super::layout::{Children, Layout};
use super::*;

struct NoChildren;
impl Children for NoChildren {
    fn get(&self, _: &str, _: &str) -> Option<&SessionTimeline> {
        None
    }
}

fn span(start: i64, end: i64, kind: Kind, open: bool) -> Span {
    Span {
        start,
        end,
        kind,
        open,
        label: "operation".into(),
        target: None,
        nested: false,
    }
}

fn session(spans: Vec<Span>, bounds: &[(i64, i64)]) -> SessionTimeline {
    SessionTimeline {
        turns: [Arc::new(TurnSpans {
            entry: 0,
            finished: true,
            nodes: spans
                .into_iter()
                .map(|span| Node {
                    span,
                    depth: 0,
                    child: None,
                    graph: graph::GraphMeta::Span,
                })
                .collect(),
            bounds: bounds.into(),
            busy: Busy::default(),
        })]
        .into_iter()
        .collect(),
        ..Default::default()
    }
}

fn aligned(snap: &TimelineSnap) {
    assert_eq!(snap.endpoints.len(), snap.row_count());
    for (r, endpoints) in snap.endpoints.iter().enumerate() {
        let row = snap.row(r).expect("source row");
        assert_eq!(endpoints.len(), row.len());
        for (index, point) in endpoints.iter().enumerate() {
            let span = row.get(index).expect("source span");
            let mut hint = 0;
            assert_eq!(
                (point.start, point.end, point.open, point.kind),
                (span.start, span.end, span.open, span.kind)
            );
            assert_eq!(point.from, snap.axis.at(span.start, &mut hint));
            assert_eq!(point.to, snap.axis.at(span.end, &mut hint).max(point.from));
        }
    }
}

#[test]
fn unchanged_rows_reuse_their_contiguous_endpoints() {
    let own = session(vec![span(0, 10, Kind::Model, false)], &[(0, 10)]);
    let mut layout = Layout::default();
    let first = layout.build(&own, &NoChildren, false, true, None);
    aligned(&first);
    let next = layout.build(&own, &NoChildren, false, true, Some(&first));
    aligned(&next);
    assert!(Arc::ptr_eq(&first.endpoints[0], &next.endpoints[0]));
    assert_eq!(next.index_build.rebuilt_spans, 0);
    assert_eq!(next.index_build.reused_arrays, 1);
}

#[test]
fn same_length_source_replacement_rebuilds_the_changed_row() {
    let own = session(vec![span(0, 10, Kind::Model, false)], &[(0, 10)]);
    let mut layout = Layout::default();
    let first = layout.build(&own, &NoChildren, false, true, None);
    aligned(&first);
    let changed = session(vec![span(0, 10, Kind::Approval, false)], &[(0, 10)]);
    let next = layout.build(&changed, &NoChildren, false, true, Some(&first));
    aligned(&next);
    assert!(!Arc::ptr_eq(&first.endpoints[0], &next.endpoints[0]));
    assert_eq!(next.endpoints[0][0].kind, Kind::Approval);
}

#[test]
fn axis_only_changes_invalidate_and_row_changes_keep_source_alignment() {
    let spans = vec![
        span(0, 10, Kind::Model, false),
        span(100_000, 100_010, Kind::Shell, false),
    ];
    let own = session(spans.clone(), &[(0, 10), (100_000, 100_010)]);
    let mut layout = Layout::default();
    let first = layout.build(&own, &NoChildren, false, true, None);
    aligned(&first);
    let changed = session(spans, &[(0, 20), (100_000, 100_010)]);
    let next = layout.build(&changed, &NoChildren, false, true, Some(&first));
    aligned(&next);
    assert_ne!(first.axis, next.axis);
    assert!(!Arc::ptr_eq(&first.endpoints[0], &next.endpoints[0]));
    assert_ne!(first.endpoints[0][1].from, next.endpoints[0][1].from);
    let extra = session(
        vec![
            span(0, 20, Kind::Turn, false),
            span(1, 10, Kind::Shell, false),
        ],
        &[(0, 20)],
    );
    let rows = layout.build(&extra, &NoChildren, false, true, Some(&next));
    aligned(&rows);
    assert_eq!(rows.endpoints.len(), 2);
    let fewer = layout.build(&own, &NoChildren, false, true, Some(&rows));
    aligned(&fewer);
    assert_eq!(fewer.endpoints.len(), 1);
}

#[test]
fn final_open_endpoints_extend_in_both_lanes_without_mutating_shared_arrays() {
    let mut nested = span(0, 10, Kind::Shell, true);
    nested.nested = true;
    let mut own = session(vec![nested], &[(0, 10)]);
    own.processes = vec![span(0, 10, Kind::Process, true)].into();
    let snap = Layout::default().build(&own, &NoChildren, false, true, None);
    aligned(&snap);
    for row in &snap.endpoints {
        assert_eq!(row.len(), 1);
        let before = row[0];
        assert_eq!(before.end_at(200), 200);
        assert_eq!(before.axis_end(&snap.axis, 200), 200.0);
        assert_eq!(row[0], before);
    }
}
