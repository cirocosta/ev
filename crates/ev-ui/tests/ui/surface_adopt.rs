//! Rows built away from the UI thread: a surface filled with a new list
//! (`Surface::fill`, what a worker runs) and swapped in (`Surface::adopt`)
//! ends where `set_rows` with the same changes ends, keeps the anchor,
//! and keeps the chunks of the rows near the view.

use crate::surface_support as common;

use std::sync::Arc;

use common::*;
use ev_ui::surface::{Anchor, Change};

const ANCHOR: u64 = 60;
const OFFSET: f32 = 50.0;

/// Rows `1..=n` in turns of a call (depth 0) with four results under it
/// (depth 1): every fifth row can fold.
fn nested(n: u64) -> Vec<R> {
    (1..=n).map(|id| row(id, u8::from(id % 5 != 1))).collect()
}

/// A surface over `list` with the calls `folded` closed, anchored at row
/// 60, laid out and prepared.
fn shown(
    rig: &mut Rig,
    pool: &ev_ui::surface::Pool,
    list: &TestList,
    folded: &[u64],
) -> TestSurface {
    let mut surface = rig.surface(pool);
    surface.set_rows(list.clone(), &everything(list));
    for &id in folded {
        surface.set_folded(id, true);
    }
    surface.scroll_to(Anchor::Row {
        id: ANCHOR,
        offset: OFFSET,
    });
    settle(rig, &mut surface, pool, VIEW);
    surface
}

/// The newer list: rows inserted above the anchor, a turn appended under
/// a call near the end, and many rows at the end.
fn newer(list: &TestList) -> (TestList, Vec<Change>) {
    let mut rows = (*list.0).clone();
    let above: Vec<R> = (1000..1010).map(|id| row(id, 1)).collect();
    rows.splice(12..12, above);
    let tail: Vec<R> = (2000..2600)
        .map(|id| row(id, u8::from(id % 5 != 0)))
        .collect();
    let at = rows.len();
    rows.extend(tail);
    let changes = vec![
        Change {
            old: 12..12,
            new: 12..22,
        },
        Change {
            old: list.len()..list.len(),
            new: at..rows.len(),
        },
    ];
    (TestList(Arc::new(rows)), changes)
}

/// What the reader can tell of a surface: where every row is, and what
/// row shows above it.
fn picture(surface: &TestSurface, list: &TestList) -> Vec<(u64, Option<usize>, i64)> {
    (0..list.len())
        .map(|at| {
            let id = list.0[at].id;
            assert_eq!(surface.row_index(id), Some(at), "row {id} is at {at}");
            #[allow(clippy::cast_possible_truncation)] // pixels
            let top = (surface.row_top(id).unwrap_or(f32::NAN) * 4.0).round() as i64;
            (id, surface.shown_above(at), top)
        })
        .collect()
}

/// The ids of the rows the reader folded and of the new calls that start
/// closed.
fn folds(list: &TestList) -> Vec<u64> {
    list.0
        .iter()
        .filter(|r| r.depth == 0 && r.id % 3 == 0)
        .map(|r| r.id)
        .collect()
}

#[test]
fn adopted_rows_end_where_set_rows_ends() {
    let mut rig = Rig::new();
    let pool = rig.inline_pool();
    let list = TestList(Arc::new(nested(150)));
    let folded = folds(&list);
    let mut inline = shown(&mut rig, &pool, &list, &folded);
    let mut swapped = shown(&mut rig, &pool, &list, &folded);
    let (next, changes) = newer(&list);
    let next_folded = folds(&next);

    inline.set_rows(next.clone(), &changes);
    for &id in &next_folded {
        inline.set_folded(id, true);
    }
    let mut built = rig.surface(&pool);
    built.fill(
        next.clone(),
        next_folded.iter().copied(),
        swapped.estimate_width(),
    );
    swapped.adopt(&mut built, &changes);
    drop(built);

    assert_eq!(swapped.len(), next.len());
    assert_eq!(swapped.anchor(), inline.anchor());
    assert_eq!(picture(&swapped, &next), picture(&inline, &next));
    // and after both lay out and prepare again
    settle(&mut rig, &mut inline, &pool, VIEW);
    settle(&mut rig, &mut swapped, &pool, VIEW);
    assert_eq!(picture(&swapped, &next), picture(&inline, &next));
}

#[test]
fn the_anchor_and_the_chunks_in_view_survive_an_adoption() {
    let mut rig = Rig::new();
    let pool = rig.inline_pool();
    let list = TestList(Arc::new(nested(150)));
    let mut surface = shown(&mut rig, &pool, &list, &[]);
    let top = surface.row_top(ANCHOR).expect("the anchor row");
    let (next, changes) = newer(&list);
    let mut built = rig.surface(&pool);
    built.fill(next, std::iter::empty(), surface.estimate_width());
    surface.adopt(&mut built, &changes);
    assert_eq!(surface.row_top(ANCHOR), Some(top), "the anchor holds");
    // the rows in view draw their chunks at once: nothing is a
    // placeholder and nothing prepares on this thread
    let layout = rig.frame(&mut surface, VIEW, std::time::Duration::ZERO);
    assert_eq!(layout.placeholders, 0);
    assert_eq!(surface.stats().prepares_inline, 0);
    assert!(surface.stats().chunks_retained > 0);
    assert_eq!(surface.row_top(ANCHOR), Some(top), "the anchor holds");
    // the old rows left with the built surface; what it held is freed
    // when it drops, on whatever thread drops it
    drop(built);
}

#[test]
fn an_adoption_carries_no_more_than_the_window_around_the_view() {
    let mut rig = Rig::new();
    let pool = rig.inline_pool();
    // 3,000 rows, every one prepared: more than the retention window
    let list = rows(3000);
    let mut surface = rig.surface(&pool);
    surface.set_rows(list.clone(), &everything(&list));
    surface.set_reach(3.0, 3.0, 1000.0);
    for id in (1..=3000).step_by(10) {
        surface.scroll_to(Anchor::Row { id, offset: 0.0 });
        settle(&mut rig, &mut surface, &pool, VIEW);
    }
    surface.set_reach(3.0, 3.0, 10.0);
    surface.scroll_to(Anchor::Row {
        id: 1500,
        offset: 0.0,
    });
    settle(&mut rig, &mut surface, &pool, VIEW);
    let held = surface.stats().chunks_retained;
    let (next, changes) = insert(&list, 3000, (5000..5100).map(|id| row(id, 0)).collect());
    let mut built = rig.surface(&pool);
    built.fill(next, std::iter::empty(), surface.estimate_width());
    surface.adopt(&mut built, &changes);
    let carried = surface.stats().chunks_retained;
    // 21 views of 600 px over rows of about 30 px: a few hundred rows
    assert!(carried > 0 && carried < 800, "carried {carried} of {held}");
    assert!(held > carried, "held {held}, carried {carried}");
}
