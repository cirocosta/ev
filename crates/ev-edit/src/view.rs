//! The editor's view state: which lines are on screen, where, and what was
//! built for them.
//!
//! # Scrolling
//!
//! The scroll position is an *anchor*: the first line in view and how many
//! pixels of it are scrolled off ([`View::top_line`], [`View::top_px`]), not
//! an offset from the top of the text. A frame walks lines from the anchor
//! until the view is full, so its cost grows with the lines in view, never
//! with the length of the file or of a line, and an edit above the view
//! moves the anchor by the lines it added or removed instead of moving what
//! the reader sees. Lines get a height the first time they are walked (rows
//! at the wrap width), and the walk keeps them while they are near.
//!
//! # Retained work
//!
//! A [`LineEntry`] holds what was built for one line: its column map, a
//! chunk for each *cell* in view, and its line-number chunk. A cell is a
//! soft-wrapped row, or without wrap a block of [`BLOCK`] columns, so a
//! 1 MiB line shapes only the rows or blocks near the view. An edit goes to
//! [`Lines::apply`], which drops the lines it touched and renumbers the rest,
//! so typing rebuilds one line and a steady frame rebuilds none.
//!
//! # Coordinates
//!
//! Everything is in window logical pixels. Text starts at
//! `text.x + PAD_X`, columns are [`View::cw`] wide, rows [`View::lh`] tall.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

use std::collections::BTreeMap;
use std::ops::{ControlFlow, Range};

use ev_draw::chunk::Chunk;
use ev_draw::geom::{Point, Rect};

use crate::buffer::{Buffer, Change};
use crate::grid::{BLOCK, LineMap};

/// Space left of the text, inside the text area.
pub const PAD_X: f32 = 10.0;
/// The width kept clear of text at the right edge, for the scroll thumb.
const THUMB_ROOM: f32 = 10.0;
/// The room left of the line numbers.
const GUTTER_LEFT: f32 = 12.0;
/// The room right of the line numbers, with the change markers in it.
const GUTTER_RIGHT: f32 = 12.0;
/// Fewest columns a wrapped row has.
const MIN_WRAP: usize = 8;

/// What the view needs to know about the font.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Metrics {
    /// A column's width.
    pub cw: f32,
    /// A row's height.
    pub lh: f32,
}

/// What was built for one cell: a row, or a block of columns.
pub(crate) struct Cell {
    pub chunk: Option<Chunk>,
    /// The line's span stamp it was built with.
    pub stamp: u64,
    /// The column the first character starts at.
    pub col: usize,
}

/// What was built for one line.
pub(crate) struct LineEntry {
    pub map: LineMap,
    /// (cell index, cell). The index is the row, or the block.
    pub cells: Vec<(usize, Cell)>,
    /// The line-number chunk and the number it shows.
    pub gutter: Option<(usize, Chunk)>,
    /// The line's text changed: the map and the cells are out of date, the
    /// line number is not.
    pub stale: bool,
}

/// The lines the view keeps something for.
#[derive(Default)]
pub(crate) struct Lines {
    map: BTreeMap<usize, LineEntry>,
    wrap: Option<usize>,
    /// Maps built since the last `take_built`.
    pub built: u32,
}

impl Lines {
    /// Forgets everything.
    pub fn clear(&mut self) {
        self.map.clear();
    }

    /// Sets the wrap width; a change drops every cell.
    pub fn set_wrap(&mut self, wrap: Option<usize>) {
        if self.wrap != wrap {
            self.wrap = wrap;
            for e in self.map.values_mut() {
                e.cells.clear();
            }
        }
    }

    /// Shifts what is kept through an edit: lines the edit touched are
    /// dropped, later lines move by the lines added or removed.
    pub fn apply(&mut self, ch: &Change) {
        let l0 = ch.line;
        let l1 = l0 + ch.removed_lines;
        if ch.removed_lines == 0 && ch.inserted_lines == 0 {
            // typing inside a line keeps its number's chunk
            if let Some(e) = self.map.get_mut(&l0) {
                e.cells.clear();
                e.stale = true;
            }
            self.shift_after(l0, 0, ch.inserted as isize - ch.removed as isize);
            return;
        }
        let mut tail = self.map.split_off(&l0);
        let after = tail.split_off(&(l1 + 1));
        drop(tail);
        let lines = ch.inserted_lines as isize - ch.removed_lines as isize;
        let bytes = ch.inserted as isize - ch.removed as isize;
        for (k, mut e) in after {
            e.map.shift(bytes);
            let k = k.saturating_add_signed(lines);
            self.map.insert(k, e);
        }
    }

    /// Moves the byte offsets of the lines after `line` by `bytes`, and the
    /// lines themselves by `lines`.
    fn shift_after(&mut self, line: usize, lines: isize, bytes: isize) {
        if bytes == 0 && lines == 0 {
            return;
        }
        let after = self.map.split_off(&(line + 1));
        for (k, mut e) in after {
            e.map.shift(bytes);
            self.map.insert(k.saturating_add_signed(lines), e);
        }
    }

    /// The entry of `line`, mapping the line if it has none or its text
    /// changed.
    pub fn entry(&mut self, buf: &Buffer, line: usize) -> &mut LineEntry {
        let built = &mut self.built;
        let e = self.map.entry(line).or_insert_with(|| {
            *built += 1;
            LineEntry {
                map: LineMap::build(buf, line),
                cells: Vec::new(),
                gutter: None,
                stale: false,
            }
        });
        if e.stale {
            *built += 1;
            e.map = LineMap::build(buf, line);
            e.stale = false;
        }
        e
    }

    /// The entry of `line` if it has one.
    pub fn get(&self, line: usize) -> Option<&LineEntry> {
        self.map.get(&line)
    }

    /// Drops what is kept for lines outside `keep`.
    pub fn retain(&mut self, keep: Range<usize>) {
        if self
            .map
            .first_key_value()
            .is_some_and(|(k, _)| *k >= keep.start)
            && self
                .map
                .last_key_value()
                .is_some_and(|(k, _)| *k < keep.end)
        {
            return;
        }
        self.map.retain(|k, _| keep.contains(k));
    }
}

/// A line in view.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct VisLine {
    pub line: usize,
    /// Its top, from the top of the view; negative when partly scrolled off.
    pub y: f32,
    pub rows: usize,
}

/// The view of one editor.
#[derive(Default)]
pub(crate) struct View {
    pub top_line: usize,
    pub top_px: f32,
    pub scroll_x: f32,
    pub lines: Lines,
    pub vis: Vec<VisLine>,
    /// The reserved rectangle.
    pub rect: Rect,
    /// The text area: the rectangle less the gutter.
    pub text: Rect,
    pub gutter_w: f32,
    pub wrap: Option<usize>,
    pub cw: f32,
    pub lh: f32,
    /// The widest line in view, in columns.
    pub widest: usize,
    /// How much of the view's top a floating bar covers (the find bar):
    /// a reveal shows the cursor below it.
    pub top_inset: f32,
    /// Window height in rows and the explicit step given to Ctrl-D or Ctrl-U.
    half_page_count: Option<(usize, usize)>,
}

impl View {
    /// Whether the view has been laid out.
    pub fn ready(&self) -> bool {
        self.cw > 0.0 && self.rect.w > 0.0
    }

    /// Lays out for `rect`: the gutter, the wrap width, and the lines in
    /// view. `wrap_on` says whether lines wrap.
    pub fn layout(&mut self, buf: &Buffer, rect: Rect, wrap_on: bool, m: Metrics) {
        self.rect = rect;
        self.cw = m.cw;
        self.lh = m.lh;
        if self
            .half_page_count
            .is_some_and(|(rows, _)| rows != self.screen_rows())
        {
            self.half_page_count = None;
        }
        let digits = (buf.line_count().ilog10() as usize + 1).max(3);
        // digit counts are tiny
        #[allow(clippy::cast_precision_loss)]
        let numbers = digits as f32 * m.cw;
        self.gutter_w = GUTTER_LEFT + numbers + GUTTER_RIGHT;
        self.text = Rect::new(
            rect.x + self.gutter_w,
            rect.y,
            (rect.w - self.gutter_w).max(0.0),
            rect.h,
        );
        let room = (self.text.w - PAD_X - THUMB_ROOM).max(0.0);
        self.wrap = wrap_on.then(|| ((room / m.cw).floor() as usize).max(MIN_WRAP));
        self.lines.set_wrap(self.wrap);
        let n = buf.line_count();
        self.top_line = self.top_line.min(n - 1);
        if self.wrap.is_some() {
            self.scroll_x = 0.0;
        }
        let end = self.fill(buf);
        // blank space under the last line, with text above: pull the view down
        if end < rect.h && self.vis.last().is_some_and(|v| v.line == n - 1) {
            self.scroll_by(buf, -(rect.h - end));
            self.fill(buf);
        }
        self.clamp_scroll_x();
        let keep = self.top_line.saturating_sub(60)
            ..self
                .vis
                .last()
                .map_or(self.top_line, |v| v.line)
                .saturating_add(60);
        self.lines.retain(keep);
    }

    /// Fills `vis` from the anchor; returns where the last line ends.
    fn fill(&mut self, buf: &Buffer) -> f32 {
        self.vis.clear();
        let n = buf.line_count();
        let mut y = -self.top_px;
        let mut line = self.top_line;
        self.widest = 0;
        while line < n && y < self.rect.h {
            let wrap = self.wrap;
            let e = self.lines.entry(buf, line);
            let rows = e.map.rows(wrap);
            self.widest = self.widest.max(e.map.cols);
            self.vis.push(VisLine { line, y, rows });
            #[allow(clippy::cast_precision_loss)]
            {
                y += rows as f32 * self.lh;
            }
            line += 1;
        }
        y
    }

    fn rows_of(&mut self, buf: &Buffer, line: usize) -> usize {
        let wrap = self.wrap;
        self.lines.entry(buf, line).map.rows(wrap)
    }

    /// Scrolls by `dy` pixels (positive moves down the text).
    pub fn scroll_by(&mut self, buf: &Buffer, dy: f32) {
        (self.top_line, self.top_px) = self.shift_anchor(buf, self.top_line, self.top_px + dy);
    }

    /// Normalizes a vertical pixel offset into its line and in-line offset.
    fn shift_anchor(&mut self, buf: &Buffer, mut line: usize, mut px: f32) -> (usize, f32) {
        let n = buf.line_count();
        loop {
            let h = self.line_px(buf, line);
            if px >= h && line + 1 < n {
                px -= h;
                line += 1;
            } else {
                if line + 1 >= n {
                    // the last line may scroll until its last row is at the top
                    px = px.min((h - self.lh).max(0.0));
                }
                break;
            }
        }
        while px < 0.0 {
            if line == 0 {
                px = 0.0;
                break;
            }
            line -= 1;
            px += self.line_px(buf, line);
        }
        (line, px)
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn screen_rows(&self) -> usize {
        ((self.rect.h - self.top_inset) / self.lh).floor().max(1.0) as usize
    }

    /// Scrolls the viewport and the caret by the same number of display rows.
    #[allow(clippy::cast_precision_loss)]
    pub fn scroll_half_page(
        &mut self,
        buf: &Buffer,
        cursor: usize,
        down: bool,
        count: Option<usize>,
    ) -> usize {
        let rows = self.screen_rows();
        let step = if let Some(count) = count {
            let step = count.min(rows);
            self.half_page_count = Some((rows, step));
            step
        } else {
            self.half_page_count
                .filter(|&(height, _)| height == rows)
                .map_or((rows / 2).max(1), |(_, step)| step)
        };
        let dy = step as f32 * self.lh * if down { 1.0 } else { -1.0 };
        let target = self.cursor_after_scroll(buf, cursor, dy);
        if target != cursor {
            (self.top_line, self.top_px) =
                self.shift_page_anchor(buf, self.top_line, self.top_px + dy);
        }
        target
    }

    /// A counted row can land infinitesimally short with fractional line heights.
    fn shift_page_anchor(&mut self, buf: &Buffer, line: usize, px: f32) -> (usize, f32) {
        let (line, px) = self.shift_anchor(buf, line, px);
        let end = self.line_px(buf, line);
        let tolerance = 0.001_f32.max(end * f32::EPSILON).min(self.lh / 2.0);
        if line + 1 < buf.line_count() && end - px <= tolerance {
            (line + 1, 0.0)
        } else {
            (line, px)
        }
    }

    /// Moves by display rows and lands on the first nonblank of the reached row.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    fn cursor_after_scroll(&mut self, buf: &Buffer, offset: usize, dy: f32) -> usize {
        let line = buf.line_of(offset);
        let map = &self.lines.entry(buf, line).map;
        let (row, _) = map.row_col(map.col_at_byte(buf, offset), self.wrap);
        let (target, px) = self.shift_page_anchor(buf, line, row as f32 * self.lh + dy);
        let target_row = (px / self.lh).round() as usize;
        if (target, target_row) == (line, row) {
            return offset;
        }
        let map = &self.lines.entry(buf, target).map;
        let (start, end) = self.wrap.map_or((map.start, map.end), |w| {
            (
                map.byte_at_col(buf, target_row * w).0,
                map.byte_at_col(buf, (target_row + 1) * w).0,
            )
        });
        let at = buf
            .bytes_at(start)
            .take(end - start)
            .position(|b| !matches!(b, b' ' | b'\t'))
            .map_or_else(|| buf.prev_boundary(end).max(start), |n| start + n);
        buf.floor_boundary(at)
    }

    fn line_px(&mut self, buf: &Buffer, line: usize) -> f32 {
        #[allow(clippy::cast_precision_loss)]
        {
            self.rows_of(buf, line) as f32 * self.lh
        }
    }

    /// Scrolls sideways by `dx` pixels; no effect with wrap.
    pub fn scroll_x_by(&mut self, dx: f32) {
        if self.wrap.is_none() {
            self.scroll_x += dx;
            self.clamp_scroll_x();
        }
    }

    #[allow(clippy::cast_precision_loss)]
    fn clamp_scroll_x(&mut self) {
        let room = (self.text.w - PAD_X - THUMB_ROOM).max(0.0);
        let max = ((self.widest as f32 + 1.0) * self.cw - room).max(0.0);
        self.scroll_x = self.scroll_x.clamp(0.0, max);
    }

    /// Puts line `line` at the top.
    pub fn scroll_to_line(&mut self, line: usize) {
        self.top_line = line;
        self.top_px = 0.0;
    }

    /// Where the anchor goes when `ch` edits the text: a change above the
    /// view moves it with the lines.
    pub fn apply(&mut self, ch: &Change) {
        let l1 = ch.line + ch.removed_lines;
        if l1 < self.top_line {
            self.top_line = self.top_line + ch.inserted_lines - ch.removed_lines;
        } else if ch.line < self.top_line {
            self.top_line = ch.line;
            self.top_px = 0.0;
        }
        self.lines.apply(ch);
    }

    /// Scrolls the least that shows `offset`.
    #[allow(clippy::cast_precision_loss)]
    pub fn reveal(&mut self, buf: &Buffer, offset: usize) {
        if !self.ready() {
            return;
        }
        let line = buf.line_of(offset);
        let wrap = self.wrap;
        let (col, row) = {
            let e = self.lines.entry(buf, line);
            let col = e.map.col_at_byte(buf, offset);
            (col, e.map.row_col(col, wrap).0)
        };
        let row_top = row as f32 * self.lh;
        let height = self.rect.h;
        // the rows a floating bar covers do not show the cursor
        let inset = self.top_inset.min((height - self.lh).max(0.0));
        if line < self.top_line || (line == self.top_line && row_top < self.top_px) {
            self.top_line = line;
            self.top_px = row_top;
            self.scroll_by(buf, -inset);
        } else {
            let mut y = -self.top_px;
            let mut l = self.top_line;
            while l < line && y <= height + self.lh {
                y += self.line_px(buf, l);
                l += 1;
            }
            if l == line {
                let top = y + row_top;
                let bottom = top + self.lh;
                if top < inset {
                    self.scroll_by(buf, top - inset);
                } else if bottom > height {
                    self.scroll_by(buf, bottom - height);
                }
            } else {
                // far below: the cursor's row goes to the bottom
                self.top_line = line;
                self.top_px = row_top + self.lh - height;
                self.scroll_by(buf, 0.0);
            }
        }
        if self.wrap.is_none() {
            let x = col as f32 * self.cw;
            let room = (self.text.w - PAD_X - THUMB_ROOM).max(self.cw);
            if x < self.scroll_x {
                self.scroll_x = x;
            } else if x + self.cw > self.scroll_x + room {
                self.scroll_x = x + self.cw - room;
            }
            self.scroll_x = self.scroll_x.max(0.0);
        }
    }

    /// The window position of the top-left of the cell at `offset`: its
    /// column and row. `None` when the line is not in view.
    #[allow(clippy::cast_precision_loss)]
    pub fn pos_of(&self, buf: &Buffer, offset: usize) -> Option<Point> {
        let line = buf.line_of(offset);
        let v = self.vis.iter().find(|v| v.line == line)?;
        let e = self.lines.get(line)?;
        let col = e.map.col_at_byte(buf, offset);
        let (row, in_row) = e.map.row_col(col, self.wrap);
        Some(Point::new(
            self.text.x + PAD_X + in_row as f32 * self.cw - self.scroll_x,
            self.rect.y + v.y + row as f32 * self.lh,
        ))
    }

    /// Keeps the cursor on screen after keyboard scrolling, without following it.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn cursor_in_view(&mut self, buf: &Buffer, offset: usize) -> usize {
        let y_max = (self.rect.h - self.lh).max(0.0);
        let y_min = self.top_inset.min(y_max);
        let line = buf.line_of(offset);
        let above = match self.pos_of(buf, offset) {
            Some(p) => {
                let y = p.y - self.rect.y;
                if (y_min - 0.001..=y_max + 0.001).contains(&y) {
                    return offset;
                }
                y < y_min
            }
            None => line < self.top_line,
        };
        // aim at the middle of the closest fully visible row
        let row = if above {
            ((y_min + self.top_px) / self.lh).ceil()
        } else {
            ((y_max + self.top_px) / self.lh).floor()
        };
        let y = ((row + 0.5) * self.lh - self.top_px).clamp(y_min, self.rect.h);
        let Some(target) = self.vis.iter().rev().find(|v| v.y <= y) else {
            return offset;
        };
        let row = (((y - target.y) / self.lh) as usize).min(target.rows - 1);
        let old = &self.lines.entry(buf, line).map;
        let (_, col) = old.row_col(old.col_at_byte(buf, offset), self.wrap);
        let map = &self.lines.entry(buf, target.line).map;
        let col = self.wrap.map_or(col, |w| row * w + col.min(w - 1));
        let at = buf.floor_boundary(map.byte_at_col(buf, col.min(map.last_col)).0);
        if map.row_col(map.col_at_byte(buf, at), self.wrap).0 > row {
            buf.prev_boundary(at)
        } else {
            at
        }
    }

    /// The offset a click at `p` means; `None` before the first layout.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    pub fn hit(&self, buf: &Buffer, at: Point) -> Option<usize> {
        let first = self.vis.first()?;
        let local = at.y - self.rect.y;
        let line = if local < first.y {
            first
        } else {
            self.vis
                .iter()
                .find(|l| local < l.y + l.rows as f32 * self.lh)
                .or(self.vis.last())?
        };
        let entry = self.lines.get(line.line)?;
        if local >= line.y + line.rows as f32 * self.lh {
            // below the last line: the end of it
            return Some(entry.map.end);
        }
        if at.x < self.text.x {
            return Some(entry.map.start);
        }
        let row = (((local - line.y) / self.lh).floor().max(0.0) as usize).min(line.rows - 1);
        let across = at.x - self.text.x - PAD_X + self.scroll_x;
        let in_row = (across / self.cw).round().max(0.0) as usize;
        let col = match self.wrap {
            Some(w) => row * w + in_row,
            None => in_row,
        };
        Some(entry.map.byte_at_col(buf, col).0)
    }

    /// Projects only matches that can meet the text clip, in document order.
    /// Find results are sorted, non-overlapping, and cannot cross a hard line.
    pub fn visible_matches(
        &self,
        buf: &Buffer,
        matches: &[Range<usize>],
        clip: Rect,
        mut draw: impl FnMut(usize, Rect) -> ControlFlow<()>,
    ) {
        let Some((first_match, last_match)) = matches.first().zip(matches.last()) else {
            return;
        };
        let x = self.text.x + PAD_X - self.scroll_x;
        let left = ((clip.x - x) / self.cw).floor().max(0.0) as usize;
        let right = ((clip.x + clip.w - x) / self.cw).ceil().max(0.0) as usize;
        let bottom = clip.y + clip.h;
        for v in &self.vis {
            let Some(entry) = self.lines.get(v.line) else {
                continue;
            };
            let map = &entry.map;
            if map.end <= first_match.start || map.start >= last_match.end {
                continue;
            }
            let top = self.rect.y + v.y;
            let first = ((clip.y - top) / self.lh).floor().max(0.0) as usize;
            let end = ((bottom - top) / self.lh).ceil().max(0.0) as usize;
            for row in first..end.min(v.rows) {
                let (col, start, end) = match self.wrap {
                    Some(w) => (
                        row * w,
                        map.byte_at_col(buf, row * w).0,
                        map.byte_at_col(buf, (row + 1) * w).0,
                    ),
                    None => (0, map.start, map.end),
                };
                // keep a partially visible tab or wide glyph in its own row
                let lo = if left == 0 {
                    start
                } else {
                    let (at, c) = map.byte_at_col(buf, col + left);
                    if c > col + left && at > start {
                        buf.prev_char(at).map_or(at, |(at, _)| at)
                    } else {
                        at
                    }
                    .max(start)
                };
                let hi = if self.wrap.is_some_and(|w| right >= w) {
                    end
                } else {
                    map.byte_at_col(buf, col + right).0.min(end)
                };
                if lo >= hi {
                    continue;
                }
                let from = matches.partition_point(|m| m.end <= lo);
                let y = top + row as f32 * self.lh;
                let mut previous_col = None;
                for (index, range) in matches.iter().enumerate().skip(from) {
                    if range.start >= hi {
                        break;
                    }
                    let a = map.col_at_byte_after(buf, range.start.max(start), &mut previous_col);
                    let b = map.col_at_byte_after(buf, range.end.min(end), &mut previous_col);
                    let rect = Rect::new(
                        x + (a - col) as f32 * self.cw,
                        y,
                        (b - a) as f32 * self.cw,
                        self.lh,
                    );
                    if !rect.intersect(clip).is_empty() && draw(index, rect).is_break() {
                        return;
                    }
                }
            }
        }
    }

    /// The rectangles that cover `range` in the lines in view, one per
    /// visual row; a range that reaches past a line's end covers one more
    /// column, to show the newline.
    #[allow(clippy::cast_precision_loss)]
    pub fn range_rects(&self, buf: &Buffer, range: &Range<usize>, mut push: impl FnMut(Rect)) {
        // start at the first line the range can touch: a match is found for
        // each paint, and the lines before it are not worth a lookup each
        let first = buf.line_of(range.start);
        let from = self.vis.partition_point(|v| v.line < first);
        for v in &self.vis[from..] {
            let Some(e) = self.lines.get(v.line) else {
                continue;
            };
            let (start, end) = (e.map.start, e.map.end);
            if range.end < start {
                break;
            }
            if range.start > end {
                continue;
            }
            let a = range.start.clamp(start, end);
            let b = range.end.clamp(start, end);
            let ca = e.map.col_at_byte(buf, a);
            let mut cb = e.map.col_at_byte(buf, b);
            if range.end > end {
                cb += 1;
            }
            if cb <= ca {
                continue;
            }
            let top = self.rect.y + v.y;
            let x0 = self.text.x + PAD_X - self.scroll_x;
            match self.wrap {
                None => push(Rect::new(
                    x0 + ca as f32 * self.cw,
                    top,
                    (cb - ca) as f32 * self.cw,
                    self.lh,
                )),
                Some(w) => {
                    // only the rows that meet the view: a 1 MiB line has
                    // thousands of rows and the selection may cover them all
                    let above = ((self.rect.y - top) / self.lh).floor().max(0.0) as usize;
                    let below = ((self.rect.y + self.rect.h - top) / self.lh)
                        .ceil()
                        .max(0.0) as usize;
                    let rows = (ca / w).max(above)..=((cb - 1) / w).min(below);
                    for r in rows {
                        let from = ca.max(r * w) - r * w;
                        let to = cb.min((r + 1) * w) - r * w;
                        push(Rect::new(
                            x0 + from as f32 * self.cw,
                            top + r as f32 * self.lh,
                            (to - from) as f32 * self.cw,
                            self.lh,
                        ));
                    }
                }
            }
        }
    }

    /// The cells of a line that the view shows: indices of the rows near
    /// the view, or of blocks of columns when lines do not wrap.
    pub fn cell_range(&self, line: &VisLine) -> Range<usize> {
        if self.wrap.is_some() {
            // a 1 MiB line has thousands of rows: only those near the view
            let first = (-line.y / self.lh).floor().max(0.0) as usize;
            let last = ((self.rect.h - line.y) / self.lh).ceil().max(0.0) as usize;
            return first.saturating_sub(2)..(last + 2).min(line.rows);
        }
        let first_col = (self.scroll_x / self.cw).floor().max(0.0);
        let cols = (self.text.w / self.cw).ceil() + 2.0;
        // whole blocks cover the margin, so scrolling a column rebuilds nothing
        let (from, to) = (first_col as usize, (first_col + cols) as usize);
        (from / BLOCK)..(to / BLOCK + 1)
    }
}

impl LineMap {
    /// Moves the map by `delta` bytes, after an edit above its line.
    pub(crate) fn shift(&mut self, delta: isize) {
        self.start = self.start.saturating_add_signed(delta);
        self.end = self.end.saturating_add_signed(delta);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_page_crosses_the_end_of_a_long_wrapped_line_at_fractional_scale() {
        let m = Metrics { cw: 8.0, lh: 19.9 };
        let rect = Rect::new(0.0, 0.0, 400.0, 300.0);
        let mut view = View::default();
        view.layout(&Buffer::new(""), rect, true, m);
        let width = view.wrap.unwrap();
        let buf = Buffer::new(&format!("{}\nnext", "x".repeat(width * 826)));
        view.layout(&buf, rect, true, m);
        assert_eq!(
            view.cursor_after_scroll(&buf, width * 823, m.lh * 3.0),
            buf.line_start(1)
        );
    }

    #[test]
    fn a_reveal_under_a_floating_bar_shows_the_line_below_it() {
        let text = "line\n".repeat(200);
        let buf = Buffer::new(&text);
        let m = Metrics { cw: 8.0, lh: 20.0 };
        let rect = Rect::new(0.0, 0.0, 600.0, 400.0);
        let mut view = View::default();
        view.layout(&buf, rect, false, m);
        view.top_inset = 52.0;
        // a line above the view lands below the bar, not under it
        view.scroll_to_line(100);
        let offset = buf.line_start(90);
        view.reveal(&buf, offset);
        view.layout(&buf, rect, false, m);
        let y = view.vis.iter().find(|v| v.line == 90).map(|v| v.y);
        assert!(y.is_some_and(|y| y >= 52.0), "line 90 at {y:?}");
        // a line in view but under the bar moves down below it
        view.scroll_to_line(90);
        let offset = buf.line_start(91);
        view.reveal(&buf, offset);
        view.layout(&buf, rect, false, m);
        let y = view.vis.iter().find(|v| v.line == 91).map(|v| v.y);
        assert!(y.is_some_and(|y| y >= 52.0), "line 91 at {y:?}");
        // with no bar the line goes to the top edge
        view.top_inset = 0.0;
        view.scroll_to_line(100);
        view.reveal(&buf, buf.line_start(90));
        view.layout(&buf, rect, false, m);
        assert_eq!(view.top_line, 90);
    }
}
