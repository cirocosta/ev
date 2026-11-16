//! render resources contain no inventory, Pool or row owner.

use std::sync::{Arc, atomic::AtomicU64};

use ev_draw::{
    arena::{Arena, HeapBlocks},
    atlas::Atlas,
    chunk::{Chunk, ChunkBuilder},
    color::Paint,
    geom::{Point, Scale, Size},
    text::{FixedShaper, FontId, Lines, StyleRun, TextStyle, shape},
};
use ev_ui::surface::PrepareCx;

use super::{Descriptor, Kind, Trace, Witness};

#[derive(Clone)]
pub struct RenderResources {
    pub arena: Arena,
    pub heap: Arc<HeapBlocks>,
    pub atlas: Atlas,
    pub shaper: Arc<FixedShaper>,
    pub ticks: Arc<AtomicU64>,
}
impl RenderResources {
    pub fn new() -> Self {
        let heap = Arc::new(HeapBlocks::new());
        Self {
            arena: Arena::new(heap.clone(), 1 << 14),
            heap,
            atlas: Atlas::with_page_limit(512, 1),
            shaper: Arc::new(FixedShaper),
            ticks: Arc::new(AtomicU64::new(0)),
        }
    }
}

pub fn text(cx: &mut PrepareCx<'_>, value: &str, wrap: bool) -> Size {
    let style = TextStyle {
        font: FontId(0),
        size: 12.0,
        line_height: 16.0,
        paint: Paint::indexed(2),
        underline: false,
        strike: false,
        background: None,
    };
    let shaped = Arc::new(shape(
        cx.shaper,
        value,
        &[StyleRun {
            len: u32::try_from(value.len()).unwrap(),
            style,
        }],
    ));
    let mut lines = Lines::default();
    shaped.wrap(wrap.then_some(cx.width), &mut lines);
    let size = lines.size;
    cx.builder.text(
        Point::default(),
        &shaped,
        &Arc::new(lines),
        cx.shaper,
        cx.atlas,
        cx.scale,
    );
    size
}

pub struct CommandChunk {
    pub chunk: Chunk,
    pub size: Size,
    pub width: u32,
    pub scale: u32,
    pub revision: u32,
    pub epoch: u64,
    _tail: Witness,
}
impl CommandChunk {
    pub fn build(desc: Descriptor, resources: &RenderResources, trace: &Arc<Trace>) -> Self {
        let mut builder = ChunkBuilder::new();
        // bounded complete command; both axes exceed its ordinary inner viewport.
        let command = format!("revision {}: cargo test --all-features --workspace --no-fail-fast -- deterministic-command-detail\n", desc.command_revision).repeat(16);
        let mut cx = PrepareCx {
            builder: &mut builder,
            shaper: &*resources.shaper,
            atlas: &resources.atlas,
            arena: &resources.arena,
            scale: Scale(f32::from_bits(desc.scale)),
            width: f32::from_bits(desc.width),
        };
        let size = text(&mut cx, &command, false);
        Self {
            chunk: builder.finish(size, &resources.arena),
            size,
            width: desc.width,
            scale: desc.scale,
            revision: desc.command_revision,
            epoch: resources.atlas.epoch(),
            _tail: Witness::new(trace, Kind::Command, desc.serial, 0),
        }
    }
}
