//! `set_trace`: a builder made while it is on keeps a mark for each shape
//! and image; one made while it is off keeps none. One test, because the
//! switch is the process's.

use std::sync::Arc;

use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::chunk::{ChunkBuilder, MarkKind, set_trace};
use ev_draw::color::Paint;
use ev_draw::geom::{Rect, Size};
use ev_draw::instance::Instance;

fn build(builder: &mut ChunkBuilder, arena: &Arena) -> usize {
    builder.back(Instance::quad(
        Rect::new(1.0, 2.0, 30.0, 10.0),
        Paint::indexed(1),
    ));
    builder.fore(Instance::quad(
        Rect::new(4.0, 5.0, 1.0, 8.0),
        Paint::indexed(2),
    ));
    builder.finish(Size::new(40.0, 20.0), arena).marks().len()
}

#[test]
fn marks_are_kept_only_while_tracing() {
    let arena = Arena::new(Arc::new(HeapBlocks::new()), 1 << 10);
    set_trace(false);
    assert_eq!(build(&mut ChunkBuilder::new(), &arena), 0);
    set_trace(true);
    let mut on = ChunkBuilder::new();
    set_trace(false);
    on.back(Instance::quad(
        Rect::new(1.0, 2.0, 30.0, 10.0),
        Paint::indexed(1),
    ));
    let chunk = on.finish(Size::new(40.0, 20.0), &arena);
    assert_eq!(chunk.marks().len(), 1);
    assert_eq!(chunk.marks()[0].kind, MarkKind::Box);
    assert_eq!(chunk.marks()[0].rect, Rect::new(1.0, 2.0, 30.0, 10.0));
}
