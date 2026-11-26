//! Disposable pixel oracle for the Linux port, not its fast path.
//! Captures solid / rounded quads and the text atlas on a scripted host.

use std::collections::HashMap;
use std::sync::Arc;

use ev_draw::arena::HeapBlocks;
use ev_draw::atlas::{Atlas, AtlasUpdates, SlotEntry};
use ev_draw::color::{Paint, Palette, Rgba};
use ev_draw::frame::{Frame, Slot, Span};
use ev_draw::instance::{GLYPH_IMAGE, Instance, SEGMENT, SOFT};
use ev_draw::render::RenderStats;
use ev_host::{FrameTime, Window};
use ev_ui::Presenter;

use super::packet::Packet;

pub struct Raster {
    blocks: Arc<HeapBlocks>,
    atlas: Atlas,
    packet: Option<Packet>,
    updates: AtlasUpdates,
    pages: HashMap<(u16, u16), Page>,
    glyphs: HashMap<u32, SlotEntry>,
    pub pixels: Vec<u8>,
    pub width: usize,
    pub height: usize,
    pub images_omitted: usize,
    pub segments_drawn: usize,
}

struct Page {
    side: usize,
    bytes: Vec<u8>,
}

impl Raster {
    pub fn new(blocks: Arc<HeapBlocks>, atlas: Atlas, replay: bool) -> Self {
        Self {
            blocks,
            atlas,
            packet: replay.then(Packet::new),
            updates: AtlasUpdates::default(),
            pages: HashMap::new(),
            glyphs: HashMap::new(),
            pixels: Vec::new(),
            width: 0,
            height: 0,
            images_omitted: 0,
            segments_drawn: 0,
        }
    }

    pub fn export(&self, out: impl std::io::Write) -> std::io::Result<()> {
        self.packet
            .as_ref()
            .ok_or_else(|| std::io::Error::other("replay not requested"))?
            .write(
                out,
                self.width,
                self.height,
                self.pages
                    .get(&(0, 0))
                    .map(|p| (p.side, p.bytes.as_slice())),
            )
    }

    fn atlas(&mut self) {
        self.atlas.take_updates(&mut self.updates);
        if self.updates.reset {
            self.glyphs.clear();
            self.pages.clear();
        }
        for page in &self.updates.new_pages {
            let side = usize::from(page.size);
            let bpp = if page.kind == 0 { 1 } else { 4 };
            self.pages.insert(
                (page.kind, page.page),
                Page {
                    side,
                    bytes: vec![0; side * side * bpp],
                },
            );
        }
        for rect in &self.updates.rects {
            let Some(page) = self.pages.get_mut(&(rect.kind, rect.page)) else {
                continue;
            };
            let bpp = if rect.kind == 0 { 1 } else { 4 };
            for y in 0..usize::from(rect.h) {
                let to = (usize::from(rect.x) + page.side * (usize::from(rect.y) + y)) * bpp;
                let len = usize::from(rect.w) * bpp;
                let from = rect.offset + usize::from(rect.stride) * y * bpp;
                page.bytes[to..to + len].copy_from_slice(&self.updates.bytes[from..from + len]);
            }
        }
        self.glyphs.extend(
            self.updates
                .entries
                .iter()
                .map(|(id, entry)| (id.0, *entry)),
        );
    }

    fn spans(&mut self, spans: &[Span], slots: &[Slot], scale: f32, palette: &Palette) {
        for span in spans {
            for item in self.blocks.read(span.range) {
                self.instance(item, slots[span.slot.0 as usize], scale, palette);
            }
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    // keep the reference pixel math together and use conventional geometry names.
    #[allow(clippy::many_single_char_names, clippy::too_many_lines)]
    fn instance(&mut self, item: Instance, slot: Slot, scale: f32, palette: &Palette) {
        let [x, y, w, h] = item.rect;
        let mut low = [x * scale, y * scale];
        let mut span = [w * scale, h * scale];
        let glyph = item.glyph_slot();
        if let Some(packet) = &mut self.packet {
            let entry = glyph.and_then(|id| self.glyphs.get(&id.0));
            if glyph.is_none() || entry.is_some() {
                packet.push(item, slot, entry);
            }
        }
        if glyph.is_some() && item.flags() & GLYPH_IMAGE == 0 {
            low = low.map(|v| (v + 0.5).floor());
            span = span.map(|v| (v + 0.5).floor());
        }
        for (pos, offset) in low.iter_mut().zip(slot.offset) {
            *pos += (offset * scale + 0.5).floor();
        }
        if item.flags() & SEGMENT != 0 {
            self.segments_drawn += 1;
            self.segment(
                low,
                span,
                item.corner_radius() * scale,
                slot.clip.map(|v| v * scale),
                color(item.fill_paint(), palette, slot.opacity),
            );
            return;
        }
        if !(span[0] > 0.0 && span[1] > 0.0) {
            return;
        }
        let [w, h] = span;
        let atlas = glyph
            .and_then(|id| self.glyphs.get(&id.0))
            .and_then(|entry| {
                self.pages
                    .get(&(entry.kind, entry.page))
                    .map(|page| (entry, page))
            });
        if glyph.is_some() && atlas.is_none() {
            return;
        }
        let fill = color(item.fill_paint(), palette, slot.opacity);
        let border = color(item.border_paint(), palette, slot.opacity);
        let [top_radius, bottom_radius] =
            [true, false].map(|top| (item.end_radius(top) * scale).min(w.min(h) * 0.5));
        let border_width = item.border_width() * scale;
        let soft = item.flags() & SOFT != 0;
        let blur = (item.blur() * scale).max(1.0);
        let reach = if glyph.is_some() {
            0.0
        } else if soft {
            blur + 1.0
        } else {
            1.0
        };
        let [cx, cy, cw, ch] = slot.clip.map(|v| v * scale);
        let clip = cw > 0.0 && ch > 0.0;
        let x0 = (low[0] - reach)
            .floor()
            .max(if clip { cx.floor() } else { 0.0 })
            .max(0.0) as usize;
        let y0 = (low[1] - reach)
            .floor()
            .max(if clip { cy.floor() } else { 0.0 })
            .max(0.0) as usize;
        let x1 = (low[0] + w + reach)
            .ceil()
            .min(if clip {
                (cx + cw).ceil()
            } else {
                self.width as f32
            })
            .min(self.width as f32)
            .max(0.0) as usize;
        let y1 = (low[1] + h + reach)
            .ceil()
            .min(if clip {
                (cy + ch).ceil()
            } else {
                self.height as f32
            })
            .min(self.height as f32)
            .max(0.0) as usize;
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            for x in x0..x1 {
                let px = x as f32 + 0.5;
                if clip && (px < cx || py < cy || px >= cx + cw || py >= cy + ch) {
                    continue;
                }
                let u = px - low[0];
                let v = py - low[1];
                let source = if let Some((entry, page)) = atlas {
                    if entry.w == 0 || entry.h == 0 || u < 0.0 || v < 0.0 || u >= w || v >= h {
                        continue;
                    }
                    let sx = ((u / w * f32::from(entry.w)) as usize).min(usize::from(entry.w) - 1)
                        + usize::from(entry.x);
                    let sy = ((v / h * f32::from(entry.h)) as usize).min(usize::from(entry.h) - 1)
                        + usize::from(entry.y);
                    let at = sy * page.side + sx;
                    if entry.kind == 0 {
                        fill.map(|c| c * f32::from(page.bytes[at]) / 255.0)
                    } else {
                        std::array::from_fn(|i| {
                            f32::from(page.bytes[at * 4 + i]) * slot.opacity / 255.0
                        })
                    }
                } else {
                    let dx = (u - w / 2.0).abs();
                    let dy = v - h / 2.0;
                    let radius = if dy < 0.0 { top_radius } else { bottom_radius };
                    let sdf = |half_w: f32, half_h: f32, r: f32| {
                        let a = dx - (half_w - r);
                        let b = dy.abs() - (half_h - r);
                        a.max(0.0).hypot(b.max(0.0)) + a.max(b).min(0.0) - r
                    };
                    if soft {
                        let t = ((sdf(w / 2.0, h / 2.0, radius) + blur / 2.0) / (blur * 1.5))
                            .clamp(0.0, 1.0);
                        fill.map(|c| c * (1.0 - t * t * (3.0 - 2.0 * t)))
                    } else if top_radius > 0.0 || bottom_radius > 0.0 || border_width > 0.0 {
                        let c = (0.5 - sdf(w / 2.0, h / 2.0, radius)).clamp(0.0, 1.0);
                        if border_width > 0.0 {
                            let inner = if w / 2.0 > border_width && h / 2.0 > border_width {
                                (0.5 - sdf(
                                    w / 2.0 - border_width,
                                    h / 2.0 - border_width,
                                    (radius - border_width).max(0.0),
                                ))
                                .clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            std::array::from_fn(|i| {
                                (border[i] * (1.0 - inner) + fill[i] * inner) * c
                            })
                        } else {
                            fill.map(|v| v * c)
                        }
                    } else {
                        let c = (w / 2.0 - dx + 0.5).clamp(0.0, 1.0)
                            * (h / 2.0 - dy.abs() + 0.5).clamp(0.0, 1.0);
                        fill.map(|v| v * c)
                    }
                };
                if source[3] > 0.0 {
                    let at = (y * self.width + x) * 4;
                    blend(&mut self.pixels[at..at + 4], source);
                }
            }
        }
    }
    // The CPU reference deliberately uses point-to-line distance, not the
    // GPU's oriented geometry/SDF implementation.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    fn segment(
        &mut self,
        [x, y]: [f32; 2],
        [dx, dy]: [f32; 2],
        radius: f32,
        [cx, cy, cw, ch]: [f32; 4],
        fill: [f32; 4],
    ) {
        let distance_sq = dx * dx + dy * dy;
        if radius <= 0.0 || !distance_sq.is_finite() || !x.is_finite() || !y.is_finite() {
            return;
        }
        let reach = radius + 1.0;
        let lo = |a: f32, d: f32| ((a + d.min(0.0) - reach).floor().max(0.0)) as usize;
        let hi = |a: f32, d: f32, max: usize| {
            ((a + d.max(0.0) + reach).ceil().clamp(0.0, max as f32)) as usize
        };
        for j in lo(y, dy)..hi(y, dy, self.height) {
            let py = j as f32 + 0.5;
            for i in lo(x, dx)..hi(x, dx, self.width) {
                let px = i as f32 + 0.5;
                if cw > 0.0 && ch > 0.0 && (px < cx || px >= cx + cw || py < cy || py >= cy + ch) {
                    continue;
                }
                let t = if distance_sq > 0.0 {
                    (((px - x) * dx + (py - y) * dy) / distance_sq).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let coverage =
                    (0.5 + radius - (px - x - dx * t).hypot(py - y - dy * t)).clamp(0.0, 1.0);
                if coverage > 0.0 {
                    let at = (j * self.width + i) * 4;
                    blend(&mut self.pixels[at..at + 4], fill.map(|c| c * coverage));
                }
            }
        }
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn blend(pixels: &mut [u8], source: [f32; 4]) {
    let rest = 1.0 - source[3];
    for (dst, c) in pixels.iter_mut().zip(source) {
        *dst = ((c + f32::from(*dst) / 255.0 * rest) * 255.0)
            .round()
            .clamp(0.0, 255.0) as u8;
    }
}

fn color(paint: Paint, palette: &Palette, opacity: f32) -> [f32; 4] {
    let (Rgba { r, g, b, a }, factor) = match paint {
        Paint::Literal(rgba) => (rgba, opacity),
        Paint::Indexed { index, alpha } => (palette.get(index), opacity * f32::from(alpha) / 255.0),
    };
    let a = f32::from(a) * factor / 255.0;
    [
        f32::from(r) * a / 255.0,
        f32::from(g) * a / 255.0,
        f32::from(b) * a / 255.0,
        a,
    ]
}

impl Presenter for Raster {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn present(
        &mut self,
        frame: &Frame,
        palette: &Palette,
        _: &mut dyn Window,
        _: &FrameTime,
    ) -> RenderStats {
        let scale = frame.scale().0;
        self.width = (frame.size().w * scale).round().clamp(1.0, 4096.0) as usize;
        self.height = (frame.size().h * scale).round().clamp(1.0, 4096.0) as usize;
        self.atlas();
        self.pixels.resize(self.width * self.height * 4, 0);
        let c = frame.clear();
        self.pixels
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .for_each(|p| *p = [c.r, c.g, c.b, c.a]);
        let slots = frame.slots();
        self.images_omitted = frame.image_draws().len();
        if let Some(packet) = &mut self.packet {
            packet.begin(palette, c, scale, self.images_omitted);
        }
        self.segments_drawn = 0;
        for layer in frame.layers() {
            self.spans(layer.back, slots, scale, palette);
            for &(item, slot) in layer.mid {
                self.instance(item, slots[slot.0 as usize], scale, palette);
            }
            self.spans(layer.fore, slots, scale, palette);
            for &(item, slot) in layer.over {
                self.instance(item, slots[slot.0 as usize], scale, palette);
            }
        }
        RenderStats::default()
    }
}
