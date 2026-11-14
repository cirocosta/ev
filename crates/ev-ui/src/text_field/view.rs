//! A field's layout: its text shaped and wrapped by paragraph, and every
//! question geometry answers (where a caret is, which index a point is
//! over, where a visual line ends, what a selection covers).
//!
//! Each `'\n'`-separated paragraph is shaped on its own and kept with its
//! lines, its height and its distance from the top. A change of the text
//! compares the paragraphs of the new text with the old ones from both
//! ends, by a hash of their content, and shapes only the ones between: typing
//! in a 64 KiB draft re-shapes one paragraph and re-wraps it, and the
//! pass that finds it costs one scan of the text (splitting and hashing),
//! not shaping. A new width re-wraps every paragraph (a resize, not
//! typing); a new style shapes them all.
//!
//! Only the paragraphs in view are given to the toolkit as labels, so the
//! retained chunk and the glyph work do not grow with the draft either.
//!
//! Limits: one paragraph of 64 KiB without a newline is shaped whole on
//! every keystroke; left-to-right text only.

use std::hash::Hasher;
use std::ops::Range;
use std::sync::Arc;

use ev_draw::geom::{Point, Rect};
use ev_draw::text::{Affinity, Lines, Shaped, Shaper, StyleRun, TextStyle, shape};
use rustc_hash::FxHasher;

use super::buffer::Buffer;

/// One paragraph, shaped and wrapped.
#[derive(Clone)]
pub(crate) struct Para {
    /// Byte offset in the text.
    pub start: usize,
    /// Bytes, without the newline.
    pub len: usize,
    key: u64,
    pub shaped: Arc<Shaped>,
    pub lines: Arc<Lines>,
    /// Distance from the top of the text.
    pub top: f32,
    pub height: f32,
    /// Names these glyphs and lines: a new number whenever either changes.
    pub generation: u64,
}

/// What the last `ensure` did, for the frame counters.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Work {
    pub shaped: u32,
    pub wrapped: u32,
}

struct Built {
    rev: u64,
    style: TextStyle,
    width: Option<f32>,
}

/// The paragraphs of a field's text.
#[derive(Default)]
pub(crate) struct Layout {
    paras: Vec<Para>,
    built: Option<Built>,
    total: f32,
    next_generation: u64,
    /// The splits of the new text, reused between passes.
    splits: Vec<(usize, usize, u64)>,
}

/// What a field gives the painter: where the selection and the caret go,
/// in the viewport's content coordinates.
#[derive(Clone, Debug)]
pub(crate) struct FieldOverlay {
    /// The viewport node, whose unit the rectangles live in.
    pub viewport: crate::Id,
    /// A range of the interaction's rectangle buffer.
    pub rects: Range<u32>,
    pub caret: Option<Rect>,
    pub selection: ev_draw::color::Paint,
    pub caret_paint: ev_draw::color::Paint,
    /// The width the lines were wrapped to; `None` for a field that does
    /// not wrap. A different width of the viewport asks for a frame.
    pub wrapped_to: Option<f32>,
    pub wraps: bool,
}

fn same_width(a: Option<f32>, b: Option<f32>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.to_bits() == b.to_bits(),
        _ => false,
    }
}

fn key_of(text: &str, comp: Option<(usize, usize)>) -> u64 {
    let mut h = FxHasher::default();
    h.write(text.as_bytes());
    h.write_usize(text.len());
    match comp {
        Some((a, b)) => {
            h.write_usize(a + 1);
            h.write_usize(b);
        }
        None => h.write_usize(0),
    }
    h.finish()
}

impl Layout {
    pub fn paras(&self) -> &[Para] {
        &self.paras
    }

    /// The height of all the text.
    pub fn height(&self) -> f32 {
        self.total
    }

    /// Whether the paragraphs are those of `rev` at this width and style.
    pub fn is_current(&self, rev: u64, style: &TextStyle, width: Option<f32>) -> bool {
        self.built
            .as_ref()
            .is_some_and(|b| b.rev == rev && b.style == *style && same_width(b.width, width))
    }

    fn generation(&mut self) -> u64 {
        self.next_generation += 1;
        self.next_generation
    }

    fn shape_para(
        shaper: &dyn Shaper,
        text: &str,
        comp: Option<(usize, usize)>,
        style: &TextStyle,
    ) -> Shaped {
        let marked = TextStyle {
            underline: true,
            ..*style
        };
        let run = |len: usize, style: TextStyle| StyleRun {
            len: u32::try_from(len).unwrap_or(u32::MAX),
            style,
        };
        let mut runs = [run(0, *style); 3];
        let mut n = 0;
        match comp {
            Some((a, b)) if a < b => {
                for (len, style) in [(a, *style), (b - a, marked), (text.len() - b, *style)] {
                    if len > 0 {
                        runs[n] = run(len, style);
                        n += 1;
                    }
                }
            }
            _ => {
                runs[0] = run(text.len(), *style);
                n = 1;
            }
        }
        shape(shaper, text, &runs[..n])
    }

    /// Brings the paragraphs up to date with the buffer. Returns what it
    /// shaped and wrapped; nothing when nothing changed.
    pub fn ensure(
        &mut self,
        buf: &Buffer,
        rev: u64,
        style: &TextStyle,
        width: Option<f32>,
        shaper: &dyn Shaper,
    ) -> Work {
        if self.is_current(rev, style, width) {
            return Work::default();
        }
        let mut work = Work::default();
        let restyled = self.built.as_ref().is_none_or(|b| b.style != *style);
        let rewrap = self
            .built
            .as_ref()
            .is_none_or(|b| !same_width(b.width, width));
        let text = buf.text.as_str();
        let comp = buf.comp.clone().filter(|c| c.start < c.end);

        self.splits.clear();
        let mut start = 0;
        for line in text.split('\n') {
            let rel = comp.as_ref().and_then(|c| {
                let (lo, hi) = (c.start.max(start), c.end.min(start + line.len()));
                (lo < hi).then_some((lo - start, hi - start))
            });
            self.splits.push((start, line.len(), key_of(line, rel)));
            start += line.len() + 1;
        }
        let new = &self.splits;
        let old = &self.paras;
        let (mut prefix, mut suffix) = (0, 0);
        if !restyled {
            let same = |o: &Para, n: &(usize, usize, u64)| o.key == n.2 && o.len == n.1;
            while prefix < old.len().min(new.len()) && same(&old[prefix], &new[prefix]) {
                prefix += 1;
            }
            while suffix < old.len().min(new.len()) - prefix
                && same(&old[old.len() - 1 - suffix], &new[new.len() - 1 - suffix])
            {
                suffix += 1;
            }
        }

        let splits = std::mem::take(&mut self.splits);
        let old = std::mem::take(&mut self.paras);
        let mut paras = Vec::with_capacity(splits.len());
        for (k, &(start, len, key)) in splits.iter().enumerate() {
            let from_old = if k < prefix {
                Some(k)
            } else if k >= splits.len() - suffix {
                Some(old.len() - (splits.len() - k))
            } else {
                None
            };
            if let Some(from) = from_old {
                let mut p = old[from].clone();
                p.start = start;
                if rewrap {
                    let mut lines = Lines::default();
                    p.shaped.wrap(width, &mut lines);
                    p.lines = Arc::new(lines);
                    p.generation = self.generation();
                    work.wrapped += 1;
                }
                paras.push(p);
                continue;
            }
            let body = &text[start..start + len];
            let rel = comp.as_ref().and_then(|c| {
                let (lo, hi) = (c.start.max(start), c.end.min(start + len));
                (lo < hi).then_some((lo - start, hi - start))
            });
            let glyphs = Self::shape_para(shaper, body, rel, style);
            let mut lines = Lines::default();
            glyphs.wrap(width, &mut lines);
            work.shaped += 1;
            work.wrapped += 1;
            paras.push(Para {
                start,
                len,
                key,
                shaped: Arc::new(glyphs),
                lines: Arc::new(lines),
                top: 0.0,
                height: 0.0,
                generation: self.generation(),
            });
        }
        self.splits = splits;
        let mut top = 0.0f32;
        for p in &mut paras {
            p.top = top;
            p.height = p.lines.size.h;
            top += p.height;
        }
        self.total = top;
        self.paras = paras;
        self.built = Some(Built {
            rev,
            style: *style,
            width,
        });
        work
    }

    /// The paragraph that `at` belongs to: the one it is in or the end of.
    pub fn para_of(&self, at: usize) -> usize {
        self.paras
            .partition_point(|p| p.start <= at)
            .saturating_sub(1)
    }

    /// The paragraphs that touch the rows `from..from + height`.
    pub fn visible(&self, from: f32, height: f32) -> Range<usize> {
        let first = self.paras.partition_point(|p| p.top + p.height <= from);
        let last = self.paras.partition_point(|p| p.top < from + height);
        let first = first.min(self.paras.len().saturating_sub(1));
        first..last.max(first + 1).min(self.paras.len())
    }

    /// The caret rectangle before `at`, in text coordinates (1 px wide).
    pub fn caret(&self, at: usize, affinity: Affinity) -> Rect {
        let Some(p) = self.paras.get(self.para_of(at)) else {
            return Rect::new(0.0, 0.0, 1.0, 0.0);
        };
        let local = u32::try_from(at.saturating_sub(p.start)).unwrap_or(u32::MAX);
        let r = p.lines.caret(&p.shaped, local, affinity);
        Rect::new(r.x, r.y + p.top, r.w, r.h)
    }

    /// The index nearest to a point in text coordinates.
    pub fn index_at(&self, point: Point) -> (usize, Affinity) {
        let Some(last) = self.paras.len().checked_sub(1) else {
            return (0, Affinity::Downstream);
        };
        let k = self
            .paras
            .partition_point(|p| p.top + p.height <= point.y)
            .min(last);
        let p = &self.paras[k];
        let (local, affinity) = p
            .lines
            .index_at(&p.shaped, Point::new(point.x, point.y - p.top));
        (p.start + local as usize, affinity)
    }

    /// The visual line holding `at`: its paragraph and its number in it.
    fn locate(&self, at: usize, affinity: Affinity) -> Option<(usize, usize)> {
        let k = self.para_of(at);
        let p = self.paras.get(k)?;
        let local = at.saturating_sub(p.start);
        let lines = &p.lines.lines;
        let mut j = lines
            .partition_point(|l| l.bytes.start as usize <= local)
            .saturating_sub(1);
        if affinity == Affinity::Upstream
            && j > 0
            && lines[j].bytes.start as usize == local
            && lines[j - 1].bytes.end as usize == local
        {
            j -= 1;
        }
        Some((k, j))
    }

    /// The start or the end of the visual line holding `at`, and the
    /// affinity that keeps the caret on that line.
    pub fn line_edge(&self, at: usize, affinity: Affinity, end: bool) -> (usize, Affinity) {
        let Some((k, j)) = self.locate(at, affinity) else {
            return (at, affinity);
        };
        let p = &self.paras[k];
        let line = &p.lines.lines[j];
        if !end {
            return (p.start + line.bytes.start as usize, Affinity::Downstream);
        }
        let wrapped = p
            .lines
            .lines
            .get(j + 1)
            .is_some_and(|n| n.bytes.start == line.bytes.end);
        let side = if wrapped {
            Affinity::Upstream
        } else {
            Affinity::Downstream
        };
        (p.start + line.bytes.end as usize, side)
    }

    /// One visual line up or down at `x`; `None` past the first or last
    /// line.
    pub fn vertical(
        &self,
        at: usize,
        affinity: Affinity,
        down: bool,
        x: f32,
    ) -> Option<(usize, Affinity)> {
        let (k, j) = self.locate(at, affinity)?;
        let (k, j) = if down {
            if j + 1 < self.paras[k].lines.lines.len() {
                (k, j + 1)
            } else if k + 1 < self.paras.len() {
                (k + 1, 0)
            } else {
                return None;
            }
        } else if j > 0 {
            (k, j - 1)
        } else if k > 0 {
            (k - 1, self.paras[k - 1].lines.lines.len() - 1)
        } else {
            return None;
        };
        let p = &self.paras[k];
        let line = &p.lines.lines[j];
        let (local, affinity) = p
            .lines
            .index_at(&p.shaped, Point::new(x, line.top + line.height / 2.0));
        Some((p.start + local as usize, affinity))
    }

    /// Replaces `out` with the rectangles that `range` covers in the
    /// paragraphs of `visible`, in text coordinates. A newline inside the
    /// range adds `newline` pixels at its line's end.
    pub fn selection(
        &self,
        range: Range<usize>,
        visible: Range<usize>,
        newline: f32,
        out: &mut Vec<Rect>,
        one: &mut Vec<Rect>,
    ) {
        out.clear();
        if range.is_empty() {
            return;
        }
        for p in &self.paras[visible] {
            let end = p.start + p.len;
            if range.end <= p.start || range.start > end {
                continue;
            }
            let lo = u32::try_from(range.start.max(p.start) - p.start).unwrap_or(u32::MAX);
            let hi = u32::try_from(range.end.min(end) - p.start).unwrap_or(u32::MAX);
            p.lines.selection(&p.shaped, lo..hi, one);
            out.extend(one.iter().map(|r| Rect::new(r.x, r.y + p.top, r.w, r.h)));
            if range.end > end && range.start <= end {
                let last = p.lines.caret(
                    &p.shaped,
                    u32::try_from(p.len).unwrap_or(u32::MAX),
                    Affinity::Downstream,
                );
                out.push(Rect::new(last.x, last.y + p.top, newline, last.h));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ev_draw::color::Paint;
    use ev_draw::text::{FixedShaper, FontId};

    use super::*;

    fn style() -> TextStyle {
        TextStyle {
            font: FontId(0),
            size: 10.0,
            line_height: 14.0,
            paint: Paint::indexed(3),
            underline: false,
            strike: false,
            background: None,
        }
    }

    fn buf(text: &str) -> Buffer {
        Buffer {
            text: text.to_owned(),
            ..Buffer::default()
        }
    }

    #[test]
    fn an_edit_reshapes_only_its_paragraph() {
        let mut layout = Layout::default();
        let text = "alpha\nbeta\ngamma\ndelta";
        let work = layout.ensure(&buf(text), 1, &style(), Some(200.0), &FixedShaper);
        assert_eq!(work.shaped, 4);
        let edited = "alpha\nbeta!\ngamma\ndelta";
        let work = layout.ensure(&buf(edited), 2, &style(), Some(200.0), &FixedShaper);
        assert_eq!(work.shaped, 1);
        let starts: Vec<usize> = layout.paras().iter().map(|p| p.start).collect();
        assert_eq!(starts, vec![0, 6, 12, 18]);
        // a newline splits one paragraph in two: two are shaped
        let split = "alpha\nbe\nta!\ngamma\ndelta";
        let work = layout.ensure(&buf(split), 3, &style(), Some(200.0), &FixedShaper);
        assert_eq!(work.shaped, 2);
        assert_eq!(layout.paras().len(), 5);
        // a new width wraps again and shapes nothing
        let work = layout.ensure(&buf(split), 3, &style(), Some(20.0), &FixedShaper);
        assert_eq!(work.shaped, 0);
        assert_eq!(work.wrapped, 5);
        assert!(layout.height() > 5.0 * 14.0);
    }

    #[test]
    fn marked_text_is_underlined_and_the_rest_is_not() {
        let mut layout = Layout::default();
        let mut marked = buf("ab\ncdefgh");
        marked.comp = Some(5..7);
        layout.ensure(&marked, 1, &style(), Some(200.0), &FixedShaper);
        let underlined = |p: &Para| -> Vec<bool> {
            let glyphs = p.shaped.glyphs();
            glyphs
                .iter()
                .map(|g| p.shaped.style(g.run).underline)
                .collect()
        };
        assert_eq!(underlined(&layout.paras()[0]), vec![false, false]);
        assert_eq!(
            underlined(&layout.paras()[1]),
            vec![false, false, true, true, false, false]
        );
        // ending the composition shapes that paragraph again, plain
        marked.comp = None;
        let work = layout.ensure(&marked, 2, &style(), Some(200.0), &FixedShaper);
        assert_eq!(work.shaped, 1);
        assert!(underlined(&layout.paras()[1]).iter().all(|u| !u));
    }

    #[test]
    fn geometry_follows_the_wraps() {
        let mut layout = Layout::default();
        // 6 px per character: 5 characters fit in 30 px
        layout.ensure(&buf("aaaa bbbb\ncc"), 1, &style(), Some(30.0), &FixedShaper);
        let (line_end, side) = layout.line_edge(0, Affinity::Downstream, true);
        assert_eq!((line_end, side), (5, Affinity::Upstream));
        let up = layout.caret(5, Affinity::Upstream);
        let down = layout.caret(5, Affinity::Downstream);
        assert!(down.y > up.y);
        let (at, _) = layout
            .vertical(2, Affinity::Downstream, true, 12.0)
            .expect("a line below");
        assert_eq!(at, 7);
        assert!(
            layout
                .vertical(0, Affinity::Downstream, false, 0.0)
                .is_none()
        );
    }
}
