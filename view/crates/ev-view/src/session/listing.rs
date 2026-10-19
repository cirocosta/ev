//! The transcript list: laying its rows out again as the session and
//! the reader's folds change, measuring only the rows that changed, and
//! keeping the reader's place.

use ev_protocol::{Entry, Item};
use gpui::{Context, ListOffset, Pixels, px};

use super::rows::{Row, TestRow, row_entry, rows_with, runs, shape, stream_rows, voice_rows};
use super::{Key, SessionView, flip};
use crate::tools;

impl SessionView {
    /// Keeps the last row in view when it was.
    pub(super) fn keep_tail(&self) {
        if self.at_tail.get() {
            // past the end: the list clamps it to show the last rows, even
            // before it has measured them.
            self.list.scroll_to(ListOffset {
                item_ix: self.rows.len(),
                offset_in_item: px(0.),
            });
        }
    }

    /// Lays the rows out again and has the list measure only those that
    /// changed: a splice moves a reader scrolled inside it to its start.
    pub(super) fn relayout(&mut self, reset: bool) {
        self.relayout_from(reset, 0);
    }

    /// Lays out the rows of the entries from `from` on, when nothing else
    /// changed the rows of those before it.
    pub(super) fn relayout_from(&mut self, reset: bool, from: usize) {
        let _trace = crate::perf::span("relayout");
        // new comments may land on the rows of any entry.
        let placed = self.reviewing.placed_for;
        self.place();
        let from = if reset || placed != self.reviewing.placed_for {
            0
        } else {
            from
        };
        let kept = self.rows.partition_point(|(row, _)| row_entry(*row) < from);
        let mut rows: Vec<(Row, u64)> = rows_with(
            &self.transcript,
            &self.folds,
            &self.children,
            &self.tool_views,
            from,
        )
        .into_iter()
        .map(|row| {
            let shape = shape(&self.transcript, &self.folds, &self.children, row)
                ^ self.draft_shape(row)
                ^ self.comment_shape(row)
                ^ self.verdict_shape(row)
                ^ self.voice_shape(row);
            (row, shape)
        })
        .collect();
        rows.extend(stream_rows(
            &self.transcript,
            &self.folds,
            &self.streamed,
            &mut self.stream_markdown,
        ));
        rows.extend(voice_rows(&self.transcript, &self.voice_lines));
        if reset {
            self.list.reset(rows.len());
        } else {
            let old = &self.rows[kept..];
            let same = |(a, b): (&(Row, u64), &(Row, u64))| a == b;
            let prefix = old.iter().zip(&rows).take_while(|p| same(*p)).count();
            let room = old.len().min(rows.len()) - prefix;
            let suffix = old
                .iter()
                .rev()
                .zip(rows.iter().rev())
                .take(room)
                .take_while(|p| same(*p))
                .count();
            if prefix + suffix != old.len() || old.len() != rows.len() {
                let count = rows.len() - prefix - suffix;
                let range = kept + prefix..kept + old.len() - suffix;
                self.splice(range, &rows[prefix..prefix + count]);
            }
        }
        self.rows.truncate(kept);
        self.rows.extend(rows);
        if self.changing.open {
            self.changing.forget();
            self.relayout_pane();
        }
    }

    /// Has the list measure the rows in `range` again, now `new`. The
    /// list would move a reader scrolled inside them to their start: one
    /// on a row that stays, though it changed, or inside the streaming
    /// rows, whose text only grew or became its message, stays where they
    /// were.
    fn splice(&self, range: std::ops::Range<usize>, new: &[(Row, u64)]) {
        let top = self.list.logical_scroll_top();
        let keep = match self.rows.get(top.item_ix) {
            _ if !range.contains(&top.item_ix) => None,
            Some((Row::Stream(..), _)) => Some(ListOffset {
                item_ix: range.start,
                offset_in_item: self.offset_below(range.start, top),
            }),
            // a row that stays, even when it grew, such as by a comment
            // under one of its blocks, keeps the reader's place in it.
            Some((old, _)) => new
                .iter()
                .position(|(row, _)| row == old)
                .map(|at| ListOffset {
                    item_ix: range.start + at,
                    offset_in_item: top.offset_in_item,
                }),
            None => None,
        };
        self.list.splice(range, new.len());
        if let Some(top) = keep {
            self.list.scroll_to(top);
        }
    }

    /// How far `top` is below the start of row `ix`, by the heights the
    /// list measured.
    fn offset_below(&self, ix: usize, top: ListOffset) -> Pixels {
        let at = |offset: ListOffset| {
            self.list.scroll_to(offset);
            -self.list.scroll_px_offset_for_scrollbar().y
        };
        let start = at(ListOffset {
            item_ix: ix,
            offset_in_item: px(0.),
        });
        at(top) - start
    }

    /// Measures the streaming rows again as the text grows: the rows of
    /// blocks that became final and the last one. Text frames change no
    /// other row.
    pub(super) fn restream(&mut self) {
        let new = stream_rows(
            &self.transcript,
            &self.folds,
            &self.streamed,
            &mut self.stream_markdown,
        );
        let voice = self.tail_start(|row| matches!(row, Row::Voice(..)));
        let start = self
            .rows
            .iter()
            .position(|(row, _)| matches!(row, Row::Stream(..)))
            .unwrap_or(voice);
        self.replace_tail(start, voice, new);
    }

    /// Measures the rows of the lines being spoken again: a line that
    /// grew, one that started, or one whose final words landed.
    pub(super) fn revoice(&mut self) {
        let new = voice_rows(&self.transcript, &self.voice_lines);
        let start = self.tail_start(|row| matches!(row, Row::Voice(..)));
        self.replace_tail(start, self.rows.len(), new);
    }

    /// Where the rows that `tail` matches start, at the end of the list.
    fn tail_start(&self, tail: impl Fn(&Row) -> bool) -> usize {
        self.rows
            .iter()
            .position(|(row, _)| tail(row))
            .unwrap_or(self.rows.len())
    }

    /// Replaces the rows from `start` to `end` with `new`, measuring only
    /// those after their common start.
    fn replace_tail(&mut self, start: usize, end: usize, new: Vec<(Row, u64)>) {
        let old = &self.rows[start..end];
        let same = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
        if same == old.len() && same == new.len() {
            return;
        }
        self.splice(start + same..end, &new[same..]);
        self.rows.splice(start..end, new);
    }

    /// Shows or hides a tool call's output, or a subagent's child.
    pub fn toggle(&mut self, key: Key, cx: &mut Context<Self>) {
        flip(&mut self.folds.calls, key);
        self.sync_children(cx);
        self.relayout(false);
        cx.notify();
    }

    /// Shows all of a long prompt or of a call's output, or only its start.
    pub fn toggle_full(&mut self, key: Key, cx: &mut Context<Self>) {
        flip(&mut self.folds.full, key);
        self.relayout(false);
        cx.notify();
    }

    /// Shows a message's diagram as its source, or as a diagram again.
    pub fn toggle_source(&mut self, key: Key, hash: u64, cx: &mut Context<Self>) {
        flip(&mut self.folds.sources, (key, hash));
        self.relayout(false);
        cx.notify();
    }

    /// Opens a plan into its steps, or folds it to its line.
    pub fn toggle_plan(&mut self, key: Key, cx: &mut Context<Self>) {
        flip(&mut self.folds.plans, key);
        self.relayout(false);
        cx.notify();
    }

    /// Opens a file of a test run into its cases, or a case into its
    /// message, or folds it.
    pub(super) fn toggle_test(&mut self, row: TestRow, cx: &mut Context<Self>) {
        flip(&mut self.folds.tests, (row.key(), row.file, row.case));
        self.relayout(false);
        cx.notify();
    }

    pub fn toggle_setup(&mut self, entry: usize, cx: &mut Context<Self>) {
        flip(&mut self.folds.setup, entry);
        self.relayout(false);
        cx.notify();
    }

    /// Opens a run of tool calls into one line per call, or closes it.
    pub fn toggle_run(&mut self, key: Key, cx: &mut Context<Self>) {
        flip(&mut self.folds.runs, key);
        self.relayout(false);
        cx.notify();
    }

    /// Folds a turn into its header, or unfolds it.
    pub fn toggle_turn(&mut self, entry: usize, cx: &mut Context<Self>) {
        flip(&mut self.folds.open, entry);
        self.at_tail.set(false);
        self.relayout(false);
        cx.notify();
    }

    /// Folds every turn, or unfolds them all when all are folded.
    pub(super) fn toggle_all(&mut self, cx: &mut Context<Self>) {
        self.fold_all(!self.folds.open.is_empty(), cx);
    }

    pub(super) fn fold_all(&mut self, fold: bool, cx: &mut Context<Self>) {
        if fold {
            self.folds.open.clear();
        } else {
            self.folds.open.extend(self.turn_entries());
        }
        self.at_tail.set(false);
        self.relayout(false);
        cx.notify();
    }

    /// Scrolls the transcript to an item, such as a clicked timeline bar.
    pub fn reveal(&mut self, key: (usize, usize), cx: &mut Context<Self>) {
        self.folds.open.insert(key.0);
        if let Some(Entry::Turn(turn)) = self.transcript.entries.get(key.0)
            && let Some((start, _)) = runs(turn).into_iter().find(|r| r.0 <= key.1 && key.1 < r.1)
        {
            self.folds.runs.insert(Key::top(key.0, start));
        }
        self.relayout(false);
        if let Some(ix) = self.rows.iter().position(
            |(row, _)| matches!(*row, Row::Item(e, i) | Row::Nested(e, i) if (e, i) == key),
        ) {
            self.at_tail.set(false);
            self.list.scroll_to(ListOffset {
                item_ix: ix,
                offset_in_item: px(0.),
            });
            cx.notify();
        }
    }

    /// Jumps to a call from the inspector: reveals it and opens its
    /// output.
    pub fn jump(&mut self, key: (usize, usize), cx: &mut Context<Self>) {
        let call = Key::top(key.0, key.1);
        // a diff shows unless folded; other output shows once opened.
        let diff = match self.transcript.entries.get(key.0) {
            Some(Entry::Turn(turn)) => matches!(turn.items.get(key.1),
                Some(Item::Tool(t)) if tools::has_diff(&t.call, t.result.as_ref())),
            _ => false,
        };
        if diff {
            self.folds.calls.remove(&call);
        } else {
            self.folds.calls.insert(call);
        }
        self.sync_children(cx);
        self.reveal(key, cx);
    }

    pub(super) fn turn_entries(&self) -> Vec<usize> {
        let entries = self.transcript.entries.iter().enumerate();
        entries
            .filter(|(_, e)| matches!(e, Entry::Turn(_)))
            .map(|(i, _)| i)
            .collect()
    }

    /// Scrolls the transcript as a scroll wheel over it does: the list
    /// moves and the view that holds it draws again.
    #[cfg(feature = "perf")]
    pub fn scroll_transcript(&mut self, by: Pixels, cx: &mut Context<Self>) {
        self.list.scroll_by(by);
        cx.notify();
    }
}
