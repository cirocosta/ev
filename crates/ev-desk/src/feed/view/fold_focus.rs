//! The keyboard's place among the feed's fold headings: a
//! group, a thought, a call. The feed keeps the keyboard; the place is
//! the stable id of one heading row, so it survives snapshots, scrolling
//! and new turns. Tab and Shift-Tab step through the headings in view,
//! reading only the rows the view shows and skipping a closed fold's rows
//! whole; Enter and Space toggle the heading as a click does. With no
//! place set, a frame does no work for it.

use std::fmt::Write as _;

use ev_draw::geom::Rect;

use super::FeedTab;

/// The keyboard's heading and what a screen reader is told of it.
#[derive(Default)]
pub(super) struct FoldFocus {
    id: Option<u64>,
    /// The heading's words at the cached revision and fold state.
    label: String,
    rev: u32,
    open: bool,
}

impl FeedTab {
    /// Moves the keyboard to the next heading in view after the one it is
    /// on (the first in view when it is on none or on one scrolled away),
    /// or to the previous with `forward` false. Returns false, clearing
    /// the place, when no heading is left that way: the keyboard leaves
    /// the feed.
    pub fn step_fold_focus(&mut self, forward: bool) -> bool {
        let found = self.next_heading(forward);
        self.fold_focus.id = found.map(|(_, id)| id);
        if let Some((index, _)) = found {
            self.label_heading(index);
        }
        found.is_some()
    }

    fn next_heading(&self, forward: bool) -> Option<(usize, u64)> {
        let view = self.view.layout()?.rows_in_view.clone();
        let surface = self.view.surface();
        let shown = |at: usize| !surface.is_hidden(at);
        let step = |at: usize| {
            if forward {
                surface.shown_below(at)
            } else {
                surface.shown_above(at)
            }
        };
        let current = self
            .fold_focus
            .id
            .and_then(|id| surface.row_index(id))
            .filter(|&at| view.contains(&at) && shown(at));
        let mut at = match (current, forward) {
            (Some(at), _) => step(at),
            (None, true) if shown(view.start) => Some(view.start),
            (None, true) => surface
                .shown_above(view.start)
                .and_then(|at| surface.shown_below(at)),
            // a hidden last row shows as the fold that hides it
            (None, false) => view.end.checked_sub(1).and_then(|last| {
                if shown(last) {
                    Some(last)
                } else {
                    surface.shown_above(last)
                }
            }),
        };
        while let Some(index) = at.filter(|at| view.contains(at)) {
            if let Some(fold) = self.list.fold_at(index)
                && surface.row_rect(fold.id).is_some_and(|r| r.h > 0.5)
            {
                return Some((index, fold.id));
            }
            at = step(index);
        }
        None
    }

    fn label_heading(&mut self, index: usize) {
        let open = self.list.fold_at(index).is_some_and(|fold| fold.open);
        let focus = &mut self.fold_focus;
        focus.open = open;
        focus.label.clear();
        if let Some(row) = self.list.rows().get(index) {
            focus.rev = row.rev;
            match &*row.body {
                ev_live::RowBody::Group(head) => focus.label.push_str(head.title(open)),
                ev_live::RowBody::Question(question) => {
                    let words = question.queries.first().map_or("", |query| query.words());
                    for line in words.lines() {
                        if !focus.label.is_empty() {
                            focus.label.push(' ');
                        }
                        focus.label.push_str(line);
                    }
                }
                _ => {
                    let words = super::super::copy::row_text(&row.body);
                    focus
                        .label
                        .push_str(words.lines().next().unwrap_or_default());
                }
            }
        }
        let state = if open { "expanded" } else { "collapsed" };
        let _ = write!(focus.label, ", {state}");
    }

    /// The row of the keyboard's heading, kept true to the rows: a heading
    /// a closed fold now hides hands the place to that fold, and a heading
    /// that is gone leaves the keyboard on the feed. One lookup by id.
    pub fn fold_focus_index(&mut self) -> Option<usize> {
        let id = self.fold_focus.id?;
        let surface = self.view.surface();
        let Some(mut at) = surface.row_index(id) else {
            self.fold_focus.id = None;
            return None;
        };
        if surface.is_hidden(at) {
            let Some(fold) = surface
                .shown_above(at)
                .and_then(|above| self.list.fold_at(above).map(|f| (above, f.id)))
            else {
                self.fold_focus.id = None;
                return None;
            };
            at = fold.0;
            self.fold_focus.id = Some(fold.1);
            self.label_heading(at);
        }
        // a heading scrolled out of view lets go: no invisible ring, and no
        // Enter or Space on a row the reader cannot see. Tab starts again
        // from the rows in view.
        if !self
            .view
            .layout()
            .is_some_and(|layout| layout.rows_in_view.contains(&at))
        {
            self.fold_focus.id = None;
            return None;
        }
        Some(at)
    }

    /// Where the keyboard's heading is on screen and what it says, when
    /// it is in view; refresh its words on a row or fold change.
    pub fn fold_focus_ring(&mut self) -> Option<(Rect, &str)> {
        use ev_ui::surface::{Row as _, RowList as _};
        let index = self.fold_focus_index()?;
        let id = self.fold_focus.id?;
        let open = self.list.fold_at(index).is_some_and(|fold| fold.open);
        let rev = self.list.rows().get(index)?.rev;
        if open != self.fold_focus.open || rev != self.fold_focus.rev {
            self.label_heading(index);
        }
        let surface = self.view.surface();
        // an open turn draws no header, only the space above its prompt:
        // the ring goes around the prompt, the row that starts the turn
        let open_turn = open
            && self
                .list
                .rows()
                .get(index)
                .is_some_and(|row| matches!(&*row.body, ev_live::RowBody::Turn(_)));
        let ringed = if open_turn {
            surface.shown_below(index).unwrap_or(index)
        } else {
            index
        };
        let row = self.list.get(ringed)?;
        let mut rect = surface.row_rect(if ringed == index { id } else { row.id() })?;
        // the ring holds what the row draws, not the gap above it
        let gap = crate::feed::paint::gap_above(&row).min(rect.h);
        rect.y += gap;
        rect.h -= gap;
        Some((rect, &self.fold_focus.label))
    }

    /// Whether the keyboard is on a heading.
    pub fn has_fold_focus(&self) -> bool {
        self.fold_focus.id.is_some()
    }

    /// Takes the keyboard off the headings, back to the feed.
    pub fn clear_fold_focus(&mut self) {
        self.fold_focus.id = None;
    }
}
