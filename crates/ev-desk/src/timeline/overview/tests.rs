use super::*;
use ev_live::{
    Tree,
    timeline::{RowIndex, Span},
};

#[test]
fn indexed_buckets_and_hits_match_tree_searches_at_fractional_and_folded_boundaries() {
    let mut tree = Tree::new();
    for (a, b, kind) in [
        (0, 1, Kind::Model),
        (1, 1, Kind::Approval),
        (2, 3, Kind::Shell),
        (5, 6, Kind::Model),
        (100_001, 100_002, Kind::Tool),
        (100_002, 100_003, Kind::Approval),
    ] {
        tree.push(span(a, b, kind));
    }
    let mut open = span(100_004, 100_005, Kind::Shell);
    open.open = true;
    tree.push(open);
    let axis = Axis::new(&[(0, 6), (100_001, 100_005)]);
    let index = RowIndex::new(&tree, &axis);
    for now in [100_005, 100_050] {
        for range in [
            (1.4, 5.1),
            (0.0, axis.length),
            (5.9, 6.2),
            (6.01, 8.9),
            (8.0, 60.0),
        ] {
            for width in [1.0, 5.7, 896.0, 1168.0] {
                let original: Vec<_> =
                    super::tree_oracle::Buckets::new(&tree, &axis, range, width, now)
                        .map(|b| (b.from.to_bits(), b.to.to_bits(), b.first, b.end, b.kind))
                        .collect();
                let indexed: Vec<_> = Buckets::new(&index, &axis, range, width, now)
                    .map(|b| (b.from.to_bits(), b.to.to_bits(), b.first, b.end, b.kind))
                    .collect();
                assert_eq!(indexed, original, "{now} {range:?} {width}");
                for at in [range.0, range.1, f64::midpoint(range.0, range.1)] {
                    for slack in [0.0, 0.1, 3.0] {
                        let original = super::tree_oracle::hit(&tree, &axis, at, slack, now);
                        assert!(original.predicates < 80);
                        assert_eq!(
                            hit(&index, &axis, at, slack, now).index,
                            original.index,
                            "hit {now} {at} {slack}"
                        );
                    }
                }
            }
        }
    }
    let first = Buckets::new(&index, &axis, (1.4, 5.1), 1000.0, 100_005)
        .next()
        .expect("left crossing");
    assert_eq!(
        first.first, 0,
        "end 1 remains in the initial floor(1.4) search"
    );
    for n in [100, 100_000] {
        let tree = dense(n);
        let end = i64::try_from(n).expect("small") * 2;
        let axis = Axis::new(&[(0, end)]);
        let index = RowIndex::new(&tree, &axis);
        #[allow(clippy::cast_precision_loss)]
        let range = (1.4, end as f64);
        let old: Vec<_> = super::tree_oracle::Buckets::new(&tree, &axis, range, 896.0, end)
            .map(|b| (b.from.to_bits(), b.to.to_bits(), b.first, b.end, b.kind))
            .collect();
        let new: Vec<_> = Buckets::new(&index, &axis, range, 896.0, end)
            .map(|b| (b.from.to_bits(), b.to.to_bits(), b.first, b.end, b.kind))
            .collect();
        assert_eq!(new, old);
    }
}

fn span(start: i64, end: i64, kind: Kind) -> Span {
    Span {
        start,
        end,
        kind,
        open: false,
        label: "operation".into(),
        target: None,
        nested: false,
    }
}

fn dense(n: usize) -> Tree<Span> {
    let mut tree = Tree::new();
    for i in 0..n {
        let start = i64::try_from(i).expect("small") * 2;
        tree.push(span(
            start,
            start + 1,
            if i % 2 == 0 {
                Kind::Approval
            } else {
                Kind::Shell
            },
        ));
    }
    tree
}

#[test]
fn full_overviews_of_one_hundred_and_one_hundred_thousand_spans_are_screen_bounded() {
    for n in [100, 100_000] {
        let tree = dense(n);
        let end = i64::try_from(n).expect("small") * 2;
        let axis = Axis::new(&[(0, end)]);
        #[allow(clippy::cast_precision_loss)]
        let length = end as f64;
        let index = RowIndex::new(&tree, &axis);
        let mut buckets = Buckets::new(&index, &axis, (0.0, length), 1000.0, end);
        let shown: Vec<_> = buckets.by_ref().collect();
        assert!(
            shown.len() <= 1400,
            "{n} spans made {} buckets",
            shown.len()
        );
        assert_eq!(
            shown
                .iter()
                .map(|bucket| bucket.end - bucket.first)
                .sum::<usize>(),
            n
        );
        assert!(buckets.visits <= 2 * shown.len() + 1);
        assert!(buckets.predicates <= 50 * (shown.len() + 1));
        assert!(
            shown
                .iter()
                .all(|bucket| bucket.end - bucket.first == 1 || bucket.kind.is_none())
        );
        if n == 100_000 {
            for bucket in shown {
                assert!((bucket.to - bucket.from) * 1000.0 / length <= f64::from(NARROW) + 1e-8);
                assert!(
                    bucket.to <= length,
                    "a merged run expanded beyond its source"
                );
            }
        }
    }
}

#[test]
fn a_crossing_span_is_included_and_wide_spans_are_emitted_once() {
    let mut tree = Tree::new();
    tree.push(span(0, 20, Kind::Shell));
    tree.push(span(21, 21, Kind::Approval));
    tree.push(span(22, 50, Kind::Model));
    let axis = Axis::new(&[(0, 50)]);
    let index = RowIndex::new(&tree, &axis);
    let shown: Vec<_> = Buckets::new(&index, &axis, (10.0, 30.0), 20.0, 50).collect();
    assert_eq!(shown.len(), 3);
    assert_eq!((shown[0].from, shown[0].to), (0.0, 20.0));
    assert_eq!((shown[2].first, shown[2].end), (2, 3));
    assert_eq!((shown[2].from, shown[2].to), (22.0, 50.0));
}

#[test]
fn a_large_idle_break_stays_between_buckets() {
    let mut tree = Tree::new();
    tree.push(span(0, 1, Kind::Model));
    tree.push(span(100_001, 100_002, Kind::Shell));
    let axis = Axis::new(&[(0, 1), (100_001, 100_002)]);
    let index = RowIndex::new(&tree, &axis);
    let shown: Vec<_> = Buckets::new(&index, &axis, (0.0, axis.length), 1000.0, 100_002).collect();
    assert_eq!(shown.len(), 2);
    assert!(shown[1].from > shown[0].to);
}

#[test]
fn equal_timestamps_and_running_extents_keep_precise_bounded_hits() {
    let mut tree = Tree::new();
    for _ in 0..100_000 {
        tree.push(span(0, 0, Kind::Model));
    }
    let mut open = span(0, 10, Kind::Shell);
    open.open = true;
    tree.push(open);
    let axis = Axis::new(&[(0, 10)]);
    let index = RowIndex::new(&tree, &axis);
    let boundary = hit(&index, &axis, 0.0, 0.1, 200);
    assert_eq!(boundary.index, Some(0));
    assert!(boundary.predicates < 80);
    assert_eq!(hit(&index, &axis, 0.1, 0.1, 200).index, Some(100_000));
    assert_eq!(hit(&index, &axis, 150.0, 0.1, 200).index, Some(100_000));
    assert_eq!(hit(&index, &axis, 210.0, 0.1, 200).index, None);
    let index = RowIndex::new(&tree, &axis);
    let shown: Vec<_> = Buckets::new(&index, &axis, (0.0, 200.0), 1000.0, 200).collect();
    assert_eq!(shown.len(), 2);
    assert_eq!(shown[1].to, 200.0);
}

#[test]
fn a_tiny_operation_keeps_its_source_identity_inside_a_neutral_summary() {
    let tree = dense(100_000);
    let axis = Axis::new(&[(0, 200_000)]);
    let selected = 50_001;
    let source = tree.get(selected).expect("span");
    #[allow(clippy::cast_precision_loss)]
    let at = source.start as f64 + 0.5;
    let index = RowIndex::new(&tree, &axis);
    let picked = hit(&index, &axis, at, 600.0, 200_000);
    assert_eq!(picked.index, Some(selected));
    assert!(picked.predicates < 80);
    let bucket = Buckets::new(&index, &axis, (0.0, 200_000.0), 1000.0, 200_000)
        .find(|bucket| bucket.first <= selected && selected < bucket.end)
        .expect("summary");
    assert!(bucket.kind.is_none());
    assert_eq!(
        tree.get(picked.index.expect("picked"))
            .expect("source")
            .start,
        source.start
    );
}

#[test]
fn break_traversal_is_bounded_at_full_scale_and_starts_at_the_zoomed_range() {
    let gaps: Vec<_> = (0..100_000)
        .map(|i| Break {
            start: f64::from(i) * 2.0,
            end: f64::from(i) * 2.0 + 0.5,
            idle: 61_000,
        })
        .collect();
    let mut overview = Breaks::new(&gaps, (0.0, 200_000.0), 1000.0);
    let count = overview.by_ref().count();
    assert!(count < 1400);
    assert!(overview.predicates < 50 * (count + 1));
    let mut zoom = Breaks::new(&gaps, (100_000.0, 100_100.0), 1000.0);
    let shown: Vec<_> = zoom.by_ref().collect();
    assert_eq!(shown.len(), 51);
    assert_eq!(shown[0].start, 100_000.0);
    assert!(zoom.predicates < 30);
}

#[test]
fn forward_bucket_ends_match_full_partition_with_bounded_work() {
    for n in [
        0usize, 1, 2, 3, 4, 7, 8, 9, 63, 64, 65, 127, 128, 129, 1024, 100_000,
    ] {
        let row: Vec<_> = (0..n)
            .map(|i| Endpoint {
                start: i64::try_from(i / 3).unwrap(),
                end: i64::try_from(i / 3).unwrap(),
                from: 0.0,
                to: 0.0,
                kind: Kind::Model,
                open: i + 1 == n,
            })
            .collect();
        let last = i64::try_from(n / 3).unwrap();
        for at in [0, n / 2, n.saturating_sub(1), n] {
            let rest = &row[at..];
            for now in [last - 1, last + 10] {
                for limit in [-1, 0, 1, last / 2, last - 1, last, last + 1, now, now + 1] {
                    #[cfg(feature = "probe")]
                    let mut predicates = 0;
                    let found = gallop_end(
                        rest,
                        now,
                        limit,
                        #[cfg(feature = "probe")]
                        &mut predicates,
                    );
                    assert_eq!(
                        found,
                        rest.partition_point(|span| span.end_at(now) <= limit)
                    );
                    #[cfg(feature = "probe")]
                    assert!(
                        predicates <= 2 * (usize::BITS - rest.len().leading_zeros()) as usize + 1,
                        "{n} {at} {now} {limit}"
                    );
                }
            }
        }
    }
}
