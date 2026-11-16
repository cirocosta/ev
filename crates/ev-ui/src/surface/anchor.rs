//! Anchoring and scrolling. The scroll position is derived from the
//! anchor on every layout: `scroll = top(anchor row) - offset`, clamped to
//! the content. Nothing stores an absolute offset, so a height that changes
//! above the view moves the scroll position and not the anchored row.
//!
//! Re-anchoring happens in three places only: a scroll (the row at the new
//! position becomes the anchor, or `Tail` at the end), a clamp (content
//! shrank under the anchor), and the loss of the anchor row (a removal, or
//! a fold that hides it).
//!
//! Costs: O(log m + chunk size) per call.

use ev_draw::geom::Rect;

use super::state::Surface;
use super::{Anchor, Change, Prepare, RowList};

/// Positions closer than this are the same position.
const EPSILON: f64 = 1e-6;

impl<L: RowList, P: Prepare<Row = L::Row>> Surface<L, P> {
    /// What the surface keeps still.
    pub fn anchor(&self) -> Anchor {
        self.anchor
    }

    /// Moves the anchor.
    pub fn scroll_to(&mut self, anchor: Anchor) {
        self.anchor = anchor;
        self.touch();
    }

    /// Scrolls by a wheel or trackpad delta in logical pixels. Moving up
    /// leaves `Tail`; reaching the end returns to it.
    pub fn scroll_by(&mut self, dy: f32) {
        let scroll = self.resolve_scroll();
        self.set_scroll(scroll + f64::from(dy));
    }

    /// Sets how much of the viewport's top a floating bar covers (a find
    /// bar over a feed): [`Surface::reveal`] shows a row below it. Zero
    /// for none.
    pub fn set_reveal_inset(&mut self, top: f32) {
        self.reveal_inset = top.max(0.0);
    }

    /// Scrolls the minimum needed to show a row below the reveal inset,
    /// unfolding its ancestors.
    pub fn reveal(&mut self, id: u64) {
        let Some(mut at) = self.index.find(id) else {
            return;
        };
        let start = at;
        while let Some(parent) = self.index.parent(at) {
            let parent_id = self.index.get(parent).map(|r| r.id);
            if let Some(pid) = parent_id.filter(|p| self.folded.contains(p)) {
                self.set_folded(pid, false);
            }
            at = parent;
        }
        let Some(row) = self.index.get(start) else {
            return;
        };
        let (top, height) = (self.index.top(start), f64::from(row.height));
        let (scroll, view) = (self.resolve_scroll(), f64::from(self.viewport.h));
        // the part of the viewport a float covers does not show the row
        let inset = f64::from(self.reveal_inset).min(view);
        if top < scroll + inset || height >= view - inset {
            self.set_scroll(top - inset);
        } else if top + height > scroll + view {
            self.set_scroll(top + height - view);
        }
    }

    /// Moves the anchor to the top of the first row.
    pub fn scroll_to_top(&mut self) {
        if let Some(id) = self.index.get(0).map(|r| r.id) {
            self.scroll_to(Anchor::Row { id, offset: 0.0 });
        }
    }

    /// The window rectangle of a row as of now (it may lie outside the
    /// viewport), if the row exists.
    pub fn row_rect(&self, id: u64) -> Option<Rect> {
        let at = self.index.find(id)?;
        let height = self.index.get(at)?.height;
        let top = self.row_top(id)?;
        Some(Rect::new(self.viewport.x, top, self.viewport.w, height))
    }

    /// The window y of a row's top as of now, if the row exists.
    pub fn row_top(&self, id: u64) -> Option<f32> {
        let i = self.index.find(id)?;
        let y = self.index.top(i) - self.resolve_scroll();
        #[allow(clippy::cast_possible_truncation)] // relative to the view: small
        Some(self.viewport.y + y as f32)
    }

    pub(super) fn max_scroll(&self) -> f64 {
        (self.index.total() - f64::from(self.viewport.h)).max(0.0)
    }

    /// The scroll position the anchor gives, unclamped.
    fn raw_scroll(&self) -> Option<f64> {
        match self.anchor {
            Anchor::Tail => Some(self.max_scroll()),
            Anchor::Row { id, offset } => {
                let i = self.index.find(id)?;
                Some(self.index.top(i) - f64::from(offset))
            }
        }
    }

    /// The scroll position, clamped to the content.
    pub(super) fn resolve_scroll(&self) -> f64 {
        self.raw_scroll()
            .map_or(0.0, |y| y.clamp(0.0, self.max_scroll()))
    }

    /// Like `resolve_scroll`, and re-anchors when the anchor lies outside
    /// the content (the content shrank) or its row is gone.
    pub(super) fn settle(&mut self) -> f64 {
        let max = self.max_scroll();
        match self.raw_scroll() {
            Some(y) if (-EPSILON..=max + EPSILON).contains(&y) => y.clamp(0.0, max),
            raw => {
                let y = raw.map_or(0.0, |y| y.clamp(0.0, max));
                self.anchor = self.anchor_at(y);
                y
            }
        }
    }

    /// The anchor that holds the row at `y` where it is.
    fn anchor_at(&self, y: f64) -> Anchor {
        let Some(i) = self.index.row_at(y) else {
            return Anchor::Tail;
        };
        let Some(row) = self.index.get(i) else {
            return Anchor::Tail;
        };
        #[allow(clippy::cast_possible_truncation)] // within one row of the view
        let offset = (self.index.top(i) - y) as f32;
        Anchor::Row { id: row.id, offset }
    }

    fn set_scroll(&mut self, y: f64) {
        let max = self.max_scroll();
        let y = y.clamp(0.0, max);
        self.anchor = if y >= max - EPSILON {
            Anchor::Tail
        } else {
            self.anchor_at(y)
        };
        self.touch();
    }

    /// Repairs the anchor after a snapshot: when its row is gone the
    /// nearest surviving row takes over at the same screen position (the
    /// following row first, then the preceding one), and a row that a fold
    /// now hides gives way to the fold. `before` is the anchor row's id and
    /// its index in the previous snapshot.
    pub(super) fn fix_anchor(
        &mut self,
        before: Option<(u64, usize)>,
        changes: &[Change],
        scroll_before: f64,
    ) {
        let Anchor::Row { id, offset } = self.anchor else {
            return;
        };
        if self.index.find(id).is_none() {
            let len = self.index.len();
            let Some((_, old)) = before.filter(|_| len > 0) else {
                self.anchor = Anchor::Tail;
                return;
            };
            let mut delta = 0isize;
            let mut next = None;
            for change in changes {
                if old < change.old.start {
                    break;
                }
                if old < change.old.end {
                    next = Some(change.new.end);
                    break;
                }
                delta += change.new.len().cast_signed() - change.old.len().cast_signed();
            }
            let at = next.unwrap_or_else(|| old.saturating_add_signed(delta));
            self.anchor = match self.index.get(at) {
                Some(row) => Anchor::Row { id: row.id, offset },
                None => match self.index.get(len - 1) {
                    Some(prev) => Anchor::Row {
                        id: prev.id,
                        offset: offset - prev.height,
                    },
                    None => Anchor::Tail,
                },
            };
        }
        self.hand_over_to_fold(scroll_before);
    }

    /// When the anchor row is hidden, the folded ancestor that hides it
    /// becomes the anchor, at the screen position the ancestor had.
    pub(super) fn hand_over_to_fold(&mut self, scroll_before: f64) {
        let Anchor::Row { id, .. } = self.anchor else {
            return;
        };
        let Some(mut at) = self.index.find(id) else {
            return;
        };
        if !self.index.get(at).is_some_and(|r| r.hidden) {
            return;
        }
        // the first visible ancestor is the outermost fold that hides the row
        while self.index.get(at).is_some_and(|r| r.hidden) {
            match self.index.parent(at) {
                Some(parent) => at = parent,
                None => break,
            }
        }
        let Some(row) = self.index.get(at) else {
            return;
        };
        #[allow(clippy::cast_possible_truncation)] // within a screen of the view
        let offset = (self.index.top(at) - scroll_before) as f32;
        self.anchor = Anchor::Row { id: row.id, offset };
    }
}
