//! One image-space layout for a label's selection, preview and PNG.

use std::sync::Arc;

use ev_draw::atlas::{Atlas, Bitmap, GlyphKey};
use ev_draw::chunk::ChunkBuilder;
use ev_draw::color::{Paint, Rgba};
use ev_draw::geom::{Point, Rect, Size};
use ev_draw::instance::Instance;
use ev_draw::text::{Lines, Shaper, StyleRun, TextStyle, shape};
use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, PixmapRef, Transform};

pub(super) const MAX_BYTES: usize = 512;
pub(super) const MAX_LINES: usize = 12;
pub(super) const MAX_GLYPHS: usize = 4096;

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
        let shaped = shape(shaper, source, &[StyleRun { len, style }]);
        let mut lines = Lines::default();
        shaped.wrap(Some(width.max(1.0)), &mut lines);
        if lines.lines.len() > MAX_LINES {
            return None;
        }
        let mut glyphs = Vec::with_capacity(shaped.glyphs().len());
        let size_q = size_q(style.size);
        for line in &lines.lines {
            let mut pen = line.left;
            for glyph in &shaped.glyphs()[line.glyphs.start as usize..line.glyphs.end as usize] {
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
            size: lines.size,
        })
    }

    pub(super) fn glyph_count(&self) -> usize {
        self.glyphs.len()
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
        shaper: &dyn Shaper,
        ink: Rgba,
        scale: Size,
    ) {
        builder.use_atlas(atlas);
        // keep annotation glyphs at their image resolution. A window resize
        // only changes their rectangles and cannot cold-rasterize the labels.
        for placed in self.placed() {
            let (slot, entry) = atlas.glyph_entry(placed.key, &mut |out| {
                shaper.rasterize(placed.key, out);
            });
            if entry.w == 0 || entry.h == 0 {
                continue;
            }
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
