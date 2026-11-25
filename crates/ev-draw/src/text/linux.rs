//! Opt-in Linux probe shaper using the same bundled Plex fonts as Desk.
//! Leaves fallback fonts, bidi/caret parity, color glyphs and native IME
//! to later integration work. No filesystem scan or system font mutation.

use rustybuzz::ttf_parser::{GlyphId, OutlineBuilder};
use rustybuzz::{Direction, Face, GlyphBuffer, Script, ShapePlan, UnicodeBuffer};
use std::cell::RefCell;
use std::collections::VecDeque;
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};

use super::{FontError, FontId, FontMetrics, ShapedGlyph, Shaper, StyleRun};
use crate::atlas::{Bitmap, GlyphKey};

// Only immutable packaged faces, default OpenType features, and no
// caller-provided shaping language. A plan is independent of pixel size.
const PLANS: usize = 24;
const RETAINED_INPUT_BYTES: usize = 4096;

#[derive(Clone, Copy, Eq, PartialEq)]
struct PlanKey {
    font: FontId,
    direction: Direction,
    script: Option<Script>,
}

#[derive(Default)]
struct Scratch {
    buffer: Option<UnicodeBuffer>,
    plans: VecDeque<(PlanKey, ShapePlan)>,
}

thread_local! {
    // No lock between prepare workers. A large one-off paragraph does
    // not leave a large scratch buffer behind on each worker.
    static SCRATCH: RefCell<Scratch> = const { RefCell::new(Scratch {
        buffer: None,
        plans: VecDeque::new(),
    }) };
}

fn shape_span(face: &Face<'static>, font: FontId, span: &str, mut visit: impl FnMut(&GlyphBuffer)) {
    SCRATCH.with(|cell| {
        let Ok(mut scratch) = cell.try_borrow_mut() else {
            let mut buffer = UnicodeBuffer::new();
            buffer.push_str(span);
            visit(&rustybuzz::shape(face, &[], buffer));
            return;
        };
        let retain = span.len() <= RETAINED_INPUT_BYTES;
        let mut buffer = if retain {
            scratch.buffer.take().unwrap_or_default()
        } else {
            UnicodeBuffer::new()
        };
        buffer.push_str(span);
        buffer.guess_segment_properties();
        let script = buffer.script();
        let key = PlanKey {
            font,
            direction: buffer.direction(),
            script: (script != rustybuzz::script::UNKNOWN).then_some(script),
        };
        if let Some(at) = scratch.plans.iter().position(|(plan, _)| *plan == key) {
            let matching = scratch.plans.remove(at).expect("matching shape plan");
            scratch.plans.push_front(matching);
        } else {
            if scratch.plans.len() == PLANS {
                scratch.plans.pop_back();
            }
            scratch.plans.push_front((
                key,
                ShapePlan::new(face, key.direction, key.script, None, &[]),
            ));
        }
        let result = rustybuzz::shape_with_plan(face, &scratch.plans[0].1, buffer);
        visit(&result);
        if retain {
            scratch.buffer = Some(result.clear());
        }
    });
}

/// Bundled text backend for Linux Desk's headless render bring-up.
pub struct LinuxShaper {
    faces: Vec<Face<'static>>,
    reuse_shape_plans: bool,
}

impl Default for LinuxShaper {
    fn default() -> Self {
        Self::new()
    }
}

impl LinuxShaper {
    /// Parses the internal bundled faces once; their IDs are fixed by order.
    pub fn new() -> Self {
        Self {
            reuse_shape_plans: false,
            faces: ev_fonts::all()
                .iter()
                .map(|font| Face::from_slice(font.data, 0).expect("invalid bundled Plex face"))
                .collect(),
        }
    }

    /// Opt in to the bounded per-thread shape plan/cache experiment.
    #[must_use]
    pub fn with_plan_reuse(mut self, enabled: bool) -> Self {
        self.reuse_shape_plans = enabled;
        self
    }

    fn face(&self, id: FontId) -> &Face<'static> {
        self.faces.get(usize::from(id.0)).unwrap_or(&self.faces[0])
    }
}

impl Shaper for LinuxShaper {
    fn font(&self, family: &str, weight: u16, italic: bool) -> FontId {
        let family = if family == ev_fonts::MONO || family == "ui-monospace" {
            ev_fonts::MONO
        } else {
            ev_fonts::SANS
        };
        let at = ev_fonts::all()
            .iter()
            .enumerate()
            .filter(|(_, font)| font.family == family)
            .min_by_key(|(_, font)| {
                (
                    font.italic != italic,
                    font.weight.abs_diff(weight),
                    std::cmp::Reverse(font.weight),
                )
            })
            .map_or(0, |(index, _)| index);
        FontId(u16::try_from(at).expect("bundled face index"))
    }

    fn register(&self, bytes: &'static [u8]) -> Result<(), FontError> {
        if ev_fonts::all().iter().any(|font| font.data == bytes) {
            Ok(())
        } else {
            Err(FontError(
                "Linux render probe only supports bundled Plex faces".into(),
            ))
        }
    }

    fn metrics(&self, font: FontId) -> FontMetrics {
        let face = self.face(font);
        let em = f32::from(face.as_ref().units_per_em());
        FontMetrics {
            ascent: f32::from(face.ascender()) / em,
            descent: -f32::from(face.descender()) / em,
            line_gap: f32::from(face.line_gap()) / em,
        }
    }

    #[allow(clippy::cast_precision_loss)] // font units are bounded by the font's em and size
    fn shape(&self, text: &str, runs: &[StyleRun], out: &mut Vec<ShapedGlyph>) {
        let mut start = 0;
        for (run_no, run) in runs.iter().enumerate() {
            let end = start + run.len as usize;
            let Some(span) = text.get(start..end) else {
                break;
            };
            let (Ok(run_no), Ok(base)) = (u16::try_from(run_no), u32::try_from(start)) else {
                break;
            };
            if !span.is_empty() {
                let face = self.face(run.style.font);
                let unit = run.style.size / face.units_per_em() as f32;
                let font = if usize::from(run.style.font.0) < self.faces.len() {
                    run.style.font
                } else {
                    FontId(0)
                };
                let mut append = |result: &GlyphBuffer| {
                    out.extend(
                        result
                            .glyph_infos()
                            .iter()
                            .zip(result.glyph_positions())
                            .map(|(glyph, pos)| ShapedGlyph {
                                glyph: glyph.glyph_id,
                                font: run.style.font,
                                cluster: base + glyph.cluster,
                                advance: pos.x_advance as f32 * unit,
                                x_offset: pos.x_offset as f32 * unit,
                                y_offset: -(pos.y_offset as f32) * unit,
                                run: run_no,
                            }),
                    );
                };
                if self.reuse_shape_plans {
                    shape_span(face, font, span, append);
                } else {
                    let mut buffer = UnicodeBuffer::new();
                    buffer.push_str(span);
                    append(&rustybuzz::shape(face, &[], buffer));
                }
            }
            start = end;
        }
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)] // font-space bounds fit i32; output checked before narrowing
    fn rasterize(&self, key: GlyphKey, out: &mut Bitmap) {
        out.width = 0;
        out.height = 0;
        out.left = 0;
        out.top = 0;
        out.color = false;
        out.data.clear();
        let (Ok(id), false) = (u16::try_from(key.glyph), key.size_q == 0) else {
            return;
        };
        let face = self.face(key.font);
        let scale = f32::from(key.size_q) / (4.0 * face.units_per_em() as f32);
        let shift = f32::from(key.subpixel.min(3)) / 4.0;
        let mut outline = Outline(PathBuilder::new());
        let Some(bounds) = face.outline_glyph(GlyphId(id), &mut outline) else {
            return;
        };
        let Some(path) = outline.0.finish() else {
            return;
        };
        let left = (f32::from(bounds.x_min) * scale + shift).floor() as i32 - 1;
        let right = (f32::from(bounds.x_max) * scale + shift).ceil() as i32 + 1;
        let top = (f32::from(bounds.y_max) * scale).ceil() as i32 + 1;
        let bottom = (f32::from(bounds.y_min) * scale).floor() as i32 - 1;
        let (width, height) = (right - left, top - bottom);
        if !(1..=1024).contains(&width) || !(1..=1024).contains(&height) {
            return;
        }
        let (Ok(left), Ok(top)) = (i16::try_from(left), i16::try_from(top)) else {
            return;
        };
        let (Ok(w), Ok(h)) = (u16::try_from(width), u16::try_from(height)) else {
            return;
        };
        let Some(mut pixmap) = Pixmap::new(u32::from(w), u32::from(h)) else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color_rgba8(255, 255, 255, 255);
        let tx = Transform::from_row(
            scale,
            0.0,
            0.0,
            -scale,
            shift - f32::from(left),
            f32::from(top),
        );
        pixmap.fill_path(&path, &paint, FillRule::Winding, tx, None);
        out.data
            .extend(pixmap.pixels().iter().map(|pixel| pixel.alpha()));
        (out.width, out.height, out.left, out.top) = (w, h, left, top);
    }
}

struct Outline(PathBuilder);
impl OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.quad_to(x1, y1, x, y);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.0.cubic_to(x1, y1, x2, y2, x, y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;
    use crate::text::TextStyle;

    #[test]
    fn reused_plan_matches_uncached_guessing_across_faces_and_scripts() {
        fn tuple(buffer: &GlyphBuffer) -> Vec<(u32, u32, i32, i32, i32, i32)> {
            buffer
                .glyph_infos()
                .iter()
                .zip(buffer.glyph_positions())
                .map(|(i, p)| {
                    (
                        i.glyph_id,
                        i.cluster,
                        p.x_advance,
                        p.y_advance,
                        p.x_offset,
                        p.y_offset,
                    )
                })
                .collect()
        }

        let shaper = LinuxShaper::new();
        let spans = [
            "office wide",
            "e\u{301}clair",
            "123 --",
            "Καλημέρα",
            "العربية",
            "日本語",
            "a\u{200d}b",
            "🦊",
        ];
        for _ in 0..2 {
            for (at, face) in shaper.faces.iter().enumerate() {
                let font = FontId(u16::try_from(at).unwrap());
                for span in spans {
                    let mut original = UnicodeBuffer::new();
                    original.push_str(span);
                    let wanted = tuple(&rustybuzz::shape(face, &[], original));
                    shape_span(face, font, span, |got| {
                        assert_eq!(tuple(got), wanted, "{span:?}");
                    });
                }
            }
        }
        SCRATCH.with(|s| assert_eq!(s.borrow().plans.len(), PLANS));
    }

    #[test]
    fn plex_faces_keep_stable_metrics_clusters_and_real_masks() {
        let shaper = LinuxShaper::new();
        for font in ev_fonts::all() {
            shaper.register(font.data).unwrap();
        }
        let sans = shaper.font(ev_fonts::SANS, 400, false);
        let mono = shaper.font(ev_fonts::MONO, 400, false);
        assert_ne!(sans, mono);
        assert_ne!(sans, shaper.font(ev_fonts::SANS, 400, true));
        assert!(shaper.metrics(sans).ascent > 0.5);
        let style = TextStyle {
            font: sans,
            size: 16.0,
            line_height: 22.0,
            paint: Rgba::hex(0xffff_ffff).into(),
            underline: false,
            strike: false,
            background: None,
        };
        let text = "Widé here";
        let mut glyphs = Vec::new();
        shaper.shape(
            text,
            &[
                StyleRun { len: 5, style },
                StyleRun {
                    len: 5,
                    style: TextStyle {
                        font: mono,
                        ..style
                    },
                },
            ],
            &mut glyphs,
        );
        assert_eq!(glyphs.first().unwrap().font, sans);
        assert_eq!(glyphs.last().unwrap().font, mono);
        assert!(
            glyphs
                .iter()
                .all(|glyph| text.is_char_boundary(glyph.cluster as usize))
        );
        assert!(glyphs.iter().all(|glyph| glyph.advance.is_finite()));
        let key = GlyphKey {
            font: sans,
            glyph: glyphs[0].glyph,
            size_q: 128,
            subpixel: 0,
        };
        let (mut aligned, mut shifted) = (Bitmap::default(), Bitmap::default());
        shaper.rasterize(key, &mut aligned);
        shaper.rasterize(GlyphKey { subpixel: 3, ..key }, &mut shifted);
        assert_eq!(
            aligned.data.len(),
            usize::from(aligned.width) * usize::from(aligned.height)
        );
        assert!(aligned.data.contains(&0));
        assert!(aligned.data.contains(&255));
        assert!(aligned.data.iter().any(|&c| c > 0 && c < 255));
        assert_ne!(aligned.data, shifted.data);
    }
}
