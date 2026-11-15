//! Preparing a bubble allocates nothing for its tint: the quads of a
//! block's background are at most two, kept on the stack.

use std::sync::Arc;

use ev_desk::feed::{FeedList, FeedPrepare, Folds};
use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::chunk::ChunkBuilder;
use ev_draw::geom::Scale;
use ev_draw::text::{FixedShaper, ShapeCache};
use ev_gauge::alloc::{Counting, thread_counts};
use ev_live::row::model::Role;
use ev_live::{Fold, RowBody};
use ev_ui::surface::{Prepare, PrepareCx, RowList};

#[global_allocator]
static ALLOC: Counting = Counting;

/// The allocations of the second preparation of a one-block `role` row:
/// the first warms the shapes.
fn allocations(role: Role) -> u64 {
    let heap = Arc::new(HeapBlocks::new());
    let arena = Arena::new(heap.clone(), 1 << 16);
    let atlas = Atlas::default();
    let prepare = FeedPrepare::new(
        ev_desk::theme::Styles::new(&FixedShaper),
        Arc::new(ShapeCache::new(1 << 24)),
    );
    let parsed = ev_live::row::internals::parse("a short message", role);
    let rows: ev_live::Tree<ev_live::Row> = parsed
        .blocks
        .into_iter()
        .enumerate()
        .map(|(n, block)| ev_live::Row {
            id: ev_live::RowId(n as u64 + 1),
            rev: 1,
            depth: 1,
            fold: Fold::None,
            body: Arc::new(RowBody::Text(block)),
        })
        .collect();
    let list = FeedList::new(rows, Arc::new(Folds::default()));
    let row = list.get(0).expect("a row");
    let run = || {
        let mut builder = ChunkBuilder::new();
        let mut cx = PrepareCx {
            builder: &mut builder,
            shaper: &FixedShaper,
            atlas: &atlas,
            arena: &arena,
            scale: Scale(1.0),
            width: 780.0,
        };
        let before = thread_counts().0;
        let prepared = prepare.prepare(&row, &mut cx);
        let made = thread_counts().0 - before;
        drop(prepared);
        made
    };
    run();
    run()
}

/// What a one-line bubble allocated once its tint stopped taking a `Vec`
/// (it was 12 before). The rest is the bubble's own: the tint insert and
/// the hit regions.
const BUBBLE: u64 = 11;

#[test]
fn a_bubbles_tint_allocates_nothing() {
    let bubble = allocations(Role::User);
    assert!(
        bubble <= BUBBLE,
        "a bubble allocated {bubble}, not {BUBBLE}"
    );
}
