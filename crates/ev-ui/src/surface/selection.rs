//! Selection uses displayed geometry for hit testing and the current row
//! model for copying, including rows outside the retained paint window.

use std::ops::Range;

use ev_draw::color::Paint;
use ev_draw::frame::{Frame, Slot};
use ev_draw::geom::{Point, Rect};
use ev_draw::instance::Instance;
use ev_host::{Button, Pointer, PointerKind, Time};
use rustc_hash::FxHashMap;

use super::{Change, Prepare, Row, RowList, Surface};
use crate::input::UiEvent;

#[derive(Copy, Clone, Eq, PartialEq)]
pub(crate) struct TextPoint {
    row: u64,
    rev: u32,
    byte: u32,
}

pub(crate) type CopyRow<R> = fn(&R, Option<&R>, Range<u32>, bool, &mut String) -> bool;
type IndexedPoint = (usize, u32);

pub(crate) struct TextSelection<L: RowList> {
    anchor: Option<TextPoint>,
    focus: Option<TextPoint>,
    pub(crate) clip: Rect,
    pub(crate) tracking: bool,
    extending: bool,
    pub(crate) press_epoch: u64,
    edge_at: Option<Time>,
    paint: Paint,
    copy_row: CopyRow<L::Row>,
    // the row list is a cheap immutable clone. Only copy walks the range.
    baseline: Option<(L, std::ops::RangeInclusive<usize>)>,
    // keep evidence for conditional text when its selected row scrolls away
    presented: FxHashMap<u64, u32>,
    presentation_invalid: bool,
    rects: Vec<Rect>,
}

impl<L: RowList> TextSelection<L> {
    pub(crate) fn new(paint: Paint, copy_row: CopyRow<L::Row>) -> Self {
        Self {
            anchor: None,
            focus: None,
            clip: Rect::default(),
            tracking: false,
            extending: false,
            press_epoch: 0,
            edge_at: None,
            paint,
            copy_row,
            baseline: None,
            presented: FxHashMap::default(),
            presentation_invalid: false,
            rects: Vec::new(),
        }
    }

    pub(crate) fn has_range(&self) -> bool {
        self.anchor.zip(self.focus).is_some_and(|(a, b)| a != b)
    }

    pub(crate) fn clear<P: Prepare<Row = L::Row>>(&mut self, surface: &mut Surface<L, P>) {
        self.focus = None;
        self.anchor = None;
        self.baseline = None;
        self.presented.clear();
        self.presentation_invalid = false;
        surface.selection_rows = None;
    }

    pub(crate) fn can_extend<P: Prepare<Row = L::Row>>(&self, surface: &Surface<L, P>) -> bool {
        !self.presentation_invalid && (self.baseline.is_none() || surface.selection_rows.is_some())
    }

    /// Returns whether a Shift-click belongs to the selection.
    pub(crate) fn pointer<P: Prepare<Row = L::Row>>(
        &mut self,
        surface: &mut Surface<L, P>,
        event: &UiEvent,
        pointer: &Pointer,
        owner: crate::id::Id,
    ) -> bool {
        if self.press_epoch != event.press_epoch() || event.press_owner() != Some(owner) {
            self.tracking = false;
            self.extending = false;
        }
        self.press_epoch = event.press_epoch();
        let before = (self.anchor, self.focus);
        let primary = matches!(pointer.button, Some(Button::Left) | None);
        let point = Point::new(pointer.position.0, pointer.position.1);
        if pointer.kind == PointerKind::Down && primary && event.target == Some(owner) {
            self.focus = surface.text_point(point, self.clip, false);
            self.extending =
                pointer.modifiers.shift() && self.anchor.is_some() && self.focus.is_some();
            if !self.extending || !self.can_extend(surface) {
                self.anchor = self.focus;
                self.presented.clear();
                self.presentation_invalid = false;
            }
            self.tracking = self.focus.is_some();
        } else if self.tracking
            && event.pointer_dragging
            && (pointer.kind == PointerKind::Moved || pointer.kind == PointerKind::Up && primary)
        {
            if self.can_extend(surface) {
                self.focus = surface.text_point(point, self.clip, true).or(self.focus);
            } else {
                self.tracking = false;
            }
        }
        if before != (self.anchor, self.focus) {
            self.remember(surface);
            // another event in this batch may scroll before the next paint
            if let Some((_, selected)) = &self.baseline {
                self.note_presented(surface, selected.clone());
            }
        }
        if pointer.kind == PointerKind::Up && primary {
            self.tracking = false;
            return std::mem::take(&mut self.extending);
        }
        false
    }

    /// Scrolls once before layout. The caller extends against the new rows.
    pub(crate) fn scroll_edge<P: Prepare<Row = L::Row>>(
        &mut self,
        surface: &mut Surface<L, P>,
        pointer: Option<Point>,
        now: Time,
    ) -> Option<Point> {
        // a caller may publish rows between declaration and paint
        if !self.can_extend(surface) {
            self.edge_at = None;
            return None;
        }
        let last = std::mem::replace(&mut self.edge_at, self.tracking.then_some(now));
        let elapsed = last.map_or(0.0, |at| now.since(at).as_secs_f32().min(0.032));
        let clip = self.clip;
        let point =
            pointer.filter(|p| !clip.is_empty() && (p.y < clip.y || p.y > clip.y + clip.h))?;
        let distance = point.y - point.y.clamp(clip.y, clip.y + clip.h);
        // match text fields: accelerate with distance, cap fast drags
        let rate = (200.0 + 20.0 * distance.abs()).min(3000.0);
        let before = surface.resolve_scroll();
        let limit = surface.max_scroll();
        let after = (before + f64::from(distance.signum() * rate * elapsed)).clamp(0.0, limit);
        if (after - before).abs() > f64::EPSILON {
            // the bottom edge is a reading position, so appends don't pull it
            surface.set_external_offset(after);
        }
        Some(point)
    }

    pub(crate) fn update_edge<P: Prepare<Row = L::Row>>(
        &mut self,
        surface: &mut Surface<L, P>,
        point: Point,
    ) -> bool {
        let focus = surface.text_point(point, self.clip, true).or(self.focus);
        if self.focus != focus {
            self.focus = focus;
            self.remember(surface);
        }
        // layout may have changed the scroll limit by measuring new rows
        let scroll = surface.resolve_scroll();
        if point.y < self.clip.y {
            scroll > 0.01
        } else {
            scroll < surface.max_scroll() - 0.01
        }
    }

    fn remember<P: Prepare<Row = L::Row>>(&mut self, surface: &mut Surface<L, P>) {
        self.baseline = self.range(surface).and_then(|((first, _), (last, _))| {
            Some((surface.rows.as_ref()?.clone(), first..=last))
        });
        surface.selection_rows = self.baseline.as_ref().map(|(_, rows)| rows.clone());
    }

    fn range<P: Prepare<Row = L::Row>>(
        &self,
        surface: &Surface<L, P>,
    ) -> Option<(IndexedPoint, IndexedPoint)> {
        let resolve = |point: TextPoint| {
            let cursor = surface.index.find_cursor(point.row)?;
            let row = surface.index.row(&cursor);
            (!row.hidden && row.data.rev == point.rev).then_some((cursor.index(), point.byte))
        };
        let a = resolve(self.anchor?)?;
        let b = resolve(self.focus?)?;
        (a != b).then(|| (a.min(b), a.max(b)))
    }

    fn note_presented<P: Prepare<Row = L::Row>>(
        &mut self,
        surface: &Surface<L, P>,
        selected: std::ops::RangeInclusive<usize>,
    ) {
        if self.presentation_invalid {
            return;
        }
        let geometry = surface.keys();
        for row in &surface.shown {
            let Some(held) = &row.held else { continue };
            let conditional = held.chunk.conditional_copy();
            let was_source = self.presented.get(&row.id) == Some(&held.rev);
            if !(conditional || was_source)
                || self.clip.intersect(row.rect).is_empty()
                || (held.width, held.scale) != geometry
                || held
                    .chunk
                    .atlas_epoch()
                    .is_some_and(|epoch| epoch != surface.epoch)
            {
                continue;
            }
            let Some(current) = surface.index.find_cursor(row.id) else {
                continue;
            };
            if !selected.contains(&current.index()) {
                continue;
            }
            let current = surface.index.row(&current);
            if current.hidden || current.data.rev != held.rev {
                continue;
            }
            if conditional {
                self.presented.insert(row.id, held.rev);
            } else {
                // reflow can keep unseen source, but a drawing that actually
                // replaces selected source invalidates the whole range
                self.presentation_invalid = true;
                return;
            }
        }
    }

    pub(crate) fn copy<P: Prepare<Row = L::Row>>(
        &mut self,
        surface: &Surface<L, P>,
    ) -> Option<String> {
        let ((first, start), (last, end)) = self.range(surface)?;
        self.note_presented(surface, first..=last);
        if self.presentation_invalid {
            return None;
        }
        let rows = surface.rows.as_ref()?;
        let (original, range) = self.baseline.as_ref()?;
        if last - first != range.end() - range.start() {
            return None;
        }
        let mut text = String::new();
        let mut previous = None;
        for (at, old) in (first..=last).zip(range.clone()) {
            let row = rows.get(at)?;
            let was = original.get(old)?;
            if (row.id(), row.rev()) != (was.id(), was.rev()) {
                return None;
            }
            if surface.index.get(at).is_none_or(|row| row.hidden) {
                continue;
            }
            let from = if at == first { start } else { 0 };
            let to = if at == last { end } else { u32::MAX };
            let before = text.len();
            let displayed = self.presented.get(&row.id()) == Some(&row.rev());
            if (self.copy_row)(&row, previous.as_ref(), from..to, displayed, &mut text) {
                previous = Some(row);
            } else {
                text.truncate(before);
            }
        }
        (!text.is_empty()).then_some(text)
    }

    pub(crate) fn paint<P: Prepare<Row = L::Row>>(
        &mut self,
        surface: &Surface<L, P>,
        frame: &mut Frame,
    ) {
        if !self.can_extend(surface) {
            return;
        }
        let Some(((first, start), (last, end))) = self.range(surface) else {
            return;
        };
        if self
            .baseline
            .as_ref()
            .is_none_or(|(_, original)| last - first != original.end() - original.start())
        {
            return;
        }
        self.note_presented(surface, first..=last);
        if self.presentation_invalid {
            return;
        }
        for row in surface.shown_rows() {
            let Some(chunk) = row.chunk else { continue };
            if row.index < first || row.index > last {
                continue;
            }
            let clip = self.clip.intersect(row.rect);
            if clip.is_empty() {
                continue;
            }
            let from = if row.index == first { start } else { 0 };
            let to = if row.index == last { end } else { u32::MAX };
            let mut slot = None;
            for text in chunk.texts() {
                let Some(base) = text.selection_start else {
                    continue;
                };
                text.lines.selection(
                    &text.shaped,
                    from.saturating_sub(base)..to.saturating_sub(base),
                    &mut self.rects,
                );
                for rect in &self.rects {
                    if rect.is_empty() {
                        continue;
                    }
                    let slot = *slot.get_or_insert_with(|| {
                        frame.slot(Slot::new(Point::new(row.rect.x, row.rect.y), clip, 1.0))
                    });
                    let rect = Rect::new(
                        text.origin.x + rect.x,
                        text.origin.y + rect.y,
                        rect.w,
                        rect.h,
                    );
                    frame.mid(Instance::quad(rect, self.paint), slot);
                }
            }
        }
    }
}

impl<L: RowList, P: Prepare<Row = L::Row>> Surface<L, P> {
    /// Keeps the live range in the new snapshot's coordinates. An edit
    /// within it prevents extension from rebasing the copy baseline.
    pub(super) fn reconcile_selection(&mut self, changes: &[Change]) {
        let Some(range) = self.selection_rows.take() else {
            return;
        };
        let (first, last) = range.into_inner();
        let mut old = 0;
        let mut new = 0;
        for change in changes {
            if change.old.end <= first {
                old = change.old.end;
                new = change.new.end;
            } else if change.old.start <= last {
                return;
            } else {
                break;
            }
        }
        self.selection_rows = Some(first - old + new..=last - old + new);
    }

    /// Walks only the presented rows. A press must touch a text line. A
    /// captured drag may extend through whitespace to its nearest text.
    pub(crate) fn text_point(&self, point: Point, clip: Rect, nearest: bool) -> Option<TextPoint> {
        if clip.is_empty() || !nearest && !clip.contains(point) {
            return None;
        }
        let mut best = None;
        let mut distance = (f32::INFINITY, f32::INFINITY);
        'rows: for row in &self.shown {
            let Some(held) = &row.held else { continue };
            if !nearest && (point.y < row.rect.y || point.y >= row.rect.y + row.rect.h) {
                continue;
            }
            let Some(cursor) = self.index.find_cursor(row.id) else {
                continue;
            };
            let current = self.index.row(&cursor);
            if current.hidden || current.data.rev != held.rev {
                continue;
            }
            for text in held.chunk.texts() {
                let Some(base) = text.selection_start else {
                    continue;
                };
                let x = row.rect.x + text.origin.x;
                let y = row.rect.y + text.origin.y;
                for line in &text.lines.lines {
                    let bounds = Rect::new(
                        x + line.left,
                        y + line.top,
                        line.width.max(1.0),
                        line.height,
                    )
                    .intersect(clip);
                    if bounds.is_empty() || !nearest && !bounds.contains(point) {
                        continue;
                    }
                    let dx = (point.x - point.x.clamp(bounds.x, bounds.x + bounds.w)).abs();
                    let dy = (point.y - point.y.clamp(bounds.y, bounds.y + bounds.h)).abs();
                    let score = (dy, dx);
                    if score >= distance {
                        continue;
                    }
                    let local = Point::new(point.x - x, line.top + line.height / 2.0);
                    best = Some((row.id, held.rev, text, base, local));
                    if score == (0.0, 0.0) {
                        break 'rows;
                    }
                    distance = score;
                }
            }
        }
        let (row, rev, text, base, local) = best?;
        // only walk the winning line's glyphs, even when dragging past an edge.
        let (byte, _) = text.lines.index_at(&text.shaped, local);
        Some(TextPoint {
            row,
            rev,
            byte: base + byte,
        })
    }
}
