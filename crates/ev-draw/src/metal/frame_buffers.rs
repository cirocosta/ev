//! The buffers a frame writes: a ring of small per-frame buffers (palette,
//! uniforms, slot table, transient entries and instances) and the
//! persistent index list of `back` and `fore` spans.
//!
//! No buffer is ever waited for. A buffer is written only when the serial
//! of the last frame that used it is at most the completed serial, that
//! is, when that frame's command buffer has finished. When none is free
//! the pool grows by one, so its size settles at the number of frames in
//! flight.

use super::blocks::Mapped;
use super::{Device, MetalError};
use crate::arena::Range;
use crate::frame::{Frame, Span};

/// Offsets in a frame buffer are 256-byte aligned, the widest alignment
/// any Metal GPU asks of a buffer binding.
const ALIGN: usize = 256;
const FIRST_FRAME_BYTES: usize = 64 * 1024;

pub(super) const PALETTE_OFFSET: usize = 0;
pub(super) const PALETTE_BYTES: usize = 256 * 4;
pub(super) const UNIFORMS_OFFSET: usize = PALETTE_OFFSET + PALETTE_BYTES;
pub(super) const SLOTS_OFFSET: usize = UNIFORMS_OFFSET + ALIGN;

fn align(n: usize) -> usize {
    n.div_ceil(ALIGN) * ALIGN
}

/// Where each part of a frame buffer starts, for one frame's counts.
#[derive(Copy, Clone)]
pub(super) struct Layout {
    pub index: usize,
    pub instances: usize,
    pub total: usize,
}

impl Layout {
    pub(super) fn new(slots: usize, transients: usize) -> Self {
        // at least one slot, so that a transient clamped to slot 0 reads
        // inside the buffer when the frame has no slots at all
        let slots = slots.max(1);
        let index = align(SLOTS_OFFSET + slots * 32);
        let instances = align(index + transients * 8);
        Self {
            index,
            instances,
            total: instances + transients * 32,
        }
    }
}

struct Entry {
    mapped: Mapped,
    serial: u64,
}

/// The per-frame buffers.
#[derive(Default)]
pub(super) struct Ring {
    entries: Vec<Entry>,
    /// The entry `take` returned last, for `mark_taken`.
    taken: Option<usize>,
}

impl Ring {
    /// A buffer of at least `bytes` that no unfinished frame uses. It
    /// keeps its old serial until [`Ring::mark_taken`]: a frame that is
    /// skipped submits nothing, so nothing would ever complete a serial
    /// it was tagged with, and the buffer would stay "in flight" for good.
    pub(super) fn take(
        &mut self,
        device: &Device,
        bytes: usize,
        completed: u64,
    ) -> Result<&mut Mapped, MetalError> {
        let at = if let Some(at) = self.entries.iter().position(|e| e.serial <= completed) {
            at
        } else {
            let mapped = Mapped::new(device, bytes.max(FIRST_FRAME_BYTES), "a frame buffer")?;
            // free (serial 0) until the frame that uses it is submitted
            self.entries.push(Entry { mapped, serial: 0 });
            self.entries.len() - 1
        };
        let entry = &mut self.entries[at];
        if entry.mapped.len() < bytes {
            // the old buffer stays alive in any command buffer that bound it
            let grown = (entry.mapped.len() * 2).max(bytes);
            entry.mapped = Mapped::new(device, grown, "a frame buffer")?;
        }
        self.taken = Some(at);
        Ok(&mut entry.mapped)
    }

    /// Marks the buffer `take` returned as used by submitted frame
    /// `serial`.
    pub(super) fn mark_taken(&mut self, serial: u64) {
        if let Some(entry) = self.taken.take().and_then(|at| self.entries.get_mut(at)) {
            entry.serial = serial;
        }
    }

    /// Buffers allocated so far.
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Consecutive entries of the index list that read one arena block.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) struct Run {
    pub block: u16,
    pub first: u32,
    pub count: u32,
}

struct List {
    mapped: Mapped,
    serial: u64,
}

/// The runs of one layer's `back` and `fore` segments, as ranges of
/// `IndexLists::runs`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct LayerRuns {
    pub back: std::ops::Range<usize>,
    pub fore: std::ops::Range<usize>,
}

/// The index list of every layer's `back` then `fore` instances (`[L0
/// back][L0 fore][L1 back]...`), as (instance index in its block, slot)
/// pairs, kept while the frame's spans signature, spans and layer
/// boundaries stay the same. A rewrite goes to another buffer than the
/// current one, and only to one whose last frame has completed, so a frame
/// in flight keeps reading the list it started with.
#[derive(Default)]
pub(super) struct IndexLists {
    pool: Vec<List>,
    current: Option<usize>,
    signature: Option<u64>,
    // the spans the current list was built from: a matching hash is not
    // proof, so a reuse compares these exactly
    built_back: Vec<Span>,
    built_fore: Vec<Span>,
    // and how many spans of each kind a layer held
    built_layers: Vec<[u32; 2]>,
    // and what they were checked against: a block that opens later makes a
    // span valid that was not
    built_bounds: Option<(usize, usize)>,
    /// Every segment's runs, in list order; `layers` says which are whose.
    pub runs: Vec<Run>,
    pub layers: Vec<LayerRuns>,
}

fn layer_counts(layer: crate::frame::Layer<'_>) -> [u32; 2] {
    [
        u32::try_from(layer.back.len()).unwrap_or(u32::MAX),
        u32::try_from(layer.fore.len()).unwrap_or(u32::MAX),
    ]
}

/// What a span must stay inside: the instances of each arena block the
/// renderer has bound, and the frame's slot table. A frame can name spans
/// outside them (a chunk of another arena, a `SlotId` made by hand), and
/// the GPU does not check what it reads, so the renderer does: a span
/// outside draws nothing.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) struct Bounds<'a> {
    /// Instances in each block buffer, by block id.
    pub blocks: &'a [u32],
    /// Entries in the frame's slot table.
    pub slots: usize,
}

impl Bounds<'_> {
    /// The instances of `span` to draw: all of them when the span lies
    /// inside its block and names a slot of the table, none otherwise.
    pub(super) fn count(&self, span: &Span) -> u32 {
        let Range { block, start, len } = span.range;
        let inside = self
            .blocks
            .get(usize::from(block))
            .is_some_and(|&capacity| start.checked_add(len).is_some_and(|end| end <= capacity));
        if inside && (span.slot.0 as usize) < self.slots {
            len
        } else {
            0
        }
    }
}

/// Appends the runs of one segment; a run never spans two segments, which
/// the transients of a layer may separate in draw order.
fn push_runs(runs: &mut Vec<Run>, spans: &[Span], first: &mut u32, bounds: Bounds<'_>) {
    let start = runs.len();
    for span in spans {
        let (block, count) = (span.range.block, bounds.count(span));
        if count == 0 {
            continue;
        }
        let open = runs.len() > start;
        match runs.last_mut() {
            Some(run) if open && run.block == block => run.count += count,
            _ => runs.push(Run {
                block,
                first: *first,
                count,
            }),
        }
        *first += count;
    }
}

impl IndexLists {
    /// Brings the list up to date for `frame`. Returns whether it was
    /// reused and the bytes written. The list is not tagged: the caller
    /// calls [`IndexLists::mark_current`] once the frame is submitted (a
    /// skipped frame completes no serial, so a tag would pin the list).
    pub(super) fn update(
        &mut self,
        device: &Device,
        frame: &Frame,
        completed: u64,
        bounds: Bounds<'_>,
    ) -> Result<(bool, usize), MetalError> {
        let signature = frame.spans_signature();
        let checked = (bounds.blocks.len(), bounds.slots);
        if self.signature == Some(signature)
            && self.built_bounds == Some(checked)
            && self.built_back == frame.back()
            && self.built_fore == frame.fore()
            && self
                .built_layers
                .iter()
                .copied()
                .eq(frame.layers().map(layer_counts))
        {
            return Ok((true, 0));
        }
        let mut first = 0;
        self.runs.clear();
        self.layers.clear();
        self.built_layers.clear();
        for layer in frame.layers() {
            let begin = self.runs.len();
            push_runs(&mut self.runs, layer.back, &mut first, bounds);
            let middle = self.runs.len();
            push_runs(&mut self.runs, layer.fore, &mut first, bounds);
            self.layers.push(LayerRuns {
                back: begin..middle,
                fore: middle..self.runs.len(),
            });
            self.built_layers.push(layer_counts(layer));
        }
        self.signature = Some(signature);
        self.built_bounds = Some(checked);
        self.built_back.clear();
        self.built_back.extend_from_slice(frame.back());
        self.built_fore.clear();
        self.built_fore.extend_from_slice(frame.fore());
        let entries = first as usize;
        if entries == 0 {
            self.current = None;
            return Ok((false, 0));
        }

        let bytes = entries * 8;
        let free = |(i, l): (usize, &List)| {
            (Some(i) != self.current && l.serial <= completed).then_some(i)
        };
        let at = if let Some(at) = self.pool.iter().enumerate().find_map(free) {
            at
        } else {
            let mapped = Mapped::new(device, bytes * 2, "the index list")?;
            self.pool.push(List { mapped, serial: 0 });
            self.pool.len() - 1
        };
        let list = &mut self.pool[at];
        if list.mapped.len() < bytes {
            list.mapped = Mapped::new(device, bytes * 2, "the index list")?;
        }
        let mut pairs = list.mapped.pairs_mut(0, entries).iter_mut();
        for span in frame.layers().flat_map(|l| l.back.iter().chain(l.fore)) {
            let slot = span.slot.0;
            let range = span.range;
            // the range goes first: `zip` would drop a pair when it ends
            let count = bounds.count(span);
            for (index, pair) in (range.start..range.start + count).zip(pairs.by_ref()) {
                *pair = [index, slot];
            }
        }
        self.current = Some(at);
        Ok((false, bytes))
    }

    /// Marks the current list as used by submitted frame `serial`.
    pub(super) fn mark_current(&mut self, serial: u64) {
        if let Some(current) = self.current {
            self.pool[current].serial = serial;
        }
    }

    /// Lists allocated so far.
    pub(super) fn len(&self) -> usize {
        self.pool.len()
    }

    /// The buffer holding the current list.
    pub(super) fn current(&self) -> Option<&Mapped> {
        self.current.map(|i| &self.pool[i].mapped)
    }
}
