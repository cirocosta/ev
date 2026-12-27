//! Which messages of the feed are cut, and where.
//!
//! A prompt's cut follows from its text, so it is made when its rows
//! arrive ([`FeedTab::recut`]). An answer's cut follows from heights, so
//! it is made after a paint that laid out rows of the answer
//! ([`FeedTab::judge_answers`]); the latest answer is never cut, and an
//! answer that was shown whole while the reader was here stays open (the
//! reader may be in the middle of it) with its "View less" control.
//!
//! A cut is the surface's fold on the message's cut row, with the rows
//! after it one level deeper (see `clip`); both go through one
//! `set_rows` and one `mirror`, so the surface and the records agree.

use std::ops::Range;
use std::sync::Arc;

use ev_live::row::model::Role;
use ev_live::{Row, Status, Tree};
use ev_ui::surface::Change;

use super::FeedTab;
use crate::feed::FeedList;
use crate::feed::clip::{Clip, Clips};
use crate::feed::paint::message::{self, SCAN};

/// The most answers laid out in one frame that are judged.
const JUDGE_PER_FRAME: usize = 12;

/// The last answer row within the scan budget, including folded rows.
fn last_answer_row(rows: &Tree<Row>) -> Option<usize> {
    let mut end = rows.len();
    let limit = end.saturating_sub(SCAN);
    while end > limit {
        let leaf = rows.leaf_prefix(end - 1)?;
        let start = end - leaf.len();
        let skip = limit.saturating_sub(start);
        if let Some(at) = leaf[skip..]
            .iter()
            .rposition(|r| message::role_of(&r.body) == Some(Role::Answer))
        {
            return Some(start + skip + at);
        }
        end = start;
    }
    None
}

/// The merged ranges of the indices in `changed`, which come in order.
fn ranges(changed: &[usize]) -> Vec<Change> {
    let mut out: Vec<Change> = Vec::new();
    for &at in changed {
        match out.last_mut() {
            Some(last) if last.new.end == at => {
                last.new.end += 1;
                last.old.end += 1;
            }
            _ => out.push(Change {
                old: at..at + 1,
                new: at..at + 1,
            }),
        }
    }
    out
}

/// Adds to `want` the entries of the message that starts at row `start`
/// whose clip is not the one the rows have.
fn note(
    want: &mut Vec<(usize, u64, Option<Clip>)>,
    clips: &Clips,
    start: usize,
    entries: impl Iterator<Item = (u64, Option<Clip>)>,
) {
    for (offset, (id, clip)) in entries.enumerate() {
        if clips.get(id).copied() != clip {
            want.push((start + offset, id, clip));
        }
    }
}

/// The cuts that follow from the text of the messages among the rows
/// `touched` of `list`, as (index, id, clip) for each row whose clip
/// differs from the one the list has: a prompt is cut by its lines, and
/// an answer that changed starts uncut, each of its rows told to
/// `changed_answer` so its judgment can be dropped. Reads only the list,
/// so a worker can run it.
pub(super) fn wanted_clips(
    list: &FeedList,
    touched: &[Range<usize>],
    mut changed_answer: impl FnMut(u64),
) -> Vec<(usize, u64, Option<Clip>)> {
    let mut want: Vec<(usize, u64, Option<Clip>)> = Vec::new();
    let rows = list.rows();
    let clips = list.clips();
    for range in touched {
        let mut at = range.start;
        while at < range.end.min(rows.len()) {
            let Some((message, role)) = message::message_at(rows, at) else {
                at += 1;
                continue;
            };
            at = message.end;
            if role == Role::User {
                note(
                    &mut want,
                    clips,
                    message.start,
                    message::prompt_clips(rows, message.clone()).into_iter(),
                );
            } else {
                // the cut of an answer comes from heights: start over
                // when its rows changed
                let ids = || rows.range(message.clone()).map(|r| r.id.0);
                for id in ids() {
                    changed_answer(id);
                }
                let head = ids().next().unwrap_or_default();
                let entries = message::answer_clips(head, ids(), message.len(), None, false);
                note(&mut want, clips, message.start, entries);
            }
        }
    }
    want
}

/// `list` with the clips of `want` (index, id, clip) set.
pub(super) fn with_clips(list: &FeedList, want: &[(usize, u64, Option<Clip>)]) -> FeedList {
    let mut clips: Clips = (**list.clips()).clone();
    for &(_, id, clip) in want {
        clips.set(id, clip);
    }
    list.with_clips(Arc::new(clips))
}

impl FeedTab {
    /// Makes the cuts that follow from the text of the messages among
    /// the rows `touched` (indices of the snapshot shown): a prompt is
    /// cut by its lines, and an answer that changed is no longer judged
    /// until it is laid out again.
    pub(super) fn recut(&mut self, touched: &[Range<usize>]) {
        let judged = &mut self.judged;
        let want = wanted_clips(&self.list, touched, |id| {
            judged.remove(&id);
        });
        self.apply_clips(&want);
    }

    /// Cuts the answers that rows in view belong to, from the heights the
    /// surface has for them. Returns whether it changed anything.
    pub(super) fn judge_answers(&mut self, width: f32) -> bool {
        // a cut made now would be lost with the rows a worker is building
        // (and would make the build start over); the rows in view are
        // judged once the new rows are in
        if self.catching() {
            return false;
        }
        let Some(layout) = self.view.layout() else {
            return false;
        };
        // heights of rows still waiting for a prepare are guesses
        if layout.placeholders > 0 || layout.needs_frame {
            return false;
        }
        let view = layout.rows_in_view.clone();
        let width = width.to_bits();
        let mut want: Vec<(usize, u64, Option<Clip>)> = Vec::new();
        let mut judged = 0;
        let mut at = view.start;
        while at < view.end.min(self.list.rows().len()) && judged < JUDGE_PER_FRAME {
            let Some(row) = self.list.rows().get(at) else {
                break;
            };
            let id = row.id.0;
            if message::role_of(&row.body) != Some(Role::Answer)
                || self.judged.get(&id) == Some(&width)
            {
                at += 1;
                continue;
            }
            let Some((message, _)) = message::message_at(self.list.rows(), at) else {
                at += 1;
                continue;
            };
            let ids = || self.list.rows().range(message.clone()).map(|r| r.id.0);
            let head = ids().next().unwrap_or_default();
            let surface = self.view.surface();
            let cut = if Some(head) == self.latest {
                None
            } else {
                message::answer_cut(self.list.rows().range(message.clone()).take(SCAN).map(|r| {
                    (
                        surface.row_rect(r.id.0).map_or(0.0, |rect| rect.h),
                        message::Table::of(&r.body),
                    )
                }))
            };
            // narrower, it may be too long: the reader keeps what they saw
            if cut.is_none() {
                self.sticky.insert(head);
            }
            let entries =
                message::answer_clips(head, ids(), message.len(), cut, self.sticky.contains(&head));
            for (offset, (id, clip)) in entries.enumerate() {
                self.judged.insert(id, width);
                if self.list.clips().get(id).copied() != clip {
                    want.push((message.start + offset, id, clip));
                }
            }
            judged += 1;
            at = message.end;
        }
        !want.is_empty() && {
            self.apply_clips(&want);
            true
        }
    }

    /// Notes which answer is the latest.
    pub(super) fn track_latest(&mut self) {
        let rows = self.list.rows();
        let latest = last_answer_row(rows)
            .and_then(|at| message::message_at(rows, at))
            .and_then(|(message, _)| rows.get(message.start).map(|r| r.id.0));
        if latest == self.latest {
            return;
        }
        // an answer the reader was reading stays as it is while they are
        // here: it is judged again, and kept open
        if let Some(previous) = self.latest.filter(|_| self.snap.status == Status::Live) {
            self.sticky.insert(previous);
        }
        self.judged.clear();
        self.latest = latest;
    }

    /// Sets the clips of the rows in `want` (index, id, clip) and tells
    /// the surface.
    fn apply_clips(&mut self, want: &[(usize, u64, Option<Clip>)]) {
        if want.is_empty() {
            return;
        }
        self.list = with_clips(&self.list, want);
        let indices: Vec<usize> = want.iter().map(|w| w.0).collect();
        let changes = ranges(&indices);
        self.view
            .surface_mut()
            .set_rows(self.list.clone(), &changes);
        self.mirror(&changes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_live::{Fold, RowBody, RowId};

    #[test]
    fn latest_answer_counts_folded_rows_and_stops_at_the_cap() {
        let row = |id, depth, fold, role| Row {
            id: RowId(id),
            rev: 0,
            depth,
            fold,
            body: Arc::new(RowBody::Text(
                ev_live::row::internals::parse("text", role)
                    .blocks
                    .remove(0),
            )),
        };
        let mut rows = Tree::new();
        assert_eq!(last_answer_row(&rows), None);
        rows.push(row(0, 0, Fold::Closed, Role::User));
        rows.push(row(1, 1, Fold::None, Role::Answer));
        let mut note = row(2, 1, Fold::None, Role::Note);
        for at in 2..=SCAN {
            note.id = RowId(at as u64);
            rows.push(note.clone());
        }
        assert_eq!(last_answer_row(&rows), Some(1));
        note.id = RowId((SCAN + 1) as u64);
        rows.push(note);
        assert_eq!(last_answer_row(&rows), None);
        rows.set(3, row(3, 1, Fold::None, Role::Answer));
        rows.push(row((SCAN + 2) as u64, 0, Fold::None, Role::Answer));
        assert_eq!(last_answer_row(&rows), Some(SCAN + 2));
    }
}
