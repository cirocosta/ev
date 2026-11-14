//! Perf cases of the data plane, run by `examples/perf.rs` through
//! `ev-gauge`. Each case names the claim it measures.
//!
//! Reader-side cases (`live.slot.load`, `live.tree.diff`) must allocate
//! nothing; writer-side cases (`live.fold.*`, `live.directory.*`) report
//! their rate in notes.

use std::hint::black_box;
use std::sync::Arc;

use ev_gauge::{Case, Run};

use crate::directory::{Directory, SessionStatus, Summary, SummaryChange};
use crate::firehose::{Firehose, Params};
use crate::row::{Row, RowBody, RowId};
use crate::session::SessionSnap;
use crate::slot::{Slot, Wakes};
use crate::tree::Tree;

mod stream;

/// Every case, with its p95 budget in microseconds.
pub const CASES: &[Case] = &[
    Case::new("live.slot.load", 1, slot_load),
    Case::new("live.tree.push", 200, tree_push),
    Case::new("live.tree.edit_tail", 50, tree_edit_tail),
    Case::new("live.tree.diff", 20, tree_diff),
    Case::new("live.fold.batch", 2000, stream::fold_batch),
    Case::new("live.publish.open_turn", 20, stream::publish_open_turn),
    Case::new("live.replay.300k", 2_000_000, stream::replay_300k),
    Case::new("live.directory.relist_50k", 20_000, directory_relist),
    Case::new("live.directory.apply", 50, directory_apply),
    Case::new("live.hub.firehose", 100, stream::hub_firehose),
];

fn row(n: u64) -> Row {
    Row {
        id: RowId(n),
        rev: 0,
        depth: 1,
        body: Arc::new(RowBody::Note { text: "row".into() }),
    }
}

/// 1,000 generation checks and 4 loads: what a frame spends on slots
/// that did not change, plus the ones that did.
fn slot_load(run: &mut Run) {
    let wakes = Wakes::new(|| {});
    let slots: Vec<Slot<SessionSnap>> = (0..64)
        .map(|n| {
            Slot::new(
                Arc::new(SessionSnap::connecting(format!("s{n}").into())),
                &wakes,
            )
        })
        .collect();
    for _ in 0..300 {
        run.sample(|| {
            let mut sum = 0u64;
            for at in 0..1000 {
                sum = sum.wrapping_add(slots[at & 63].generation());
            }
            let mut rows = 0;
            for slot in &slots[..4] {
                rows += slot.load().rows.len();
            }
            black_box((sum, rows))
        });
    }
}

/// 10,000 pushes into a new tree.
fn tree_push(run: &mut Run) {
    for _ in 0..100 {
        let tree = run.sample(|| {
            let mut tree = Tree::new();
            for n in 0..10_000u64 {
                tree.push(n);
            }
            tree
        });
        black_box(tree);
    }
}

/// A publish of a long session: set the last row, push one, clone. The
/// held snapshot keeps the old path alive, so each edit copies it.
fn tree_edit_tail(run: &mut Run) {
    let mut tree: Tree<Row> = (0..300_000).map(row).collect();
    let mut held = tree.clone();
    let mut copied = 0;
    for n in 0..200u64 {
        let (last, next) = (row(1_000_000 + n), row(2_000_000 + n));
        let published = run.sample(|| {
            tree.set(tree.len() - 1, last);
            tree.push(next);
            tree.clone()
        });
        copied = published.unshared_nodes(&held);
        held = published;
    }
    run.note(
        "nodes_copied_per_publish",
        f64::from(u32::try_from(copied).unwrap_or(u32::MAX)),
    );
    run.note(
        "depth",
        f64::from(u32::try_from(tree.depth()).unwrap_or(u32::MAX)),
    );
}

/// The diff of two 300,000-row snapshots that differ in 3 tail rows.
fn tree_diff(run: &mut Run) {
    let old: Tree<Row> = (0..300_000).map(row).collect();
    let mut new = old.clone();
    for (at, n) in [(299_997, 1u64), (299_998, 2), (299_999, 3)] {
        new.set(at, row(5_000_000 + n));
    }
    let mut rows = 0;
    for _ in 0..300 {
        rows = run.sample(|| {
            let mut rows = 0;
            new.diff(&old, Row::same, |change| rows += change.new.len());
            rows
        });
    }
    run.note(
        "changed_rows",
        f64::from(u32::try_from(rows).unwrap_or(u32::MAX)),
    );
}

fn directory_listing(sessions: usize) -> Vec<Summary> {
    Firehose::new(Params {
        sessions,
        ..Params::default()
    })
    .summaries()
}

/// Changes `count` sessions of a listing, spread over it, and returns
/// their new summaries.
fn touch(listing: &mut [Summary], round: usize, count: usize) -> Vec<Summary> {
    let stride = listing.len() / count;
    (0..count)
        .map(|n| {
            let summary = &mut listing[(n * stride + round * 7) % listing.len()];
            summary.updated_ms += 1_000_000 + i64::try_from(round).unwrap_or(0);
            summary.status = if (n + round).is_multiple_of(5) {
                SessionStatus::Approval
            } else {
                SessionStatus::Running
            };
            summary.clone()
        })
        .collect()
}

/// A new listing of 50,000 sessions with 1% changed, to a published
/// snapshot.
fn directory_relist(run: &mut Run) {
    let mut listing = directory_listing(50_000);
    let mut directory = Directory::new();
    directory.relist(&listing);
    let mut published = directory.snapshot();
    let mut regions = 0;
    for round in 0..40 {
        touch(&mut listing, round, 500);
        let next = run.sample(|| {
            directory.relist(&listing);
            directory.snapshot()
        });
        regions = 0;
        next.rows
            .diff(&published.rows, Arc::ptr_eq, |_| regions += 1);
        published = next;
    }
    run.note(
        "changed_regions",
        f64::from(u32::try_from(regions).unwrap_or(u32::MAX)),
    );
}

/// Ten changes from a push stream applied to 50,000 sessions, and the
/// snapshot that publishes them.
fn directory_apply(run: &mut Run) {
    let mut listing = directory_listing(50_000);
    let mut directory = Directory::new();
    directory.relist(&listing);
    let mut published = directory.snapshot();
    for round in 0..300 {
        let changes: Vec<SummaryChange> = touch(&mut listing, round, 10)
            .into_iter()
            .map(SummaryChange::Upsert)
            .collect();
        published = run.sample(|| {
            directory.apply(&changes);
            directory.snapshot()
        });
    }
    black_box(published);
}
