//! Renderers. [`Renderer`] is what a backend implements; [`NullRenderer`]
//! is the headless one: it validates a frame against the arena and atlas
//! and counts what a GPU backend would do, so tests and perf cases need no
//! GPU.
//!
//! The index list is a list of (instance index, slot) pairs, 8 bytes each.
//! An instance index counts across blocks (`block * block_capacity + at`);
//! transient `mid` and `over` instances have the top bit set and index a
//! separate buffer. Limit: this flat format addresses 2^31 instances, which
//! the arena enforces (`arena::MAX_INSTANCES`). A GPU backend may use any
//! index format it likes, such as one buffer binding per block.

use std::sync::Arc;

use crate::arena::{Arena, HeapBlocks, Range};
use crate::atlas::{Atlas, AtlasUpdates};
use crate::color::Palette;
use crate::frame::{Frame, Slot, Span};
use crate::instance::Instance;

const TRANSIENT: u32 = 1 << 31;

/// What a render pass did, or would have done on a GPU.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct RenderStats {
    /// Draws issued: one per non-empty layer (`back`, `mid`, `fore`,
    /// `over`), and one more for each run of consecutive spans that
    /// switches to another arena block. All atlas pages are bound at once,
    /// so paint order never splits a draw.
    pub draw_calls: u32,
    pub instances: u32,
    /// Index bytes written this frame: everything after a change of
    /// spans, only the transients when the list is reused.
    pub index_bytes: u32,
    /// The slot table, uploaded every frame.
    pub slot_bytes: u32,
    /// Atlas pixels uploaded this frame.
    pub atlas_bytes: u32,
    pub index_list_reused: bool,
    /// Nothing was drawn: the target could not supply a drawable.
    pub skipped: bool,
}

/// A backend that draws a [`Frame`].
pub trait Renderer {
    fn render(&mut self, frame: &Frame, palette: &Palette) -> RenderStats;
}

/// Validates and counts. Each render counts a frame submitted and treats
/// the previous one as complete, as a GPU backend does when its command
/// buffer finishes.
pub struct NullRenderer {
    arena: Arena,
    blocks: Arc<HeapBlocks>,
    atlas: Atlas,
    updates: AtlasUpdates,
    // the index list, in draw order: back, mid, fore, over
    back: Vec<(u32, u32)>,
    mid: Vec<(u32, u32)>,
    fore: Vec<(u32, u32)>,
    over: Vec<(u32, u32)>,
    signature: Option<u64>,
    draws_back: u32,
    draws_fore: u32,
    // the span lists the index list was built from, to confirm a signature
    spans_back: Vec<Span>,
    spans_fore: Vec<Span>,
    transient: Vec<Instance>,
    slots: Vec<Slot>,
}

impl NullRenderer {
    /// `blocks` must be the provider that `arena` was built on, so that
    /// instances can be read back.
    pub fn new(arena: Arena, blocks: Arc<HeapBlocks>, atlas: Atlas) -> Self {
        Self {
            arena,
            blocks,
            atlas,
            updates: AtlasUpdates::default(),
            back: Vec::new(),
            mid: Vec::new(),
            fore: Vec::new(),
            over: Vec::new(),
            signature: None,
            draws_back: 0,
            draws_fore: 0,
            spans_back: Vec::new(),
            spans_fore: Vec::new(),
            transient: Vec::new(),
            slots: Vec::new(),
        }
    }

    /// The last frame's draw list in draw order, each instance with its
    /// slot, read back from the arena.
    pub fn resolved(&self) -> impl Iterator<Item = (Instance, Slot)> + '_ {
        let capacity = self.arena.block_capacity();
        self.back
            .iter()
            .chain(&self.mid)
            .chain(&self.fore)
            .chain(&self.over)
            .map(move |&(index, slot)| {
                let instance = if index & TRANSIENT == 0 {
                    let block = u16::try_from(index / capacity).unwrap_or(u16::MAX);
                    self.blocks.get(block, index % capacity)
                } else {
                    self.transient.get((index & !TRANSIENT) as usize).copied()
                };
                (
                    instance.unwrap_or_default(),
                    self.slots.get(slot as usize).copied().unwrap_or_default(),
                )
            })
    }

    /// Panics on a span outside its block or a slot outside the table.
    fn validate(&self, frame: &Frame) {
        let blocks = u64::from(self.arena.stats().blocks);
        let capacity = u64::from(self.arena.block_capacity());
        for span in frame.back().iter().chain(frame.fore()) {
            let Range { block, start, len } = span.range;
            assert!(
                u64::from(block) < blocks && u64::from(start) + u64::from(len) <= capacity,
                "span {:?} lies outside the arena",
                span.range
            );
            assert!(
                (span.slot.0 as usize) < frame.slots().len(),
                "span uses slot {} but the frame has {}",
                span.slot.0,
                frame.slots().len()
            );
        }
        for (_, slot) in frame.mid_instances().iter().chain(frame.over_instances()) {
            assert!(
                (slot.0 as usize) < frame.slots().len(),
                "transient uses slot {} but the frame has {}",
                slot.0,
                frame.slots().len()
            );
        }
    }

    /// Fills `list` and returns the draws it takes: one per run of spans in
    /// the same block.
    fn index_spans(list: &mut Vec<(u32, u32)>, spans: &[Span], capacity: u32) -> u32 {
        list.clear();
        let mut draws = 0;
        let mut block = None;
        for span in spans {
            if block != Some(span.range.block) {
                block = Some(span.range.block);
                draws += 1;
            }
            let base = u32::from(span.range.block) * capacity + span.range.start;
            debug_assert!(base + span.range.len < TRANSIENT);
            let slot = span.slot.0;
            list.extend((0..span.range.len).map(|i| (base + i, slot)));
        }
        draws
    }

    fn index_transients(
        list: &mut Vec<(u32, u32)>,
        transient: &mut Vec<Instance>,
        source: &[(Instance, crate::frame::SlotId)],
    ) {
        list.clear();
        for (instance, slot) in source {
            let at = u32::try_from(transient.len()).unwrap_or(0);
            transient.push(*instance);
            list.push((at | TRANSIENT, slot.0));
        }
    }
}

impl Renderer for NullRenderer {
    /// The palette is not consulted: nothing is drawn, so no color is
    /// resolved.
    fn render(&mut self, frame: &Frame, _palette: &Palette) -> RenderStats {
        let serial = self.arena.begin_frame();
        self.arena.collect(serial - 1);
        self.atlas.take_updates(&mut self.updates);

        self.slots.clear();
        self.slots.extend_from_slice(frame.slots());
        if cfg!(debug_assertions) {
            self.validate(frame);
        }

        let capacity = self.arena.block_capacity();
        // a matching hash is not proof: compare the lists themselves
        let reused = self.signature == Some(frame.spans_signature())
            && self.spans_back == frame.back()
            && self.spans_fore == frame.fore();
        if !reused {
            self.draws_back = Self::index_spans(&mut self.back, frame.back(), capacity);
            self.draws_fore = Self::index_spans(&mut self.fore, frame.fore(), capacity);
            self.signature = Some(frame.spans_signature());
            self.spans_back.clear();
            self.spans_back.extend_from_slice(frame.back());
            self.spans_fore.clear();
            self.spans_fore.extend_from_slice(frame.fore());
        }
        self.transient.clear();
        Self::index_transients(&mut self.mid, &mut self.transient, frame.mid_instances());
        Self::index_transients(&mut self.over, &mut self.transient, frame.over_instances());

        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        let instances = count(self.back.len() + self.mid.len() + self.fore.len() + self.over.len());
        let written = if reused {
            self.mid.len() + self.over.len()
        } else {
            instances as usize
        };
        RenderStats {
            draw_calls: self.draws_back
                + self.draws_fore
                + u32::from(!frame.mid_instances().is_empty())
                + u32::from(!frame.over_instances().is_empty()),
            instances,
            index_bytes: count(written * size_of::<(u32, u32)>()),
            slot_bytes: count(self.slots.len() * size_of::<Slot>()),
            atlas_bytes: count(self.updates.bytes.len()),
            index_list_reused: reused,
            skipped: false,
        }
    }
}
