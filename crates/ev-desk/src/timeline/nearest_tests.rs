use super::*;

fn row(intervals: &[(i64, i64, bool)]) -> Tree<Span> {
    let mut spans = Tree::new();
    for &(start, end, open) in intervals {
        spans.push(Span {
            start,
            end,
            open,
            kind: Kind::Model,
            label: "model".into(),
            target: None,
            nested: false,
        });
    }
    spans
}

#[test]
fn nearest_compares_distances_without_signed_timestamp_overflow() {
    let spans = row(&[
        (i64::MIN, i64::MIN + 10, false),
        (i64::MAX - 10, i64::MAX, false),
    ]);
    for (time, expected) in [(i64::MIN + 12, 0), (i64::MAX - 12, 1), (-1, 0), (0, 1)] {
        assert_eq!(nearest(&spans, time, 0), expected, "at {time}");
    }
}

#[test]
fn nearest_keeps_closed_boundaries_ties_and_the_current_open_extent() {
    let adjacent = row(&[(0, 10, false), (10, 20, false)]);
    assert_eq!(nearest(&adjacent, 10, 0), 0);
    let points = row(&[(0, 0, false), (10, 10, false)]);
    assert_eq!(nearest(&points, 5, 0), 0);
    let open = row(&[(0, 10, false), (20, 21, true)]);
    assert_eq!(nearest(&open, 15, 100), 0);
    assert_eq!(nearest(&open, 90, 100), 1);
}
