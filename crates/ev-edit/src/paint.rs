//! Turning the lines in view into chunks and appending them to the frame.
//!
//! A *cell* is the unit that is shaped and kept: a row of a wrapped line,
//! or a block of [`BLOCK`] columns. Building one expands tabs to spaces,
//! maps the line's syntax spans onto style runs (one per role change),
//! shapes the display text once, and uploads the glyphs. The cell keeps the
//! stamp of the line's spans it was built with, so new spans rebuild exactly
//! the lines they changed, and the atlas epoch, so a recycled atlas
//! rebuilds what it invalidated.
//!
//! Selections, matches, the current line and the cursor are *transient*
//! rectangles computed from the column grid each frame: moving the cursor
//! or growing a selection shapes nothing and rebuilds no chunk.
//!
//! Draw order within the editor's layer: backgrounds and rectangles (`mid`:
//! the gutter, the current line, find matches, the selection), then the text
//! (`fore`), then the caret and the scroll thumb (`over`).
#![allow(clippy::cast_precision_loss)]

use ev_draw::color::Paint;
use ev_draw::frame::Slot;
use ev_draw::geom::{Point, Rect, Scale, Size};
use ev_draw::instance::Instance;
use ev_draw::text::{Lines, StyleRun, shape};
use ev_ui::PaintCx;
use std::ops::ControlFlow;
use std::sync::Arc;

use crate::changes::Kind;
use crate::doc::Mode;
use crate::editor::Editor;
use crate::grid::{BLOCK, char_cols};
use crate::highlight::LineSpan;
use crate::palette::slot as pslot;
use crate::view::{Cell, PAD_X};

impl Editor {
    /// Builds what is missing for the lines in view and draws them. Call
    /// it from `App::paint`.
    pub fn paint(&mut self, cx: &mut PaintCx) {
        if !self.presentation_visible {
            return;
        }
        let Some(rect) = cx.rect(self.full) else {
            return;
        };
        let visible = rect.intersect(cx.clip(self.full).unwrap_or_default());
        if visible.is_empty() {
            return;
        }
        let Some(m) = self.metrics else { return };
        if self.laid != Some(rect) {
            self.view.layout(&self.doc.buf, rect, self.style.wrap, m);
            self.laid = Some(rect);
            self.stats.lines_mapped += std::mem::take(&mut self.view.lines.built);
        }
        if !self.view.ready() {
            return;
        }
        let scale = cx.scale();
        self.ensure_chunks(scale);
        let area = self.view.text;
        let clip = area.intersect(visible);
        let gutter = Rect::new(rect.x, rect.y, self.view.gutter_w, rect.h);
        let frame = cx.frame();
        // transients live in window coordinates: a slot with no offset
        let flat = frame.slot(Slot::new(Point::default(), visible, 1.0));
        frame.mid(
            Instance::quad(gutter, Paint::indexed(pslot::GUTTER_BG)),
            flat,
        );
        self.draw_current_line(frame, flat, clip);
        self.draw_matches(frame, clip);
        self.draw_selection(frame, flat);
        self.draw_cells(frame, clip);
        let gutter_clip = gutter.intersect(visible);
        if !gutter_clip.is_empty() {
            self.draw_gutter(frame, flat, gutter_clip);
        }
        self.draw_caret_and_thumb(frame, flat, rect);
        if self.focused && self.doc.wants_text() {
            // the blink is a frame request made while building
        }
    }

    /// Builds the cells and line numbers in view that have no current chunk.
    fn ensure_chunks(&mut self, scale: Scale) {
        let n = self.view.vis.len();
        for i in 0..n {
            let v = self.view.vis[i];
            let cells = self.view.cell_range(&v);
            let stamp = self.spans.stamp(v.line);
            for idx in cells {
                let current = self.view.lines.get(v.line).is_some_and(|e| {
                    e.cells.iter().any(|(k, c)| {
                        *k == idx
                            && c.stamp == stamp
                            && c.chunk
                                .as_ref()
                                .is_none_or(|ch| !ch.is_stale(&self.env.atlas))
                    })
                });
                if !current {
                    let cell = self.build_cell(v.line, idx, stamp, scale);
                    let e = self.view.lines.entry(&self.doc.buf, v.line);
                    e.cells.retain(|(k, _)| *k != idx);
                    e.cells.push((idx, cell));
                    self.stats.cells_built += 1;
                }
            }
            // only the cells near the view stay
            let keep = self.view.cell_range(&v);
            let e = self.view.lines.entry(&self.doc.buf, v.line);
            if e.cells.len() > 4 {
                e.cells
                    .retain(|(k, _)| k + 1 >= keep.start && *k <= keep.end);
            }
            self.ensure_gutter(v.line, scale);
        }
        self.stats.lines_mapped += std::mem::take(&mut self.view.lines.built);
    }

    fn ensure_gutter(&mut self, line: usize, scale: Scale) {
        let number = line + 1;
        let active = self.doc.line() == line;
        let ok = self.view.lines.get(line).is_some_and(|e| {
            e.gutter.as_ref().is_some_and(|(n, c)| {
                *n == (number << 1 | usize::from(active)) && !c.is_stale(&self.env.atlas)
            })
        });
        if ok {
            return;
        }
        let text = number.to_string();
        let style = self.gutter_style[usize::from(active)];
        let runs = [StyleRun {
            len: u32::try_from(text.len()).unwrap_or(u32::MAX),
            style,
        }];
        let shaped = Arc::new(shape(&*self.env.shaper, &text, &runs));
        let mut lines = Lines::default();
        shaped.wrap(None, &mut lines);
        let lines = Arc::new(lines);
        self.builder.text(
            Point::default(),
            &shaped,
            &lines,
            &*self.env.shaper,
            &self.env.atlas,
            scale,
        );
        let chunk = self
            .builder
            .finish(Size::new(shaped.width(), self.view.lh), &self.env.arena);
        let e = self.view.lines.entry(&self.doc.buf, line);
        e.gutter = Some((number << 1 | usize::from(active), chunk));
        self.stats.gutters_built += 1;
    }

    /// Builds one cell of a line.
    fn build_cell(&mut self, line: usize, idx: usize, stamp: u64, scale: Scale) -> Cell {
        let wrap = self.view.wrap;
        let (b0, b1, col0, line_start) = {
            let e = self.view.lines.entry(&self.doc.buf, line);
            let (from, to) = match wrap {
                Some(w) => (idx * w, (idx + 1) * w),
                None => (idx * BLOCK, (idx + 1) * BLOCK),
            };
            let (b0, c0) = e.map.byte_at_col(&self.doc.buf, from);
            let (b1, _) = e.map.byte_at_col(&self.doc.buf, to);
            (b0, b1, c0, e.map.start)
        };
        let empty = Cell {
            chunk: None,
            stamp,
            col: col0,
        };
        if b0 >= b1 {
            return empty;
        }
        let mut display = std::mem::take(&mut self.display);
        let mut runs = std::mem::take(&mut self.runs);
        display.clear();
        runs.clear();
        {
            let text = self.doc.buf.slice(b0..b1);
            let spans = self.spans.line(line);
            let rel0 = b0 - line_start;
            let mut si = spans.partition_point(|s| (s.end as usize) <= rel0);
            let mut col = col0;
            let mut run_role = None::<Option<usize>>;
            let mut run_from = 0usize;
            for (i, ch) in text.char_indices() {
                let rel = rel0 + i;
                while si < spans.len() && (spans[si].end as usize) <= rel {
                    si += 1;
                }
                let role = role_at(spans, si, rel);
                if run_role != Some(role) {
                    if let Some(r) = run_role {
                        push_run(&mut runs, &self.styles, r, display.len() - run_from);
                    }
                    run_role = Some(role);
                    run_from = display.len();
                }
                let w = char_cols(ch, col);
                match ch {
                    '\t' => display.extend(std::iter::repeat_n(' ', w)),
                    c if c.is_control() => display.push(' '),
                    c => display.push(c),
                }
                col += w;
            }
            if let Some(r) = run_role {
                push_run(&mut runs, &self.styles, r, display.len() - run_from);
            }
        }
        let shaped = Arc::new(shape(&*self.env.shaper, &display, &runs));
        let mut lines = Lines::default();
        shaped.wrap(None, &mut lines);
        let lines = Arc::new(lines);
        self.builder.text(
            Point::default(),
            &shaped,
            &lines,
            &*self.env.shaper,
            &self.env.atlas,
            scale,
        );
        let chunk = self
            .builder
            .finish(Size::new(shaped.width(), self.view.lh), &self.env.arena);
        self.display = display;
        self.runs = runs;
        Cell {
            chunk: Some(chunk),
            stamp,
            col: col0,
        }
    }

    fn draw_cells(&mut self, frame: &mut ev_draw::frame::Frame, clip: Rect) {
        let v = &self.view;
        let x0 = v.text.x + PAD_X;
        for vis in &v.vis {
            let Some(e) = v.lines.get(vis.line) else {
                continue;
            };
            let top = v.rect.y + vis.y;
            for (idx, cell) in &e.cells {
                let Some(chunk) = &cell.chunk else { continue };
                #[allow(clippy::cast_precision_loss)]
                let (x, y) = match v.wrap {
                    Some(w) => (
                        x0 + (cell.col - idx * w) as f32 * v.cw,
                        top + *idx as f32 * v.lh,
                    ),
                    None => (x0 + cell.col as f32 * v.cw - v.scroll_x, top),
                };
                let bounds = Rect::new(x, y, chunk.size().w, v.lh);
                if bounds.intersect(clip).is_empty() {
                    continue;
                }
                let slot = frame.slot(Slot::new(Point::new(x, y), clip, 1.0));
                frame.draw(chunk, slot);
                self.stats.chunks_drawn += 1;
            }
        }
    }

    fn draw_gutter(
        &mut self,
        frame: &mut ev_draw::frame::Frame,
        flat: ev_draw::frame::SlotId,
        gutter: Rect,
    ) {
        let v = &self.view;
        // the numbers are right-aligned to the markers' edge
        for vis in &v.vis {
            let Some(e) = v.lines.get(vis.line) else {
                continue;
            };
            let top = v.rect.y + vis.y;
            if let Some((_, chunk)) = &e.gutter {
                let x = v.rect.x + v.gutter_w - 12.0 - chunk.size().w;
                let bounds = Rect::new(x, top, chunk.size().w, v.lh);
                if !bounds.intersect(gutter).is_empty() {
                    let slot = frame.slot(Slot::new(Point::new(x, top), gutter, 1.0));
                    frame.draw(chunk, slot);
                    self.stats.chunks_drawn += 1;
                }
            }
            if self.changes.ready() {
                let m = self.changes.marker(vis.line);
                let bar = Rect::new(v.rect.x + v.gutter_w - 6.0, top, 3.0, v.lh);
                match m.kind {
                    Kind::Added => {
                        frame.mid(Instance::quad(bar, Paint::indexed(pslot::GIT_ADDED)), flat);
                    }
                    Kind::Modified => {
                        frame.mid(
                            Instance::quad(bar, Paint::indexed(pslot::GIT_MODIFIED)),
                            flat,
                        );
                    }
                    Kind::Unchanged => {}
                }
                if m.deleted {
                    let tri = Rect::new(v.rect.x + v.gutter_w - 8.0, top - 2.0, 6.0, 4.0);
                    frame.mid(
                        Instance::quad(tri, Paint::indexed(pslot::GIT_DELETED)),
                        flat,
                    );
                }
            }
        }
    }

    fn draw_current_line(
        &self,
        frame: &mut ev_draw::frame::Frame,
        flat: ev_draw::frame::SlotId,
        clip: Rect,
    ) {
        if !self.focused || self.doc.visual_kind().is_some() {
            return;
        }
        let line = self.doc.line();
        let Some(vis) = self.view.vis.iter().find(|v| v.line == line) else {
            return;
        };
        #[allow(clippy::cast_precision_loss)]
        let r = Rect::new(
            clip.x,
            self.view.rect.y + vis.y,
            clip.w,
            vis.rows as f32 * self.view.lh,
        );
        frame.mid(Instance::quad(r, Paint::indexed(pslot::CURRENT_LINE)), flat);
    }

    fn draw_matches(&self, frame: &mut ev_draw::frame::Frame, clip: Rect) {
        const MAX_VISIBLE_MATCHES: usize = 2_000;
        let rev = self.doc.buf.revision();
        let find = self.doc.find();
        let matches = find.matches(rev);
        if matches.is_empty() || clip.is_empty() {
            return;
        }
        // zero-column matches can share a visible column indefinitely but
        // never produce a rectangle or spend the paint budget.
        if find.query().chars().all(|ch| char_cols(ch, 0) == 0) {
            return;
        }
        let active = find.active();
        let mut slot = None;
        let mut draw = |r, active| {
            let flat =
                *slot.get_or_insert_with(|| frame.slot(Slot::new(Point::default(), clip, 1.0)));
            let paint = Paint::indexed(pslot::FIND_MATCH);
            frame.mid(Instance::quad(r, paint).radius(2.0), flat);
            if active {
                // the outline keeps the text's contrast
                let ring = Instance::quad(r, Paint::Literal(ev_draw::color::Rgba::TRANSPARENT))
                    .radius(2.0)
                    .border(1.5, Paint::indexed(pslot::FIND_ACTIVE));
                frame.mid(ring, flat);
            }
        };
        // earlier results are guaranteed a place whenever they are visible.
        // project a later active result on its own before spending the budget.
        let reserved = active.filter(|&index| {
            if index < MAX_VISIBLE_MATCHES {
                return false;
            }
            let Some(range) = matches.get(index) else {
                return false;
            };
            let mut visible = false;
            self.view
                .visible_matches(&self.doc.buf, std::slice::from_ref(range), clip, |_, r| {
                    visible = true;
                    draw(r, true);
                    ControlFlow::Continue(())
                });
            visible
        });
        let budget = MAX_VISIBLE_MATCHES - usize::from(reserved.is_some());
        let mut previous = None;
        let mut drawn = 0;
        self.view
            .visible_matches(&self.doc.buf, matches, clip, |index, r| {
                if Some(index) == reserved {
                    return ControlFlow::Continue(());
                }
                if previous != Some(index) {
                    if drawn == budget {
                        return ControlFlow::Break(());
                    }
                    drawn += 1;
                    previous = Some(index);
                }
                draw(r, Some(index) == active);
                ControlFlow::Continue(())
            });
    }

    fn draw_selection(&mut self, frame: &mut ev_draw::frame::Frame, flat: ev_draw::frame::SlotId) {
        let paint = Paint::indexed(pslot::SELECTION);
        let lines = self.visible_lines();
        let (doc, view) = (&self.doc, &self.view);
        self.stats.selection_lines += u32::try_from(doc.visit_selection(lines, |range| {
            view.range_rects(&doc.buf, &range, |r| {
                frame.mid(Instance::quad(r, paint), flat);
            });
        }))
        .unwrap_or(u32::MAX);
    }

    #[allow(clippy::cast_precision_loss)]
    fn draw_caret_and_thumb(
        &mut self,
        frame: &mut ev_draw::frame::Frame,
        flat: ev_draw::frame::SlotId,
        rect: Rect,
    ) {
        let v = &self.view;
        let cursor = self.doc.cursor();
        if let Some(p) = v.pos_of(&self.doc.buf, cursor) {
            let insert = matches!(self.doc.mode(), Mode::Insert) || self.doc.wants_text();
            let inside = p.x + 1.0 >= v.text.x
                && p.x <= v.text.x + v.text.w
                && p.y >= rect.y
                && p.y < rect.y + rect.h;
            if inside {
                if insert {
                    if self.focused && self.blink_on {
                        let bar = Rect::new(p.x, p.y, 1.5, v.lh);
                        frame.over(Instance::quad(bar, Paint::indexed(pslot::CARET)), flat);
                    }
                } else {
                    // a block over the character, drawn translucent so it shows
                    let width = self
                        .doc
                        .buf
                        .char_at(cursor)
                        .map_or(v.cw, |c| char_cols(c, 0).max(1) as f32 * v.cw);
                    let block = Rect::new(p.x, p.y, width, v.lh);
                    let paint = if self.focused {
                        Paint::indexed(pslot::FIND_ACTIVE)
                    } else {
                        Paint::indexed(pslot::CARET_DIM)
                    };
                    let paint = if self.focused {
                        Paint::indexed(pslot::CARET)
                    } else {
                        paint
                    };
                    let mut q = Instance::quad(block, paint);
                    if self.focused {
                        q = Instance::quad(block, Paint::indexed(pslot::CARET_DIM));
                    }
                    frame.over(q, flat);
                    if !self.focused {
                        frame.over(
                            Instance::quad(block, Paint::indexed(pslot::CARET_DIM))
                                .border(1.0, Paint::indexed(pslot::CARET)),
                            flat,
                        );
                    }
                }
            }
        }
        // a thumb for the position in the text: an estimate by lines
        let n = self.doc.buf.line_count();
        let rows = (rect.h / v.lh).floor().max(1.0);
        if n as f32 > rows {
            let first = v.top_line as f32 / n as f32;
            let h = (rect.h * rows / n as f32).max(24.0).min(rect.h);
            let y = rect.y + first * (rect.h - h);
            let thumb = Rect::new(rect.x + rect.w - 6.0, y, 4.0, h);
            frame.over(
                Instance::quad(thumb, Paint::indexed(pslot::THUMB)).radius(2.0),
                flat,
            );
        }
    }
}

/// The role index of the span at `at`, if one covers it: 1 + the role.
fn role_at(spans: &[LineSpan], si: usize, at: usize) -> Option<usize> {
    spans
        .get(si)
        .filter(|s| (s.start as usize) <= at)
        .map(|s| 1 + s.role as usize)
}

fn push_run(
    runs: &mut Vec<StyleRun>,
    styles: &[ev_draw::text::TextStyle; 14],
    role: Option<usize>,
    len: usize,
) {
    if len == 0 {
        return;
    }
    runs.push(StyleRun {
        len: u32::try_from(len).unwrap_or(u32::MAX),
        style: styles[role.unwrap_or(0)],
    });
}
