//! Chunks: an immutable run of instances in local coordinates, with its
//! hit regions and text layouts beside it. A chunk has two sublayers,
//! `back` (backgrounds) and `fore` (text and icons), and its instances live
//! in the arena, so a frame refers to them by range and never copies them.
//! Dropping a chunk releases its ranges; the arena frees them once the
//! frames that could still read them are done.
//!
//! A [`ChunkBuilder`] is reusable: keep one per prepare thread. `finish`
//! allocates only the two boxed slices that the chunk keeps (hits and
//! texts), and nothing when a chunk has none.
//!
//! Staleness: glyph and image instances name atlas slots, and an atlas that
//! runs out of pages starts a new epoch (see `crate::atlas`), after which
//! those slots draw nothing. A chunk records the epoch it read before it
//! asked for its first slot; [`Chunk::is_stale`] tells its owner to build
//! it again. A chunk without atlas slots is never stale.
//!
//! Limits: chunk-local coordinates are `f32`; text placed in a chunk is
//! left to right.

use std::sync::Arc;

use crate::arena::{Arena, Range};
use crate::atlas::{Atlas, GlyphKey};
use crate::geom::{Point, Rect, Scale, Size};
use crate::instance::Instance;
use crate::text::{Lines, Shaped, Shaper};

/// A region that answers pointer input with an id.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Hit {
    pub rect: Rect,
    pub id: u64,
}

/// A text kept with its chunk, for hit testing, carets and selection.
#[derive(Clone)]
pub struct PlacedText {
    /// Where the text's top-left corner sits in chunk-local coordinates.
    pub origin: Point,
    pub shaped: Arc<Shaped>,
    pub lines: Arc<Lines>,
}

/// An immutable run of instances in local coordinates.
pub struct Chunk {
    back: Range,
    fore: Range,
    size: Size,
    hits: Box<[Hit]>,
    texts: Box<[PlacedText]>,
    epoch: Option<u64>,
    arena: Arena,
}

impl Chunk {
    pub fn back(&self) -> Range {
        self.back
    }

    pub fn fore(&self) -> Range {
        self.fore
    }

    pub fn size(&self) -> Size {
        self.size
    }

    /// The id of the hit region at `local`; the one added last wins.
    pub fn hit(&self, local: Point) -> Option<u64> {
        self.hits
            .iter()
            .rev()
            .find(|h| h.rect.contains(local))
            .map(|h| h.id)
    }

    pub fn texts(&self) -> &[PlacedText] {
        &self.texts
    }

    /// The atlas epoch the chunk was built in, or `None` when it holds no
    /// atlas slots.
    pub fn atlas_epoch(&self) -> Option<u64> {
        self.epoch
    }

    /// True when `atlas` started a new epoch since the chunk was built: its
    /// glyphs and images draw nothing until it is built again.
    pub fn is_stale(&self, atlas: &Atlas) -> bool {
        self.epoch.is_some_and(|epoch| epoch != atlas.epoch())
    }

    /// Instances in both sublayers.
    pub fn instance_count(&self) -> u32 {
        self.back.len + self.fore.len
    }
}

impl Drop for Chunk {
    fn drop(&mut self) {
        self.arena.release(self.back);
        self.arena.release(self.fore);
    }
}

/// Collects instances, hit regions and texts for one chunk at a time.
#[derive(Default)]
pub struct ChunkBuilder {
    back: Vec<Instance>,
    fore: Vec<Instance>,
    hits: Vec<Hit>,
    texts: Vec<PlacedText>,
    epoch: Option<u64>,
}

impl ChunkBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a background instance.
    pub fn back(&mut self, instance: Instance) {
        self.back.push(instance);
    }

    /// Adds a foreground instance (a shape or icon).
    pub fn fore(&mut self, instance: Instance) {
        self.fore.push(instance);
    }

    /// Records that the chunk uses slots of `atlas`, so that the chunk can
    /// tell when it went stale. Call it before the first slot is asked for
    /// (`text` does); only the first call of a chunk counts, because it
    /// holds the oldest epoch any slot can come from. Call it yourself
    /// before `Atlas::image` or `Atlas::glyph`.
    pub fn use_atlas(&mut self, atlas: &Atlas) {
        self.epoch.get_or_insert_with(|| atlas.epoch());
    }

    /// Adds a hit region; later regions sit above earlier ones.
    pub fn hit(&mut self, rect: Rect, id: u64) {
        self.hits.push(Hit { rect, id });
    }

    /// Emits one glyph instance per visible glyph into `fore` and keeps
    /// the text for hit testing and selection.
    ///
    /// Placement: the pen is `(origin + glyph position) * scale` in device
    /// pixels. Its fractional x picks the quarter-pixel variant, its y
    /// rounds to a whole pixel, and the instance is the bitmap's rectangle
    /// (`left`, `top`, `w`, `h` in device pixels) converted back to logical
    /// pixels. Glyphs with empty bitmaps (spaces) emit nothing. Atlas hits
    /// cost one shard read lock each and no allocation.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // pixel values, clamped
    pub fn text(
        &mut self,
        origin: Point,
        shaped: &Arc<Shaped>,
        lines: &Arc<Lines>,
        backend: &dyn Shaper,
        atlas: &Atlas,
        scale: Scale,
    ) {
        self.use_atlas(atlas);
        let s = scale.0;
        let inverse = 1.0 / s;
        for line in &lines.lines {
            let range = line.glyphs.start as usize..line.glyphs.end as usize;
            let mut x = origin.x;
            let mut run = u16::MAX;
            let (mut size_q, mut paint) = (0u16, crate::color::Paint::indexed(0));
            for g in &shaped.glyphs()[range] {
                if g.run != run {
                    run = g.run;
                    let style = shaped.style(run);
                    size_q = (style.size * s * 4.0).round().clamp(0.0, 65535.0) as u16;
                    paint = style.paint;
                }
                let pen_x = (x + g.x_offset) * s;
                let pen_y = ((origin.y + line.baseline + g.y_offset) * s).round();
                x += g.advance;
                let whole = pen_x.floor();
                let key = GlyphKey {
                    font: g.font,
                    glyph: g.glyph,
                    size_q,
                    subpixel: (((pen_x - whole) * 4.0) as u8).min(3),
                };
                let (slot, entry) = atlas.glyph_entry(key, &mut |bitmap| {
                    backend.rasterize(key, bitmap);
                });
                if entry.w == 0 || entry.h == 0 {
                    continue;
                }
                let rect = Rect::new(
                    (whole + f32::from(entry.left)) * inverse,
                    (pen_y - f32::from(entry.top)) * inverse,
                    f32::from(entry.w) * inverse,
                    f32::from(entry.h) * inverse,
                );
                let instance = Instance::glyph(rect, slot, paint);
                self.fore.push(if entry.kind == 1 {
                    instance.color_bitmap()
                } else {
                    instance
                });
            }
        }
        self.texts.push(PlacedText {
            origin,
            shaped: Arc::clone(shaped),
            lines: Arc::clone(lines),
        });
    }

    /// Uploads the instances to `arena`, returns the chunk, and resets the
    /// builder for the next one, keeping its capacity.
    pub fn finish(&mut self, size: Size, arena: &Arena) -> Chunk {
        let back = arena.upload(&self.back);
        let fore = arena.upload(&self.fore);
        self.back.clear();
        self.fore.clear();
        let hits = Box::from(self.hits.as_slice());
        self.hits.clear();
        let texts = self.texts.drain(..).collect();
        Chunk {
            back,
            fore,
            size,
            hits,
            texts,
            epoch: self.epoch.take(),
            arena: arena.clone(),
        }
    }
}
