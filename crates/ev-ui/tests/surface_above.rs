//! The row above: a surface fetches every row with the row shown above
//! it, and prepares a row again when that row changes, in the frame that
//! shows the change.

// fixture arithmetic on a few rows
#![allow(clippy::cast_possible_truncation)]

#[path = "surface_support/mod.rs"]
mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use ev_draw::geom::Scale;
use ev_ui::surface::{Change, Surface};

/// Rows nested by `depths`, ids from 1. A row's revision is what it
/// reads of the row above: that row's index and revision, so the list
/// tells when a row has to prepare again.
#[derive(Clone)]
struct Above {
    rows: Arc<Vec<R>>,
}

impl Above {
    fn new(depths: &[u8]) -> Self {
        let rows = depths
            .iter()
            .enumerate()
            .map(|(i, &d)| row(i as u64 + 1, d))
            .collect();
        Self {
            rows: Arc::new(rows),
        }
    }

    /// The same rows with row `at` at a higher revision.
    fn bump(&self, at: usize) -> Self {
        let mut rows = (*self.rows).clone();
        rows[at] = R(Arc::new(TestRow {
            rev: rows[at].rev + 1,
            id: rows[at].id,
            depth: rows[at].depth,
            words: rows[at].words,
        }));
        Self {
            rows: Arc::new(rows),
        }
    }

    fn of(&self, index: usize, above: Option<usize>) -> Option<R> {
        let row = self.rows.get(index)?;
        let read = above.map_or(0, |a| (a as u32 + 1) + 1000 * self.rows[a].rev);
        Some(R(Arc::new(TestRow {
            id: row.id,
            rev: row.rev * 1_000_000 + read,
            depth: row.depth,
            words: row.words,
        })))
    }
}

impl RowList for Above {
    type Row = R;

    const READS_ABOVE: bool = true;

    fn len(&self) -> usize {
        self.rows.len()
    }

    fn get(&self, index: usize) -> Option<R> {
        panic!("the surface fetches rows with the row above, not get({index})");
    }

    fn get_at(&self, index: usize, above: Option<usize>) -> Option<R> {
        self.of(index, above)
    }
}

type AboveSurface = Surface<Above, TextPrepare>;

/// The revision a row of `list` has when `above` is its row above.
fn rev(list: &Above, index: usize, above: Option<usize>) -> u32 {
    list.of(index, above).unwrap().rev
}

fn setup(list: &Above) -> (Rig, ev_ui::surface::Pool, AboveSurface) {
    let rig = Rig::new();
    let pool = rig.inline_pool();
    let mut surface = Surface::new(Arc::clone(&rig.prepare), &pool);
    surface.set_rows(
        list.clone(),
        &[Change {
            old: 0..0,
            new: 0..list.len(),
        }],
    );
    (rig, pool, surface)
}

fn frame(surface: &mut AboveSurface, budget: Duration) {
    surface.layout(VIEW, Scale(2.0), budget);
}

fn settle(surface: &mut AboveSurface, pool: &ev_ui::surface::Pool) {
    for _ in 0..50 {
        frame(surface, Duration::ZERO);
        pool.run_pending(usize::MAX);
        if pool.queued() == 0 {
            frame(surface, Duration::ZERO);
            return;
        }
    }
    panic!("the surface did not settle");
}

/// What it takes for a changed row in view to draw its new chunk: the
/// layout that finds it out of date queues the prepare, the pool runs it,
/// and the next layout installs the result. A row never goes blank
/// meanwhile, so this is the frame that shows the change.
fn show(surface: &mut AboveSurface, pool: &ev_ui::surface::Pool) {
    frame(surface, BIG);
    pool.run_pending(usize::MAX);
    frame(surface, BIG);
}

/// The revision row `id` was last prepared with.
fn last(rig: &Rig, id: u64) -> u32 {
    let log = rig.prepare.log.lock().unwrap();
    log.iter().rev().find(|e| e.0 == id).expect("prepared").1
}

#[test]
fn rows_prepare_with_the_row_shown_above_them() {
    // 1 a, 2 b, 3 c, 4 c, 5 b, 6 a, 7 b: row 2 closed hides rows 3 and 4
    let list = Above::new(&[0, 1, 2, 2, 1, 0, 1]);
    let (rig, pool, mut surface) = setup(&list);
    surface.set_folded(2, true);
    settle(&mut surface, &pool);
    // row 5 is shown under row 2 (index 1); the rows hidden are not
    // prepared; the others follow the row before
    assert_eq!(last(&rig, 5), rev(&list, 4, Some(1)));
    assert_eq!(last(&rig, 1), rev(&list, 0, None));
    assert_eq!(last(&rig, 2), rev(&list, 1, Some(0)));
    assert_eq!(last(&rig, 6), rev(&list, 5, Some(4)));
    assert!(!rig.prepare.prepared().contains(&3));
    assert_eq!(surface.shown_above(4), Some(1));
}

#[test]
fn a_fold_that_toggles_prepares_the_row_after_it_in_the_same_frame() {
    let list = Above::new(&[0, 1, 2, 2, 1, 0, 1]);
    let (rig, pool, mut surface) = setup(&list);
    settle(&mut surface, &pool);
    // open: row 5 follows row 4, the last row of the fold
    assert_eq!(last(&rig, 5), rev(&list, 4, Some(3)));
    // closing prepares row 5 again, under the fold's row, in the frame
    // that shows the fold closed
    surface.set_folded(2, true);
    show(&mut surface, &pool);
    assert_eq!(last(&rig, 5), rev(&list, 4, Some(1)), "closed");
    surface.set_folded(2, false);
    show(&mut surface, &pool);
    assert_eq!(last(&rig, 5), rev(&list, 4, Some(3)), "open again");
}

#[test]
fn an_outer_fold_does_not_change_what_is_above_the_rows_inside_it() {
    // 1 a, 2 b, 3 c, 4 d, 5 c, 6 b: row 3's fold ends at row 5, which is
    // inside row 2's, and row 6 is the first row after both
    let list = Above::new(&[0, 1, 2, 3, 2, 1]);
    let (rig, pool, mut surface) = setup(&list);
    surface.set_folded(3, true);
    settle(&mut surface, &pool);
    let before = rig.prepare.log.lock().unwrap().len();
    // folding the row that holds it hides row 5 and shows it again
    // without a prepare: what is above it stays row 3. Row 6 is shown
    // under row 2 now, and prepares again
    surface.set_folded(2, true);
    settle(&mut surface, &pool);
    surface.set_folded(2, false);
    settle(&mut surface, &pool);
    let log = rig.prepare.log.lock().unwrap();
    let again: Vec<_> = log[before..].iter().map(|e| e.0).collect();
    assert!(again.iter().all(|&id| id == 6), "prepared again: {again:?}");
}

#[test]
fn a_change_to_a_closed_fold_prepares_the_row_after_its_rows_again() {
    // 1 a, 2 b, 3 c, 4 c, 5 b: row 5 is shown under row 2 while it is closed
    let list = Above::new(&[0, 1, 2, 2, 1]);
    let (rig, pool, mut surface) = setup(&list);
    surface.set_folded(2, true);
    settle(&mut surface, &pool);
    let first = last(&rig, 5);
    // row 2 changes; row 5 is neither in the change nor next to it
    let next = list.bump(1);
    surface.set_rows(
        next.clone(),
        &[Change {
            old: 1..2,
            new: 1..2,
        }],
    );
    show(&mut surface, &pool);
    let now = last(&rig, 5);
    assert_ne!(now, first, "the row after the fold prepared again");
    assert_eq!(now, rev(&next, 4, Some(1)));
}
