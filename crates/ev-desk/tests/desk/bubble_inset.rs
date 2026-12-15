//! A wrapped prompt keeps the same inset on its right as on its left:
//! its text never reaches the bubble's edge.

use std::sync::Arc;

use ev_desk::feed::{FeedList, FeedPrepare, Folds};
use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::chunk::ChunkBuilder;
use ev_draw::geom::Scale;
use ev_draw::text::{FixedShaper, ShapeCache};
use ev_live::row::model::Role;
use ev_live::{Fold, RowBody};
use ev_ui::surface::{Prepare, PrepareCx, RowList};

#[test]
fn a_wrapped_prompt_has_the_bleed_before_the_bubbles_right_edge() {
    // one word with no break: it wraps at the full width the text has
    let text = "x".repeat(400);
    let parsed = ev_live::row::internals::parse(&text, Role::User);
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
    let heap = Arc::new(HeapBlocks::new());
    let arena = Arena::new(heap.clone(), 1 << 16);
    let atlas = Atlas::default();
    let prepare = FeedPrepare::new(
        ev_desk::theme::Styles::new(&FixedShaper),
        Arc::new(ShapeCache::new(1 << 24)),
    );
    let mut builder = ChunkBuilder::new();
    let mut cx = PrepareCx {
        builder: &mut builder,
        shaper: &FixedShaper,
        atlas: &atlas,
        arena: &arena,
        scale: Scale(1.0),
        width: 780.0,
    };
    let row = list.get(0).expect("the prompt");
    let prepared = prepare.prepare(&row, &mut cx);
    let bubble = prepared
        .chunk
        .back_ranges()
        .flat_map(|range| heap.read(range))
        .map(|i| i.rect())
        .find(|r| r.w > 400.0)
        .expect("the bubble");
    let (mut left, mut right) = (f32::MAX, 0.0_f32);
    for t in prepared.chunk.texts() {
        left = left.min(t.origin.x);
        right = right.max(t.origin.x + t.lines.size.w);
    }
    // the text starts one bleed inside the bubble's left edge and ends at
    // least that far before its right edge
    assert!(
        (left - bubble.x - 14.0).abs() < 0.01,
        "{left} in {bubble:?}"
    );
    assert!(
        bubble.x + bubble.w - right >= 14.0 - 0.01,
        "the text ends at {right}, the bubble at {}",
        bubble.x + bubble.w
    );
}
