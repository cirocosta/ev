//! Shaping a whole text: the width-independent half of layout.

use std::ops::Range;

use super::chars::is_cjk;
use super::{ShapedGlyph, Shaper, StyleRun, TextStyle};

/// A line may break after this glyph.
pub(super) const BREAK_AFTER: u8 = 1;
/// The glyph is whitespace; at a line's end it hangs.
pub(super) const SPACE: u8 = 2;

/// A style run with the metrics of its font at its size, and where it
/// starts, so line breaking needs no shaper.
pub(super) struct RunInfo {
    pub start: u32,
    pub len: u32,
    pub style: TextStyle,
    pub ascent: f32,
    pub descent: f32,
}

/// One `'\n'`-separated paragraph.
pub(super) struct Paragraph {
    pub glyphs: Range<u32>,
    /// Without the newline.
    pub bytes: Range<u32>,
}

/// The width-independent result of shaping a whole text. Immutable; share
/// it with `Arc` and break lines for any width with [`Shaped::wrap`].
pub struct Shaped {
    pub(super) glyphs: Vec<ShapedGlyph>,
    /// Parallel to `glyphs`: `BREAK_AFTER` and `SPACE`.
    pub(super) flags: Vec<u8>,
    pub(super) paragraphs: Vec<Paragraph>,
    pub(super) runs: Vec<RunInfo>,
    width: f32,
    len: u32,
}

impl Shaped {
    /// The glyphs of every paragraph, in order.
    pub fn glyphs(&self) -> &[ShapedGlyph] {
        &self.glyphs
    }

    /// The style of run `run` (a glyph's `run` field).
    pub fn style(&self, run: u16) -> &TextStyle {
        &self.runs[usize::from(run)].style
    }

    /// The text's length in bytes.
    pub fn len(&self) -> u32 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The width of the widest paragraph without wrapping.
    pub fn width(&self) -> f32 {
        self.width
    }
}

/// Shapes `text`, a whole text whose paragraphs end at `'\n'`, with `runs`
/// that cover it exactly.
#[allow(clippy::cast_possible_truncation)] // texts are below 4 GiB, runs below 65536
pub fn shape(shaper: &dyn Shaper, text: &str, runs: &[StyleRun]) -> Shaped {
    debug_assert_eq!(
        runs.iter().map(|r| r.len as usize).sum::<usize>(),
        text.len(),
        "style runs must cover the text exactly"
    );
    let mut start = 0;
    let infos: Vec<RunInfo> = runs
        .iter()
        .map(|run| {
            let metrics = shaper.metrics(run.style.font);
            let info = RunInfo {
                start,
                len: run.len,
                style: run.style,
                ascent: metrics.ascent * run.style.size,
                descent: metrics.descent * run.style.size,
            };
            start += run.len;
            info
        })
        .collect();

    let mut glyphs = Vec::with_capacity(text.len());
    let mut paragraphs = Vec::new();
    let mut scratch = (Vec::new(), Vec::new());
    let mut offset = 0;
    for paragraph in text.split('\n') {
        let end = offset + paragraph.len();
        let first = glyphs.len();
        if text.len() == paragraph.len() {
            shaper.shape(paragraph, runs, &mut glyphs);
        } else {
            let (clipped, ids): &mut (Vec<StyleRun>, Vec<u16>) = &mut scratch;
            clip_runs(&infos, offset as u32..end as u32, clipped, ids);
            shaper.shape(paragraph, clipped, &mut glyphs);
            for glyph in &mut glyphs[first..] {
                glyph.cluster += offset as u32;
                glyph.run = ids
                    .get(usize::from(glyph.run))
                    .copied()
                    .unwrap_or(glyph.run);
            }
        }
        paragraphs.push(Paragraph {
            glyphs: first as u32..glyphs.len() as u32,
            bytes: offset as u32..end as u32,
        });
        offset = end + 1;
    }

    let mut flags = Vec::with_capacity(glyphs.len());
    let mut width = 0.0f32;
    for p in &paragraphs {
        let mut line = 0.0;
        for glyph in &glyphs[p.glyphs.start as usize..p.glyphs.end as usize] {
            line += glyph.advance;
            let c = text[glyph.cluster as usize..].chars().next().unwrap_or(' ');
            let mut f = 0;
            if c.is_whitespace() {
                f |= SPACE | BREAK_AFTER;
            } else if c == '-' || is_cjk(c) {
                f |= BREAK_AFTER;
            }
            flags.push(f);
        }
        width = width.max(line);
    }
    Shaped {
        glyphs,
        flags,
        paragraphs,
        runs: infos,
        width,
        len: text.len() as u32,
    }
}

/// The part of each run inside `bytes`, with the global index of each.
fn clip_runs(runs: &[RunInfo], bytes: Range<u32>, out: &mut Vec<StyleRun>, ids: &mut Vec<u16>) {
    out.clear();
    ids.clear();
    for (i, run) in runs.iter().enumerate() {
        let lo = run.start.max(bytes.start);
        let hi = (run.start + run.len).min(bytes.end);
        if lo < hi {
            out.push(StyleRun {
                len: hi - lo,
                style: run.style,
            });
            ids.push(u16::try_from(i).unwrap_or(u16::MAX));
        }
    }
}
