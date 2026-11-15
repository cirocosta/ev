//! A row's index from its id costs the same for a short feed and a long
//! one: the picture and theme paths do not walk the rows.

use crate::common;

use common::{Rig, journal};

/// The rows of a feed of `turns` turns and the index-tree nodes that
/// 17 `index_of` calls visit; each hit must answer with the row's position.
fn steps_for(turns: usize) -> (usize, u64) {
    let turn_text: Vec<(String, String)> = (0..turns)
        .map(|n| (format!("question {n}"), format!("answer {n}")))
        .collect();
    let refs: Vec<(&str, &str)> = turn_text
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let mut rig = Rig::with_journal(&journal(&refs));
    rig.settle("every turn is a row", |desk| {
        desk.feed()
            .is_some_and(|f| f.snapshot().rows.len() >= turns * 2)
    });
    let feed = rig.desk().feed().expect("feed");
    let rows = feed.snapshot().rows.len();
    let sample: Vec<usize> = (0..16).map(|k| k * (rows - 1) / 15).collect();
    let ids: Vec<u64> = sample
        .iter()
        .map(|&at| feed.row(at).expect("row").id.0)
        .collect();
    feed.view().surface().reset_index_steps();
    for (id, at) in ids.iter().zip(&sample) {
        assert_eq!(feed.index_of(*id), Some(*at));
    }
    assert_eq!(feed.index_of(1), None);
    (rows, feed.view().surface().index_steps())
}

#[test]
fn finding_a_row_by_id_does_not_grow_with_the_feed() {
    // 17 lookups each: 16 hits and one miss
    for turns in [50, 50_000] {
        let (rows, steps) = steps_for(turns);
        let bound = 17 * 2 * u64::from(rows.ilog2() + 1);
        // a walk would visit about rows / 2 rows per lookup
        assert!(
            steps <= bound,
            "{rows} rows took {steps} steps for 17 lookups, bound {bound}"
        );
    }
}
