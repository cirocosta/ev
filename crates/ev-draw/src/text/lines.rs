//! Line breaking for a width, and hit testing on the result.

use std::ops::Range;

use super::shaped::{BREAK_AFTER, Paragraph, SPACE};
use super::{Shaped, ShapedGlyph};
use crate::geom::{Point, Rect, Size};

/// Pen positions that fit within this much of the limit still fit; it
/// absorbs the rounding of summed advances.
const EPSILON: f32 = 1e-3;
/// The width of a caret rectangle, in logical pixels.
const CARET_WIDTH: f32 = 1.0;

/// One laid out line. Positions are relative to the text's origin.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// Indices into [`Shaped::glyphs`].
    pub glyphs: Range<u32>,
    /// The line's bytes, including spaces that hang at its end; the next
    /// line starts where this one ends, except across a newline.
    pub bytes: Range<u32>,
    /// Without the spaces that hang at the end.
    pub width: f32,
    pub top: f32,
    pub baseline: f32,
    pub height: f32,
}

/// The lines of a text for one width. Keep one and pass it to
/// [`Shaped::wrap`] again: its buffer is reused.
#[derive(Clone, Debug, Default)]
pub struct Lines {
    pub lines: Vec<Line>,
    pub size: Size,
}

impl Shaped {
    /// Breaks into lines for `width` (`None` does not wrap). Lines break
    /// after whitespace and after `'-'`, between CJK characters, and inside
    /// a word only when the word alone is wider than `width`. Spaces at a
    /// line's end hang: they do not count against the width. A line always
    /// has at least one glyph, however narrow `width` is.
    pub fn wrap(&self, width: Option<f32>, into: &mut Lines) {
        into.lines.clear();
        let limit = width.unwrap_or(f32::INFINITY);
        let mut top = 0.0f32;
        let mut widest = 0.0f32;
        for p in &self.paragraphs {
            self.wrap_paragraph(p, limit, &mut top, &mut into.lines);
        }
        for line in &into.lines {
            widest = widest.max(line.width);
        }
        into.size = Size::new(widest, top);
    }

    fn wrap_paragraph(&self, p: &Paragraph, limit: f32, top: &mut f32, out: &mut Vec<Line>) {
        let (first, end) = (p.glyphs.start as usize, p.glyphs.end as usize);
        if first == end {
            out.push(self.empty_line(p, *top));
            *top += out.last().map_or(0.0, |l| l.height);
            return;
        }
        let mut start = first;
        let mut pen = 0.0f32;
        // the glyph that would start the next line if this one broke now
        let mut opening: Option<usize> = None;
        let mut i = first;
        while i < end {
            let advance = self.glyphs[i].advance;
            let flags = self.flags[i];
            if flags & SPACE == 0 && i > start && pen + advance > limit + EPSILON {
                let next = match opening {
                    Some(b) if b > start => b,
                    // no opportunity: the word alone is too wide, so break inside it
                    _ => i,
                };
                self.push_line(p, start..next, top, out);
                start = next;
                pen = self.glyphs[start..i].iter().map(|g| g.advance).sum();
                opening = None;
                continue;
            }
            pen += advance;
            if flags & BREAK_AFTER != 0 {
                opening = Some(i + 1);
            }
            i += 1;
        }
        self.push_line(p, start..end, top, out);
    }

    /// A line for a paragraph without glyphs: as tall as the run at its
    /// offset, or the first run.
    fn empty_line(&self, p: &Paragraph, top: f32) -> Line {
        let at = p.bytes.start;
        let run = self
            .runs
            .iter()
            .rfind(|r| r.start <= at)
            .or_else(|| self.runs.first());
        let (height, ascent, descent) = run.map_or((0.0, 0.0, 0.0), |r| {
            (r.style.line_height, r.ascent, r.descent)
        });
        Line {
            glyphs: p.glyphs.clone(),
            bytes: p.bytes.clone(),
            width: 0.0,
            top,
            baseline: top + (height - (ascent + descent)) / 2.0 + ascent,
            height,
        }
    }

    #[allow(clippy::cast_possible_truncation)] // glyph indices fit u32 by construction
    fn push_line(&self, p: &Paragraph, range: Range<usize>, top: &mut f32, out: &mut Vec<Line>) {
        let glyphs = &self.glyphs[range.clone()];
        let mut full = 0.0f32;
        let mut hanging = 0.0f32;
        let (mut height, mut ascent, mut descent) = (0.0f32, 0.0f32, 0.0f32);
        let mut last_run = None;
        for (g, flags) in glyphs.iter().zip(&self.flags[range.clone()]) {
            full += g.advance;
            hanging = if flags & SPACE != 0 {
                hanging + g.advance
            } else {
                0.0
            };
            if last_run != Some(g.run) {
                last_run = Some(g.run);
                let run = &self.runs[usize::from(g.run)];
                height = height.max(run.style.line_height);
                ascent = ascent.max(run.ascent);
                descent = descent.max(run.descent);
            }
        }
        let bytes_end = self
            .glyphs
            .get(range.end)
            .filter(|_| range.end < p.glyphs.end as usize)
            .map_or(p.bytes.end, |g| g.cluster);
        out.push(Line {
            glyphs: range.start as u32..range.end as u32,
            bytes: glyphs[0].cluster..bytes_end,
            width: full - hanging,
            top: *top,
            baseline: *top + (height - (ascent + descent)) / 2.0 + ascent,
            height,
        });
        *top += height;
    }
}

impl Lines {
    /// The byte index nearest to `point` (relative to the text's origin),
    /// for clicks and selection. It is always a cluster boundary. Above or
    /// below the text it clamps to the first or last line; on a line that
    /// wrapped, past its end it stays before the hanging space, so the
    /// caret does not jump to the next line.
    pub fn index_at(&self, shaped: &Shaped, point: Point) -> u32 {
        let Some(last) = self.lines.len().checked_sub(1) else {
            return 0;
        };
        let at = self
            .lines
            .partition_point(|l| l.top + l.height <= point.y)
            .min(last);
        let line = &self.lines[at];
        let glyphs = line_glyphs(shaped, line);
        let Some(final_glyph) = glyphs.last() else {
            return line.bytes.start;
        };
        let mut x = 0.0;
        for g in glyphs {
            if point.x < x + g.advance / 2.0 {
                return g.cluster;
            }
            x += g.advance;
        }
        let wrapped = self
            .lines
            .get(at + 1)
            .is_some_and(|next| next.bytes.start == line.bytes.end);
        if wrapped {
            final_glyph.cluster
        } else {
            line.bytes.end
        }
    }

    /// The caret rectangle before byte `index`. An index inside a cluster
    /// snaps to the cluster's start; one at a wrap point sits at the start
    /// of the next line.
    pub fn caret(&self, shaped: &Shaped, index: u32) -> Rect {
        let index = index.min(shaped.len());
        let at = self
            .lines
            .partition_point(|l| l.bytes.start <= index)
            .saturating_sub(1);
        let Some(line) = self.lines.get(at) else {
            return Rect::new(0.0, 0.0, CARET_WIDTH, 0.0);
        };
        Rect::new(
            x_at(shaped, line, index),
            line.top,
            CARET_WIDTH,
            line.height,
        )
    }

    /// Replaces `out` with one rectangle per line that `range` touches.
    /// Rectangles are relative to the text's origin and cover hanging
    /// spaces when the range does. An empty line inside the range gets a
    /// zero-width rectangle.
    pub fn selection(&self, shaped: &Shaped, range: Range<u32>, out: &mut Vec<Rect>) {
        out.clear();
        let range = range.start..range.end.min(shaped.len());
        if range.start >= range.end {
            return;
        }
        for line in &self.lines {
            if line.bytes.end < range.start {
                continue;
            }
            if line.bytes.start >= range.end {
                break;
            }
            let lo = range.start.max(line.bytes.start);
            let hi = range.end.min(line.bytes.end);
            let empty_line_inside = line.bytes.is_empty() && range.start <= line.bytes.start;
            if lo < hi || empty_line_inside {
                let x0 = x_at(shaped, line, lo);
                let x1 = x_at(shaped, line, hi);
                out.push(Rect::new(x0, line.top, x1 - x0, line.height));
            }
        }
    }
}

fn line_glyphs<'a>(shaped: &'a Shaped, line: &Line) -> &'a [ShapedGlyph] {
    &shaped.glyphs[line.glyphs.start as usize..line.glyphs.end as usize]
}

/// The pen x before byte `index` on `line`: the advance of every cluster
/// that ends at or before it.
fn x_at(shaped: &Shaped, line: &Line, index: u32) -> f32 {
    let glyphs = line_glyphs(shaped, line);
    let mut x = 0.0;
    for (k, g) in glyphs.iter().enumerate() {
        let end = glyphs.get(k + 1).map_or(line.bytes.end, |n| n.cluster);
        if end > index {
            break;
        }
        x += g.advance;
    }
    x
}
