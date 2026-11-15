//! The reader side of a frame allocates nothing: the UI thread reads
//! slots, rows, and diffs in steady state without touching the heap.
//!
//! This is its own test target, not a module of the combined binary: it
//! installs a global allocator that counts allocations, which no other
//! test may share.

use std::hint::black_box;
use std::sync::Arc;
use std::time::Duration;

use ev_gauge::alloc::{Counting, installed, thread_counts};
use ev_live::row::{NoteKind, NoteRow};
use ev_live::{Fold, Row, RowBody, RowId, SessionSnap, Slot, Status, Tree, Wakes};

#[global_allocator]
static ALLOC: Counting = Counting;

fn row(id: u64, text: &str) -> Row {
    Row {
        id: RowId(id),
        rev: 0,
        depth: 1,
        fold: Fold::None,
        body: Arc::new(RowBody::Note(NoteRow {
            kind: NoteKind::Close,
            text: text.into(),
            detail: "".into(),
            lines: (0, 0),
        })),
    }
}

fn snapshot(rows: Tree<Row>) -> Arc<SessionSnap> {
    let mut snap = SessionSnap::connecting("s".into());
    snap.rows = rows;
    snap.status = Status::Live;
    snap.seq = 1;
    snap.title = "t".into();
    snap.events = 1;
    snap.lag = Duration::ZERO;
    Arc::new(snap)
}

fn body_len(row: &Row) -> usize {
    match &*row.body {
        RowBody::Note(note) => note.text.len(),
        _ => 0,
    }
}

#[test]
fn a_frame_reads_without_allocating() {
    assert!(installed(), "the counting allocator is the global one");
    let wakes = Wakes::new(|| {});
    let rows: Tree<Row> = (0..400).map(|i| row(i, "text")).collect();
    let slots: Vec<Slot<SessionSnap>> = (0..64)
        .map(|i| {
            let rows = if i < 4 { rows.clone() } else { Tree::new() };
            Slot::new(snapshot(rows), &wakes)
        })
        .collect();
    for slot in &slots[..4] {
        slot.watch(true);
    }
    // the next snapshot of the first slot: one row changed, one added.
    let old = slots[0].load();
    let mut next_rows = old.rows.clone();
    next_rows.set(399, row(399, "changed"));
    next_rows.push(row(400, "added"));
    let next = snapshot(next_rows);

    let frame = |seen: &mut [u64; 64]| {
        let mut work = usize::from(wakes.take());
        // 64 generation checks, no load.
        for (at, slot) in slots.iter().enumerate() {
            let generation = slot.generation();
            if generation != seen[at] {
                seen[at] = generation;
                work += 1;
            }
        }
        // load 4 and read 200 rows of each.
        for slot in &slots[..4] {
            let snap = slot.load();
            for row in snap.rows.range(100..300) {
                work += usize::from(row.depth) + body_len(row);
            }
        }
        // the change between two snapshots, callbacks included.
        let mut changed = 0;
        next.rows.diff(&old.rows, Row::same, |c| {
            changed += c.new.len() + c.old.len();
        });
        black_box(work + changed)
    };
    let mut seen = [0; 64];
    // the first frame may set up thread-local state; steady state is the
    // claim.
    frame(&mut seen);
    let before = thread_counts();
    for _ in 0..100 {
        frame(&mut seen);
    }
    let after = thread_counts();
    assert_eq!(after.0 - before.0, 0, "allocations in 100 steady frames");
    assert_eq!(after.1 - before.1, 0, "bytes allocated");
}
