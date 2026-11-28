//! Matched arrival stages before layout or paint. Count work on an extra,
//! unscored arrival so the observer does not change the timed loop.

use super::{context, file, patch, patch_rows};
use crate::review::{Received, Review, StackPatches, body::PreparedCommit};
use ev_gauge::{Case, Run};
use ev_host::Time;
use ev_protocol::git_review::{Commit, File};
use ev_ui::Context;
use std::{hint::black_box, sync::Arc};

const SAMPLES: usize = 41;
const ROUTE: u8 = 0;
const ADOPT: u8 = 1;
const TOTAL: u8 = 2;

macro_rules! positions {
    ($($n:literal, $position:literal, $held:expr;)*) => {
        pub(crate) const CASES: &[Case] = &[
            $(
                Case::new(concat!("desk.review_arrival.", $n, ".", $position, ".unique.route"),
                    0, arrival::<$n, $held, ROUTE>).report_only(),
                Case::new(concat!("desk.review_arrival.", $n, ".", $position, ".unique.adopt"),
                    0, arrival::<$n, $held, ADOPT>).report_only(),
                Case::new(concat!("desk.review_arrival.", $n, ".", $position, ".unique.total"),
                    0, arrival::<$n, $held, TOTAL>).report_only(),
            )*
            Case::new("desk.review_arrival.50.drop_last", 0, drop_last::<50>).report_only(),
            Case::new("desk.review_arrival.5000.drop_last", 0, drop_last::<5000>).report_only(),
        ];
    };
}

positions! {
    50, "first", 0;
    50, "middle", 25;
    50, "tail", 50;
    5000, "first", 0;
    5000, "middle", 2500;
    5000, "tail", 5000;
}

struct Fixture {
    files: Arc<[File]>,
    rows: usize,
    held: usize,
    anchor_file: usize,
}

impl Fixture {
    fn new(n: usize, held: usize) -> Self {
        let rows = 50_000 / n;
        let mut files: Vec<_> = (1..=n).map(|i| file(i, (rows - 2) / 2)).collect();
        files.insert(held, file(0, 46));
        let middle = n / 2 - 1;
        Self {
            files: files.into(),
            rows,
            held,
            anchor_file: middle + usize::from(held <= middle),
        }
    }

    fn patches(&self) -> StackPatches {
        self.files
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != self.held)
            .map(|(index, file)| (index, patch_rows(file, self.rows)))
            .collect()
    }

    fn review(&self, cx: &Context, patches: StackPatches) -> Review {
        let mut review = Review::new(cx, "local".into(), "/fixture".into(), Some("head".into()));
        review.pinned = Some(PreparedCommit::new(Commit {
            id: "head".into(),
            parents: Vec::new(),
            author: String::new(),
            date: String::new(),
            subject: String::new(),
            message: String::new(),
        }));
        review.sync_patch();
        review.patch.files = Some(Arc::clone(&self.files));
        review.patch.patches = patches;
        review
    }
}

fn adopt(review: &mut Review) {
    review.adopt_stack(false, false, || {});
}

fn arrival<const N: usize, const HELD: usize, const STAGE: u8>(run: &mut Run) {
    let cx = context();
    let fixture = Fixture::new(N, HELD);
    let patches = fixture.patches();
    for i in 0..=SAMPLES {
        // clone prepared values into an independent map, as in the
        // storage control; no setup work is included in the sample
        let working = patches
            .iter()
            .map(|(&index, patch)| (index, patch.clone()))
            .collect();
        let mut review = fixture.review(&cx, working);
        adopt(&mut review);
        let heading = review.diff.heading_id(fixture.anchor_file).unwrap();
        let surface = review.diff.view.surface_mut();
        assert_eq!(surface.len(), 50_001);
        surface.set_external_offset(surface.row_content_top(heading).unwrap());
        let anchor = surface.anchor();
        review.patch.jump = Some(HELD);
        review.pending = Some((1, review.patch_request().unwrap()));
        let reply = Ok(Received::Patch(patch(&fixture.files[HELD])));
        if i == SAMPLES {
            let mut compares = 0;
            let mut visits = 0;
            assert!(review.answer_observed(Time::default(), 1, reply, || compares += 1));
            review.adopt_stack(false, false, || visits += 1);
            run.note("path_comparisons", f64::from(compares));
            run.note("map_visits", f64::from(visits));
        } else if STAGE == TOTAL {
            assert!(run.sample(|| {
                let accepted = review.answer(Time::default(), 1, reply);
                adopt(&mut review);
                accepted
            }));
        } else {
            let accepted = if STAGE == ROUTE {
                run.sample(|| review.answer(Time::default(), 1, reply))
            } else {
                review.answer(Time::default(), 1, reply)
            };
            assert!(accepted);
            if STAGE == ADOPT {
                run.sample(|| adopt(&mut review));
            } else {
                adopt(&mut review);
            }
        }
        assert!(review.diff.patch_ready(HELD));
        let surface = review.diff.view.surface();
        assert_eq!(surface.len(), 50_100);
        assert_eq!(surface.anchor(), anchor);
    }
}

#[test]
fn stack_route_rejects_a_replaced_list_with_the_same_path_and_index() {
    let cx = context();
    let fixture = Fixture::new(50, 50);
    let mut review = fixture.review(&cx, StackPatches::new());
    review.patch.jump = Some(50);
    review.pending = Some((1, review.patch_request().unwrap()));
    // Preserve both target trees and contents, but replace the file list.
    review.patch.files = Some(Arc::from(fixture.files.to_vec()));
    // Consume the stale ticket and let the reply handler request another
    // frame, without inserting anything into the current list.
    assert!(review.answer(
        Time::default(),
        1,
        Ok(Received::Patch(patch(&fixture.files[50])))
    ));
    assert!(review.pending.is_none());
    assert!(review.patch.patches.is_empty());
    review.pending = Some((2, review.patch_request().unwrap()));
    assert!(review.answer(
        Time::default(),
        2,
        Ok(Received::Patch(patch(&fixture.files[50])))
    ));
    assert!(review.patch.patches.contains_key(&50));
}

#[test]
fn stack_adoption_reconciles_coalesced_arrivals() {
    let cx = context();
    let fixture = Fixture::new(50, 50);
    let mut review = fixture.review(&cx, StackPatches::new());
    adopt(&mut review);
    let answer = |ticket, index, review: &mut Review| {
        review.patch.jump = Some(index);
        review.pending = Some((ticket, review.patch_request().unwrap()));
        assert!(review.answer(
            Time::default(),
            ticket,
            Ok(Received::Patch(patch(&fixture.files[index])))
        ));
    };
    answer(1, 2, &mut review);
    answer(2, 50, &mut review);
    let mut visits = 0;
    review.adopt_stack(false, false, || visits += 1);
    assert_eq!(visits, 2);
    assert!(review.diff.patch_ready(2) && review.diff.patch_ready(50));
    answer(3, 12, &mut review);
    visits = 0;
    review.adopt_stack(false, false, || visits += 1);
    assert_eq!(visits, 1);
    assert!(review.diff.patch_ready(12));
}

fn drop_last<const N: usize>(run: &mut Run) {
    let cx = context();
    let fixture = Fixture::new(N, 0);
    for _ in 0..SAMPLES {
        // build a fresh payload with no other owner, and carry the same
        // file list and target as the persistent-map control
        let mut review = fixture.review(&cx, fixture.patches());
        let input = (
            review.patch.trees.take().unwrap(),
            review.patch.files.take().unwrap(),
            std::mem::take(&mut review.patch.patches),
        );
        drop(review);
        run.sample(|| drop(black_box(input)));
    }
}
