//! One image-space layout for a label's selection, preview and PNG.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ev_draw::atlas::{Atlas, Bitmap, GlyphKey, GlyphSlot, ReadyGlyph, SlotEntry};
use ev_draw::chunk::ChunkBuilder;
use ev_draw::color::{Paint, Rgba};
use ev_draw::geom::{Point, Rect, Size};
use ev_draw::instance::Instance;
use ev_draw::text::{Lines, Shaper, StyleRun, TextStyle, shape};
use rustc_hash::FxHashSet;
use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, PixmapRef, Transform};

pub(super) const MAX_BYTES: usize = 512;
pub(super) const MAX_LINES: usize = 12;
pub(super) const MAX_GLYPHS: usize = 4096;

const WARM_BATCH: usize = 128;

/// A canvas requests source glyphs independently of its display scale.
#[derive(Default)]
pub(super) struct Warm {
    scanned: Option<u64>,
    pending: Option<Arc<AtomicBool>>,
    reset_seen: bool,
    synchronous: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WarmReply {
    epoch: u64,
    unplaceable: bool,
}

pub(crate) struct WarmJob {
    atlas: Atlas,
    shaper: Arc<dyn Shaper>,
    keys: FxHashSet<GlyphKey>,
    epoch: u64,
    cancelled: Arc<AtomicBool>,
}

impl WarmJob {
    pub(crate) fn run(self) -> WarmReply {
        WarmReply {
            epoch: self.epoch,
            unplaceable: !warm(
                &self.atlas,
                &*self.shaper,
                self.keys,
                self.epoch,
                &self.cancelled,
            ),
        }
    }
}

impl Warm {
    pub(super) fn keys_changed(&mut self) {
        self.cancel();
        self.scanned = None;
        self.reset_seen = false;
        self.synchronous = false;
    }

    pub(super) fn synchronous(&self) -> bool {
        self.synchronous
    }

    pub(super) fn scanned(&self) -> Option<u64> {
        self.scanned
    }

    pub(super) fn epoch_changed(&self, atlas: &Atlas) -> bool {
        !self.synchronous && self.scanned.is_some_and(|epoch| epoch != atlas.epoch())
    }

    pub(super) fn request<'a>(
        &mut self,
        atlas: &Atlas,
        shaper: &Arc<dyn Shaper>,
        labels: impl Iterator<Item = &'a Layout>,
    ) -> Option<WarmJob> {
        let epoch = atlas.epoch();
        if self.synchronous || self.pending.is_some() || self.scanned == Some(epoch) {
            return None;
        }
        let mut keys = FxHashSet::default();
        for key in labels.flat_map(Layout::glyph_keys) {
            match atlas.glyph_if_ready(key) {
                Some(ReadyGlyph::Slot(..)) => {}
                Some(ReadyGlyph::Unplaceable) => {
                    self.synchronous = true;
                    return None;
                }
                None => {
                    keys.insert(key);
                    if keys.len() == WARM_BATCH {
                        break;
                    }
                }
            }
        }
        if keys.is_empty() {
            self.scanned = Some(epoch);
            return None;
        }
        let cancelled = Arc::<AtomicBool>::default();
        self.pending = Some(Arc::clone(&cancelled));
        Some(WarmJob {
            atlas: atlas.clone(),
            shaper: Arc::clone(shaper),
            keys,
            epoch,
            cancelled,
        })
    }

    pub(super) fn complete(&mut self, reply: &WarmReply, current_epoch: u64) -> bool {
        // The owner routes by canvas ticket and permits just one job.
        let Some(cancelled) = self.pending.take() else {
            return false;
        };
        if cancelled.load(Ordering::Relaxed) {
            return false;
        }
        let reset = reply.epoch != current_epoch;
        // Try once after an ordinary eviction. Further churn uses the
        // original synchronous preview until the document's glyph keys change.
        self.synchronous |= reply.unplaceable || (reset && self.reset_seen);
        self.reset_seen |= reset;
        true
    }

    fn cancel(&self) {
        if let Some(flag) = &self.pending {
            flag.store(true, Ordering::Relaxed);
        }
    }
}

impl Drop for Warm {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn warm(
    atlas: &Atlas,
    shaper: &dyn Shaper,
    keys: FxHashSet<GlyphKey>,
    epoch: u64,
    cancelled: &AtomicBool,
) -> bool {
    let pending = || !cancelled.load(Ordering::Relaxed) && atlas.epoch() == epoch;
    let mut bitmap = Bitmap::default();
    for key in keys {
        if !pending() {
            break;
        }
        match atlas.glyph_if_ready(key) {
            Some(ReadyGlyph::Slot(..)) => continue,
            Some(ReadyGlyph::Unplaceable) => return false,
            None => {}
        }
        let mut data = std::mem::take(&mut bitmap.data);
        data.clear();
        bitmap = Bitmap {
            data,
            ..Bitmap::default()
        };
        // Do expensive native work before acquiring an atlas reservation.
        // A normal text painter with this key can only wait for packing.
        shaper.rasterize(key, &mut bitmap);
        if !pending() {
            break;
        }
        let has_ink = bitmap.width != 0 && bitmap.height != 0;
        let (_, entry) = atlas.glyph_entry(key, &mut |out| std::mem::swap(&mut bitmap, out));
        if has_ink && (entry.w == 0 || entry.h == 0) {
            return false;
        }
    }
    true
}

#[derive(Default)]
pub(super) struct Preview(Vec<(Placed, GlyphSlot, SlotEntry)>);

#[derive(Clone)]
pub(super) struct Label {
    pub origin: Point,
    pub layout: Arc<Layout>,
}

pub(super) struct Layout {
    pub source: Box<str>,
    glyphs: Vec<Placed>,
    size: Size,
}

impl Layout {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // image positions are bounded
    pub(super) fn new(
        shaper: &dyn Shaper,
        style: TextStyle,
        source: &str,
        width: f32,
    ) -> Option<Self> {
        if source.len() > MAX_BYTES || source.trim().is_empty() {
            return None;
        }
        let len = u32::try_from(source.len()).ok()?;
        let run = shape(shaper, source, &[StyleRun { len, style }]);
        let mut wrapped = Lines::default();
        run.wrap(Some(width.max(1.0)), &mut wrapped);
        if wrapped.lines.len() > MAX_LINES {
            return None;
        }
        let mut glyphs = Vec::with_capacity(run.glyphs().len());
        let size_q = size_q(style.size);
        for line in &wrapped.lines {
            let mut pen = line.left;
            for glyph in &run.glyphs()[line.glyphs.start as usize..line.glyphs.end as usize] {
                let x = pen + glyph.x_offset;
                let whole = x.floor();
                glyphs.push(Placed {
                    key: GlyphKey {
                        font: glyph.font,
                        glyph: glyph.glyph,
                        size_q,
                        subpixel: (((x - whole) * 4.0) as u8).min(3),
                    },
                    x: whole as i32,
                    y: (line.baseline + glyph.y_offset).round() as i32,
                });
                pen += glyph.advance;
            }
        }
        Some(Self {
            source: source.into(),
            glyphs,
            size: wrapped.size,
        })
    }

    pub(super) fn glyph_count(&self) -> usize {
        self.glyphs.len()
    }

    pub(super) fn glyph_keys(&self) -> impl Iterator<Item = GlyphKey> + '_ {
        self.glyphs.iter().map(|glyph| glyph.key)
    }

    pub(super) fn fits(&self, pixels: Size) -> bool {
        self.size.w <= pixels.w && self.size.h <= pixels.h
    }

    pub(super) fn max_origin(&self, pixels: Size) -> Point {
        Point::new(
            (pixels.w - self.size.w).floor().max(0.0),
            (pixels.h - self.size.h).floor().max(0.0),
        )
    }
}

/// What `source` covers wrapped at `width` as [`Layout::new`] wraps it,
/// at least one line tall: the label editor's box before the label is
/// placed, so the draft needs none of a layout's limits.
pub(super) fn extent(shaper: &dyn Shaper, style: TextStyle, source: &str, width: f32) -> Size {
    let line = Size::new(0.0, style.line_height);
    let Ok(len) = u32::try_from(source.len()) else {
        return line;
    };
    if len == 0 {
        return line;
    }
    let run = shape(shaper, source, &[StyleRun { len, style }]);
    let mut wrapped = Lines::default();
    run.wrap(Some(width.max(1.0)), &mut wrapped);
    Size::new(wrapped.size.w, wrapped.size.h.max(line.h))
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped to the key's range
fn size_q(pixels: f32) -> u16 {
    (pixels * 4.0).round().clamp(1.0, f32::from(u16::MAX)) as u16
}

#[derive(Clone, Copy)]
struct Placed {
    key: GlyphKey,
    x: i32,
    y: i32,
}

impl Placed {
    fn bitmap_origin(self, left: i16, top: i16) -> (i32, i32) {
        (self.x + i32::from(left), self.y - i32::from(top))
    }
}

impl Label {
    pub(super) fn bounds(&self, scale: Size) -> Rect {
        Rect::new(
            self.origin.x * scale.w,
            self.origin.y * scale.h,
            self.layout.size.w * scale.w,
            self.layout.size.h * scale.h,
        )
    }

    #[allow(clippy::cast_possible_truncation)] // origins are integral source pixels
    fn placed(&self) -> impl Iterator<Item = Placed> + '_ {
        let x = self.origin.x as i32;
        let y = self.origin.y as i32;
        self.layout.glyphs.iter().map(move |&glyph| Placed {
            x: x + glyph.x,
            y: y + glyph.y,
            ..glyph
        })
    }

    #[allow(clippy::cast_precision_loss)] // source and device coordinates are small
    pub(super) fn preview(
        &self,
        builder: &mut ChunkBuilder,
        atlas: &Atlas,
        synchronous: Option<&dyn Shaper>,
        ink: Rgba,
        scale: Size,
        scratch: &mut Preview,
    ) {
        builder.use_atlas(atlas);
        let epoch = atlas.epoch();
        scratch.0.clear();
        for placed in self.placed() {
            let (slot, entry) = if let Some(shaper) = synchronous {
                atlas.glyph_entry(placed.key, &mut |out| shaper.rasterize(placed.key, out))
            } else if let Some(ReadyGlyph::Slot(slot, entry)) = atlas.glyph_if_ready(placed.key) {
                (slot, entry)
            } else {
                return;
            };
            if entry.w != 0 && entry.h != 0 {
                scratch.0.push((placed, slot, entry));
            }
        }
        // A reset can make every slot from this label stale, but can't
        // put a mixture of old and new slots in a ready-only label.
        if synchronous.is_none() && epoch != atlas.epoch() {
            return;
        }
        for &(placed, slot, entry) in &scratch.0 {
            let (x, y) = placed.bitmap_origin(entry.left, entry.top);
            let rect = Rect::new(
                x as f32 * scale.w,
                y as f32 * scale.h,
                f32::from(entry.w) * scale.w,
                f32::from(entry.h) * scale.h,
            );
            let instance = Instance::image_glyph(rect, slot, Paint::Literal(ink));
            builder.fore(if entry.kind == 1 {
                instance.color_bitmap()
            } else {
                instance
            });
        }
    }

    pub(super) fn raster(&self, layer: &mut Pixmap, shaper: &dyn Shaper, ink: Rgba, scale: Size) {
        let mut bitmap = Bitmap::default();
        let mut rgba = Vec::new();
        let paint = PixmapPaint {
            quality: FilterQuality::Bilinear,
            ..PixmapPaint::default()
        };
        let transform = Transform::from_scale(scale.w, scale.h);
        for placed in self.placed() {
            // A shaper may leave a space untouched. Reuse only the allocation.
            let mut data = std::mem::take(&mut bitmap.data);
            data.clear();
            bitmap = Bitmap {
                data,
                ..Bitmap::default()
            };
            shaper.rasterize(placed.key, &mut bitmap);
            if bitmap.width == 0 || bitmap.height == 0 {
                continue;
            }
            let pixels = if bitmap.color {
                &bitmap.data
            } else {
                rgba.clear();
                rgba.extend(bitmap.data.iter().flat_map(|&coverage| {
                    let alpha = multiply(coverage, ink.a);
                    [
                        multiply(ink.r, alpha),
                        multiply(ink.g, alpha),
                        multiply(ink.b, alpha),
                        alpha,
                    ]
                }));
                &rgba
            };
            let Some(glyph) =
                PixmapRef::from_bytes(pixels, u32::from(bitmap.width), u32::from(bitmap.height))
            else {
                continue;
            };
            let (x, y) = placed.bitmap_origin(bitmap.left, bitmap.top);
            layer.draw_pixmap(x, y, glyph, &paint, transform, None);
        }
    }
}

fn multiply(a: u8, b: u8) -> u8 {
    u8::try_from((u16::from(a) * u16::from(b) + 127) / 255).expect("product fits a channel")
}
#[cfg(test)]
mod tests {
    use super::*;
    use ev_draw::arena::{Arena, HeapBlocks};
    use ev_draw::text::{FixedShaper, FontId};

    fn label(shaper: &dyn Shaper, source: &str) -> Label {
        let ink = Rgba::new(240, 50, 50, 255);
        let style = TextStyle {
            font: FontId(0),
            size: 16.0,
            line_height: 20.0,
            paint: Paint::Literal(ink),
            underline: false,
            strike: false,
            background: None,
        };
        Label {
            origin: Point::default(),
            layout: Arc::new(Layout::new(shaper, style, source, 100.0).unwrap()),
        }
    }

    #[test]
    fn cold_canvas_ink_waits_for_the_current_warm_job() {
        let shaper: Arc<dyn Shaper> = Arc::new(FixedShaper);
        let label = label(&*shaper, "AA");
        let atlas = Atlas::new(64);
        let arena = Arena::new(Arc::new(HeapBlocks::new()), 1 << 14);
        let draw = || {
            let mut builder = ChunkBuilder::new();
            label.preview(
                &mut builder,
                &atlas,
                None,
                Rgba::new(240, 50, 50, 255),
                Size::new(1.0, 1.0),
                &mut Preview::default(),
            );
            builder
                .finish(Size::new(100.0, 20.0), &arena)
                .instance_count()
        };
        let mut warm = Warm::default();
        let labels = || std::iter::once(&*label.layout);
        assert_eq!(draw(), 0);
        assert_eq!(atlas.stats().misses, 0, "paint cannot rasterize");
        let old = warm.request(&atlas, &shaper, labels()).unwrap();
        warm.keys_changed();
        assert!(
            warm.request(&atlas, &shaper, labels()).is_none(),
            "one reserved job"
        );
        assert!(!warm.complete(&old.run(), atlas.epoch()));
        assert_eq!(atlas.stats().misses, 0, "canceled glyphs never ran");
        let current = warm.request(&atlas, &shaper, labels()).unwrap();
        let unique = label
            .layout
            .glyphs
            .iter()
            .map(|glyph| glyph.key)
            .collect::<FxHashSet<_>>();
        assert!(warm.complete(&current.run(), atlas.epoch()));
        assert_eq!(atlas.stats().misses, u64::try_from(unique.len()).unwrap());
        assert_eq!(draw(), 2);
        assert!(warm.request(&atlas, &shaper, labels()).is_none());
    }

    #[test]
    fn canvas_atlas_eviction_retries_once() {
        let shaper: Arc<dyn Shaper> = Arc::new(FixedShaper);
        let label = label(&*shaper, "AB");
        let atlas = Atlas::with_page_limit(16, 1);
        let labels = || std::iter::once(&*label.layout);
        let mut warm = Warm::default();
        for expected_epoch in 1..=2 {
            let job = warm.request(&atlas, &shaper, labels()).unwrap();
            let reply = job.run();
            assert_eq!(atlas.epoch(), expected_epoch);
            assert!(warm.complete(&reply, atlas.epoch()));
            assert_eq!(warm.synchronous(), expected_epoch == 2);
        }
        assert!(warm.request(&atlas, &shaper, labels()).is_none());
    }

    #[test]
    fn canvas_glyphs_oversized_for_the_atlas_select_synchronous_preview() {
        let shaper: Arc<dyn Shaper> = Arc::new(FixedShaper);
        let label = label(&*shaper, "AA");
        let atlas = Atlas::new(8);
        let labels = || std::iter::once(&*label.layout);
        // The main text renderer may already have looked up this key. A
        // persistent unplaceable entry must not look like no-ink whitespace.
        atlas.glyph(label.layout.glyphs[0].key, &mut |bitmap| {
            shaper.rasterize(label.layout.glyphs[0].key, bitmap);
        });
        let mut warm = Warm::default();
        assert!(warm.request(&atlas, &shaper, labels()).is_none());
        assert!(warm.synchronous());
    }
}
