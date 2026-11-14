//! A frame: what one window draws. It is an index list and a slot table:
//! for each chunk in view the UI thread appends the chunk's instance ranges
//! with a slot, which holds the offset, clip, and opacity. Nothing is sorted
//! or flattened, and when the same chunks stay in view a scroll step
//! rewrites only the slot table.
//!
//! Draw order: all `back` spans in call order, `mid` instances, all `fore`
//! spans in call order, `over` instances. `mid` and `over` are transient
//! (selection, hover, carets, focus rings): the frame holds the instances
//! themselves, not arena ranges.
//!
//! A `Frame` is reused: `begin` clears it and keeps its capacity, so a
//! steady frame allocates nothing.

use crate::arena::Range;
use crate::chunk::Chunk;
use crate::color::Rgba;
use crate::geom::{Point, Rect, Scale, Size};
use crate::instance::Instance;

/// Per-draw state that retained chunks do not carry.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Slot {
    /// Added to the chunk's local coordinates, in window logical pixels.
    pub offset: [f32; 2],
    /// x, y, w, h in window logical pixels.
    pub clip: [f32; 4],
    pub opacity: f32,
    #[allow(clippy::pub_underscore_fields)] // keeps the GPU layout at 32 bytes
    pub _pad: f32,
}

impl Slot {
    pub fn new(offset: Point, clip: Rect, opacity: f32) -> Self {
        Self {
            offset: [offset.x, offset.y],
            clip: [clip.x, clip.y, clip.w, clip.h],
            opacity,
            _pad: 0.0,
        }
    }
}

/// An index into the frame's slot table.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SlotId(pub u32);

/// A chunk's range drawn with a slot.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Span {
    pub range: Range,
    pub slot: SlotId,
}

const SEED: u64 = 0x243F_6A88_85A3_08D3;

/// What one window draws.
pub struct Frame {
    size: Size,
    scale: Scale,
    clear: Rgba,
    slots: Vec<Slot>,
    back: Vec<Span>,
    fore: Vec<Span>,
    mid: Vec<(Instance, SlotId)>,
    over: Vec<(Instance, SlotId)>,
    signature: u64,
}

impl Default for Frame {
    fn default() -> Self {
        Self::new()
    }
}

/// A 64-bit multiply-fold mix; order sensitive when chained.
fn mix(hash: u64, a: u64, b: u64) -> u64 {
    let wide = u128::from(hash ^ a) * u128::from(b | 1);
    #[allow(clippy::cast_possible_truncation)] // folding the halves is the point
    let folded = (wide as u64) ^ ((wide >> 64) as u64);
    folded
}

impl Frame {
    pub fn new() -> Self {
        Self {
            size: Size::default(),
            scale: Scale::default(),
            clear: Rgba::TRANSPARENT,
            slots: Vec::new(),
            back: Vec::new(),
            fore: Vec::new(),
            mid: Vec::new(),
            over: Vec::new(),
            signature: SEED,
        }
    }

    /// Starts a frame for a window of `size` logical pixels, keeping the
    /// buffers' capacity.
    pub fn begin(&mut self, size: Size, scale: Scale, clear: Rgba) {
        self.size = size;
        self.scale = scale;
        self.clear = clear;
        self.slots.clear();
        self.back.clear();
        self.fore.clear();
        self.mid.clear();
        self.over.clear();
        self.signature = SEED;
    }

    /// Adds a slot and returns its id.
    pub fn slot(&mut self, slot: Slot) -> SlotId {
        let id = SlotId(u32::try_from(self.slots.len()).unwrap_or(u32::MAX));
        self.slots.push(slot);
        id
    }

    /// A slot to rewrite: the latest scroll offset can be latched just
    /// before the frame is committed. Panics on an id this frame never
    /// returned.
    pub fn slot_mut(&mut self, id: SlotId) -> &mut Slot {
        &mut self.slots[id.0 as usize]
    }

    /// Appends the chunk's back and fore ranges, skipping empty ones.
    pub fn draw(&mut self, chunk: &Chunk, slot: SlotId) {
        let (back, fore) = (chunk.back(), chunk.fore());
        if !back.is_empty() {
            self.back.push(Span { range: back, slot });
            self.signature = fold(self.signature, 1, back, slot);
        }
        if !fore.is_empty() {
            self.fore.push(Span { range: fore, slot });
            self.signature = fold(self.signature, 2, fore, slot);
        }
    }

    /// A transient instance between all backs and all fores, such as a
    /// selection or hover highlight.
    pub fn mid(&mut self, instance: Instance, slot: SlotId) {
        self.mid.push((instance, slot));
    }

    /// A transient instance above everything, such as a caret or focus ring.
    pub fn over(&mut self, instance: Instance, slot: SlotId) {
        self.over.push((instance, slot));
    }

    /// A hash of the back and fore span lists only (not slot values, not
    /// transients). Equal signatures in consecutive frames mean a renderer
    /// may keep its index list and upload only the slot table.
    pub fn spans_signature(&self) -> u64 {
        self.signature
    }

    pub fn slots(&self) -> &[Slot] {
        &self.slots
    }

    pub fn back(&self) -> &[Span] {
        &self.back
    }

    pub fn fore(&self) -> &[Span] {
        &self.fore
    }

    pub fn mid_instances(&self) -> &[(Instance, SlotId)] {
        &self.mid
    }

    pub fn over_instances(&self) -> &[(Instance, SlotId)] {
        &self.over
    }

    pub fn size(&self) -> Size {
        self.size
    }

    pub fn scale(&self) -> Scale {
        self.scale
    }

    pub fn clear(&self) -> Rgba {
        self.clear
    }
}

fn fold(hash: u64, layer: u64, range: Range, slot: SlotId) -> u64 {
    let place = u64::from(range.block) << 32 | u64::from(range.start);
    let extent = u64::from(range.len) << 32 | u64::from(slot.0);
    mix(hash, place ^ layer << 48, extent ^ SEED)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::arena::{Arena, HeapBlocks};
    use crate::chunk::ChunkBuilder;
    use crate::color::Paint;

    fn chunk(arena: &Arena, back: usize, fore: usize) -> Chunk {
        let mut b = ChunkBuilder::new();
        let quad = Instance::quad(Rect::new(0.0, 0.0, 1.0, 1.0), Paint::indexed(1));
        (0..back).for_each(|_| b.back(quad));
        (0..fore).for_each(|_| b.fore(quad));
        b.finish(Size::new(1.0, 1.0), arena)
    }

    #[test]
    fn draw_skips_empty_ranges_and_signature_tracks_spans() {
        let arena = Arena::new(Arc::new(HeapBlocks::new()), 64);
        let (a, b) = (chunk(&arena, 2, 0), chunk(&arena, 0, 3));
        let mut frame = Frame::new();
        frame.begin(Size::new(10.0, 10.0), Scale(2.0), Rgba::TRANSPARENT);
        let slot = frame.slot(Slot::new(Point::default(), Rect::default(), 1.0));
        frame.draw(&a, slot);
        frame.draw(&b, slot);
        assert_eq!((frame.back().len(), frame.fore().len()), (1, 1));
        let sig = frame.spans_signature();

        // slot values and transients do not change it
        frame.slot_mut(slot).offset = [5.0, 5.0];
        frame.mid(Instance::default(), slot);
        assert_eq!(frame.spans_signature(), sig);

        // order and slot do
        frame.begin(Size::new(10.0, 10.0), Scale(2.0), Rgba::TRANSPARENT);
        let slot = frame.slot(Slot::new(Point::default(), Rect::default(), 1.0));
        frame.draw(&b, slot);
        frame.draw(&a, slot);
        assert_ne!(frame.spans_signature(), sig);
    }
}
