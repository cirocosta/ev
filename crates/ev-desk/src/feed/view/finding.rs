//! Search on a feed tab: starting it, taking the worker's matches, moving
//! between them, and leaving.
//!
//! What the UI thread does for a search is bounded by the rows near the
//! view, never by the rows of the session: the matches are looked up by
//! row id when a row is painted, and a new set of matches asks the
//! surface to prepare again only the rows within [`WINDOW`] rows of the
//! view (rows farther away that still hold a chunk keep it until the
//! surface lets it go; the rows it prepares later read the current
//! matches). Every row the UI thread reads here is counted in
//! `Search::ui_rows`.

use ev_host::Waker;
use ev_live::RowBody;
use ev_ui::surface::Change;
use ev_ui::{FrameRequest, SurfaceView};

use super::FeedTab;
use crate::feed::clip::ClipKind;
use crate::feed::model::one;
use crate::feed::paint::message::lines_end;
use crate::feed::search::{Look, Match, QUERY_LIMIT, Search};

/// The rows around the view whose paint a new set of matches asks for.
const WINDOW: usize = 400;
/// The most rows looked at to find a match's row from its hint.
const NEAR: usize = 5000;

impl FeedTab {
    /// Begins a search, or goes back to the query of the one that runs.
    pub fn start_search(&mut self, waker: &Waker) {
        let anchor = self.view.surface().anchor();
        match &mut self.search {
            Some(search) => search.edit(),
            None => self.search = Some(Search::new(waker.clone(), anchor)),
        }
    }

    /// Whether a search shows.
    pub fn searching(&self) -> bool {
        self.search.is_some()
    }

    /// The search, when one shows.
    pub fn search(&mut self) -> Option<&mut Search> {
        self.search.as_mut()
    }

    /// The query the matches are for, and how many there are, when a
    /// search shows and its scan is done.
    pub fn found(&self) -> Option<(&str, usize)> {
        let search = self.search.as_ref()?;
        (!search.scanning()).then(|| (search.query(), search.set().len()))
    }

    /// Tells the set of matches shown from every other (a rescan makes a
    /// new one).
    pub fn search_epoch(&self) -> Option<u64> {
        self.search.as_ref().map(|s| s.set().epoch())
    }

    /// A finished scan waits for the next frame to take it.
    pub fn search_ready(&self) -> bool {
        self.search.as_ref().is_some_and(Search::ready)
    }

    /// The query in the field changed: scan for it. A query is cut at
    /// 4 KiB.
    pub fn search_changed(&mut self) {
        let Some(search) = &mut self.search else {
            return;
        };
        if search.field.text().len() > QUERY_LIMIT {
            let text = search.field.text();
            let mut end = QUERY_LIMIT;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            let cut = text[..end].to_owned();
            search.field.set_text(&cut);
        }
        let query = search.field.text().to_owned();
        search.start(self.list.rows().clone(), &query);
        // the old matches are not this query's: stop painting them
        let current = search.current();
        let look = Look {
            set: std::sync::Arc::clone(search.set()),
            current,
        };
        self.list = self.list.with_look(Some(look));
        self.refresh_window();
    }

    /// Esc in the field of a kept query: the kept query comes back.
    pub fn search_restore(&mut self) -> bool {
        let Some(query) = self.search.as_mut().and_then(Search::restore) else {
            return false;
        };
        if let Some(search) = &mut self.search
            && search.query() != query
        {
            search.start(self.list.rows().clone(), &query);
        }
        true
    }

    /// Takes the newest scan's matches when one finished; goes to the
    /// first match of a new query; scans again when the snapshot moved
    /// under the matches. Returns whether the folds changed.
    pub fn frame_search(&mut self, cx: &mut impl FrameRequest) -> bool {
        let mut opened = false;
        let Some(search) = &mut self.search else {
            return false;
        };
        if search.poll().is_some() {
            let look = Look {
                set: std::sync::Arc::clone(search.set()),
                current: search.current(),
            };
            self.list = self.list.with_look(Some(look));
            self.refresh_window();
            cx.request_frame();
            let top = self.view.layout().map_or(0, |l| l.rows_in_view.start);
            let jump = self.search.as_mut().is_some_and(Search::take_jump);
            if jump
                && let Some(search) = &mut self.search
                // the first match from the reader's place, wrapping
                && let Some(first) = search.set().first_from(top).or(Some(0))
                && let Some(found) = search.go_to(first).cloned()
            {
                opened = self.reveal_match(&found, cx);
            }
        }
        if let Some(search) = &mut self.search
            && search.is_stale()
            && !search.scanning()
        {
            // the rows moved on (the answer streams): the matches follow
            let query = search.query().to_owned();
            search.start(self.list.rows().clone(), &query);
        }
        opened
    }

    /// The snapshot changed: the matches may be out of date.
    pub(super) fn search_stale(&mut self) {
        if let Some(search) = &mut self.search {
            search.mark_stale();
        }
    }

    /// Asks to show the row with `id` in the next frame: what hides it
    /// opens, and the view scrolls the minimum. For links that cite a row.
    pub fn show_row(&mut self, id: u64) {
        self.reveal = Some(id);
    }

    /// Carries out [`FeedTab::show_row`]. Returns whether a fold opened.
    pub fn frame_reveal(&mut self, cx: &mut impl FrameRequest) -> bool {
        let Some(id) = self.reveal.take() else {
            return false;
        };
        // a click's walk: bounded by the rows, once, never per frame
        let Some(index) = self.list.rows().iter().position(|r| r.id.0 == id) else {
            return false;
        };
        let before = self.list.folds().clone();
        self.open_to(index);
        let changed = *before != **self.list.folds();
        // the view moves to the row: it no longer places the reader
        self.placing = false;
        SurfaceView::reveal(&mut self.view, cx, id);
        cx.request_frame();
        changed
    }

    /// Moves to the next or the previous match and shows it. Returns
    /// whether the folds changed (the match was inside something folded).
    pub fn search_step(&mut self, forward: bool, cx: &mut impl FrameRequest) -> bool {
        let Some(search) = &mut self.search else {
            return false;
        };
        let before = search
            .current()
            .and_then(|at| search.set().get(at))
            .cloned();
        let Some(found) = search.step(forward).cloned() else {
            return false;
        };
        let look = Look {
            set: std::sync::Arc::clone(search.set()),
            current: search.current(),
        };
        self.list = self.list.with_look(Some(look));
        // the match the reader leaves paints as an ordinary one, wherever
        // it is; the one they go to is opened and shown
        if let Some(before) = before {
            self.refresh_row(&before);
        }
        let opened = self.reveal_match(&found, cx);
        self.refresh_window();
        cx.request_frame();
        opened
    }

    /// Shows the match: opens what hides its row, then scrolls the
    /// minimum. Returns whether a fold opened.
    fn reveal_match(&mut self, found: &Match, cx: &mut impl FrameRequest) -> bool {
        let Some(index) = self.locate(found) else {
            return false;
        };
        let before = self.list.folds().clone();
        self.open_to(index);
        self.open_cut_for(index, found.range.start as usize);
        let changed = *before != **self.list.folds();
        self.placing = false;
        SurfaceView::reveal(&mut self.view, cx, found.row);
        changed
    }

    /// Opens the cut message the row at `index` is in when the text at
    /// `offset` of the row is part of what the cut hides.
    fn open_cut_for(&mut self, index: usize, offset: usize) {
        let Some(cut) = self.list.cut_of(index) else {
            return;
        };
        let Some(fold) = self.list.fold_at(cut).filter(|f| !f.open) else {
            return;
        };
        // the cut row shows the start of its text; the rows after it show
        // nothing while it is closed
        let hidden = cut != index
            || self.list.rows().get(cut).is_some_and(|row| {
                matches!(
                    (&*row.body, self.list.clips().get(row.id.0).map(|c| c.kind)),
                    (RowBody::Text(block), Some(ClipKind::Cut { lines, .. }))
                        if lines != u32::MAX && offset >= lines_end(&block.text, lines)
                )
            });
        if hidden {
            let _ = fold;
            self.toggle(cut);
        }
    }

    /// The index of the match's row in the snapshot shown: where the scan
    /// found it, or the nearest place that has it if rows moved.
    fn locate(&mut self, found: &Match) -> Option<usize> {
        let hint = found.index as usize;
        let rows = self.list.rows();
        let mut seen = 1;
        let mut at = None;
        if rows.get(hint).is_some_and(|r| r.id.0 == found.row) {
            at = Some(hint);
        } else {
            for step in 1..=NEAR {
                seen += 2;
                let below = hint.checked_sub(step);
                let above = hint + step;
                if let Some(i) = below.filter(|&i| rows.get(i).is_some_and(|r| r.id.0 == found.row))
                {
                    at = Some(i);
                    break;
                }
                if rows.get(above).is_some_and(|r| r.id.0 == found.row) {
                    at = Some(above);
                    break;
                }
                if below.is_none() && above >= rows.len() {
                    break;
                }
            }
        }
        if let Some(search) = &mut self.search {
            search.touched(seen);
        }
        at
    }

    /// The rows around the view paint again with the current matches.
    fn refresh_window(&mut self) {
        let len = self.list.rows().len();
        let view = self
            .view
            .layout()
            .map_or(0..len.min(2 * WINDOW), |l| l.rows_in_view.clone());
        let range = view.start.saturating_sub(WINDOW)..(view.end + WINDOW).min(len);
        if range.is_empty() {
            return;
        }
        if let Some(search) = &mut self.search {
            search.touched(range.len());
        }
        let changes = [Change {
            old: range.clone(),
            new: range,
        }];
        self.view
            .surface_mut()
            .set_rows(self.list.clone(), &changes);
    }

    /// One row paints again.
    fn refresh_row(&mut self, found: &Match) {
        if let Some(index) = self.locate(found) {
            self.view
                .surface_mut()
                .set_rows(self.list.clone(), &[one(index)]);
        }
    }

    /// Leaves search: the matches stop painting and the reader goes back
    /// to where they were. Returns the place, for the caller to scroll to.
    pub fn leave_search(&mut self, cx: &mut impl FrameRequest) {
        let Some(search) = self.search.take() else {
            return;
        };
        let saved = search.saved();
        // leaving with a current match stays at it: the reader looked for
        // it; with none, the view goes back to where it was
        let at_match = search.current().is_some();
        drop(search);
        self.list = self.list.with_look(None);
        self.refresh_window();
        self.restore = None;
        self.placing = false;
        if !at_match {
            self.view.scroll_to(cx, saved);
        }
    }
}
