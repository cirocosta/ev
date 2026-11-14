//! The transcript list: laying its rows out again as the session and
//! the reader's folds change, measuring only the rows that changed, and
//! keeping the reader's place.

use ev_gui::{Context, ListOffset, Pixels, px};
use ev_protocol::{Entry, Item, Transcript};

#[cfg(test)]
use super::rows::shape;
use super::rows::{Folds, Row, Step, row_entry, shaped_rows, stream_rows, voice_rows};
use super::{Connection, Key, SessionView};
use crate::collections::common_ends;
use crate::tools;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Opening {
    Pending,
    Applied,
}

impl SessionView {
    /// The transcript `key` belongs to: `None` once its child is gone.
    pub(super) fn transcript_of(&self, key: Key) -> Option<&Transcript> {
        match key.call {
            None => Some(&self.transcript),
            Some(call) => self.children.get(&call).map(|child| &child.transcript),
        }
    }

    /// How this view reads the items of `transcript`, which `key` scopes.
    pub(super) fn activity_context<'a>(
        &'a self,
        transcript: &'a Transcript,
        key: Key,
    ) -> super::rows::ActivityContext<'a> {
        super::rows::ActivityContext {
            transcript,
            folds: &self.folds,
            key,
            originals: self.feed_search.is_some(),
        }
    }

    /// The transcript to draw `key` from: this session's once its child is gone.
    pub(super) fn shown_transcript(&self, key: Key) -> &Transcript {
        self.transcript_of(key).unwrap_or(&self.transcript)
    }

    /// open once on the latest user request unless a saved position or reader intent wins.
    pub(super) fn open_transcript(&mut self, cx: &mut Context<Self>) {
        if self.opening == Opening::Applied || !self.replayed {
            return;
        }
        self.opening = Opening::Applied;
        if self.scroll_intent_generation.get() != 0 || self.feed_search.is_some() {
            return;
        }
        let Some(ix) = self.rows.iter().rposition(|(row, _)| match row {
            Row::Item(entry, item) => {
                matches!(self.transcript.item(*entry, *item), Some(Item::User { .. }))
            }
            _ => false,
        }) else {
            return;
        };
        self.at_tail.set(false);
        self.list.scroll_to(ListOffset {
            item_ix: ix,
            offset_in_item: px(0.),
        });
        let generation = self.scroll_intent_generation.get();
        let view = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = view.update(cx, |view, cx| {
                if view.scroll_intent_generation.get() != generation {
                    return;
                }
                // a short last turn is clamped to the end by the list.
                if view.tail_in_view() {
                    view.at_tail.set(true);
                    view.panes.redraw_transcript(cx);
                }
            });
        });
    }

    /// Whether the end of the last row, with the padding under it, shows.
    fn tail_in_view(&self) -> bool {
        let bottom = self
            .rows
            .len()
            .checked_sub(1)
            .and_then(|ix| self.list.bounds_for_item(ix));
        bottom.is_some_and(|bounds| {
            bounds.bottom() + px(super::TRANSCRIPT_BOTTOM_PADDING)
                <= self.list.viewport_bounds().bottom() + px(0.5)
        })
    }

    /// Notes a reader's action: anything waiting on the last one yields.
    pub(super) fn bump_intent(&self) {
        self.scroll_intent_generation
            .set(self.scroll_intent_generation.get().wrapping_add(1));
    }

    /// The reader moved or pressed in the transcript: what the view would
    /// have done to their place is off, and the latest hint is stale.
    pub(super) fn reader_acted(&mut self, cx: &mut Context<Self>) {
        self.bump_intent();
        self.stream_anchor.set(None);
        if let Some(state) = &mut self.feed_search {
            state.pending_reveal = false;
        }
        if self.at_tail.replace(false) {
            self.panes.redraw_transcript(cx);
        }
    }

    /// New content makes the one-shot latest-position hint stale; never scroll.
    pub(super) fn mark_latest_unseen(&self) {
        self.at_tail.set(false);
        self.latest_jump.set(None);
    }

    /// Only an explicit reader action reveals the end, once.
    pub(super) fn jump_to_latest(&self) {
        self.stream_anchor.set(None);
        self.shift.borrow_mut().take();
        self.bump_intent();
        self.list.scroll_to(ListOffset {
            item_ix: self.rows.len(),
            offset_in_item: px(0.),
        });
        self.latest_jump
            .set(Some((self.scroll_intent_generation.get(), 4)));
        self.at_tail.set(true);
    }

    /// Finish this gesture after lazy rows measure, never after new content or input.
    pub(super) fn settle_latest_jump(&self, cx: &mut Context<Self>) {
        let Some((generation, remaining)) = self.latest_jump.get() else {
            return;
        };
        let view = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = view.update(cx, |view, cx| {
                if view.latest_jump.get() != Some((generation, remaining)) {
                    return;
                }
                view.latest_jump.set(None);
                if view.scroll_intent_generation.get() != generation {
                    return;
                }
                let measuring = view.shift.borrow_mut().take().is_some();
                if remaining == 4 || measuring || !view.tail_in_view() {
                    // lazy height corrections need a few measured passes, not following.
                    if remaining > 1 {
                        view.latest_jump.set(Some((generation, remaining - 1)));
                    } else {
                        view.at_tail.set(false);
                    }
                    view.list.scroll_to(ListOffset {
                        item_ix: view.rows.len(),
                        offset_in_item: px(0.),
                    });
                    view.panes.redraw_transcript(cx);
                }
            });
        });
    }

    /// Lays the rows out again and has the list measure only those that
    /// changed: a splice moves a reader scrolled inside it to its start.
    pub(super) fn relayout(&mut self, reset: bool) {
        self.relayout_from(reset, 0);
    }

    /// Lays out the rows of the entries from `from` on, when nothing else
    /// changed the rows of those before it.
    pub(super) fn relayout_from(&mut self, reset: bool, from: usize) {
        self.layout_from(reset, from, false);
    }

    pub(super) fn relayout_after_events(&mut self, reset: bool, from: usize) {
        self.layout_from(reset, from, true);
    }

    pub(super) fn layout_from(&mut self, reset: bool, from: usize, passive: bool) {
        let _trace = crate::perf::span(c"relayout");
        // new comments may land on the rows of any entry.
        let placed = self.reviewing.placed_for;
        self.place();
        let from = if reset || placed != self.reviewing.placed_for {
            0
        } else {
            from
        };
        let kept = self.rows.partition_point(|(row, _)| row_entry(*row) < from);
        let originals = self.feed_search.is_some();
        let mut rows: Vec<(Row, u64)> = shaped_rows(
            &self.transcript,
            &self.folds,
            &self.children,
            &self.tool_views,
            from,
            originals,
        )
        .into_iter()
        .map(|(row, shape)| {
            let shape = shape ^ self.overlay_shape(row);
            (row, shape)
        })
        .collect();
        rows.extend(stream_rows(
            &self.transcript,
            &self.folds,
            &self.streamed,
            &mut self.stream_markdown,
        ));
        if let Some(row) = self.compacting_row() {
            use std::hash::{Hash, Hasher};
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            self.compaction.hash(&mut hash);
            rows.push((row, hash.finish()));
        }
        rows.extend(voice_rows(&self.transcript, &self.voice_lines));
        self.layout_shapes(&mut rows, kept.checked_sub(1).map(|ix| self.rows[ix].0));
        if reset {
            self.list.reset(rows.len());
        } else {
            let old = &self.rows[kept..];
            let (prefix, suffix) = common_ends(old, &rows);
            if prefix + suffix != old.len() || old.len() != rows.len() {
                let count = rows.len() - prefix - suffix;
                let range = kept + prefix..kept + old.len() - suffix;
                self.splice_rows(range, &rows[prefix..prefix + count], passive);
            }
        }
        self.rows.truncate(kept);
        self.rows.extend(rows);
        self.changing.forget_model();
        if self.changing.open {
            self.relayout_pane();
        }
    }

    /// Live activity is transient: never replay it as conversation history.
    fn compacting_row(&self) -> Option<Row> {
        if !self.replayed
            || self.connection != Connection::Live
            || self.activity != ev_protocol::ACTIVITY_COMPACTING
        {
            return None;
        }
        let entry = self.transcript.entries.len().checked_sub(1)?;
        let running = matches!(self.transcript.entries.get(entry), Some(Entry::Turn(turn)) if turn.end.is_none());
        running.then_some(Row::Compacting(entry))
    }

    /// Has the list measure the rows in `range` again, now `new`. The
    /// list would move a reader scrolled inside them to their start: one
    /// on a row that stays, though it changed, or inside the streaming
    /// rows, whose text only grew or became its message, stays where they
    /// were.
    pub(super) fn splice(&self, range: std::ops::Range<usize>, new: &[(Row, u64)]) {
        self.splice_rows(range, new, false);
    }

    pub(super) fn splice_after_events(&self, range: std::ops::Range<usize>, new: &[(Row, u64)]) {
        self.splice_rows(range, new, true);
    }

    fn splice_rows(&self, range: std::ops::Range<usize>, new: &[(Row, u64)], passive: bool) {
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
                .position(|(row, _)| row == old || same_call(*row, *old))
                .map(|at| ListOffset {
                    item_ix: range.start + at,
                    offset_in_item: top.offset_in_item,
                }),
            None => None,
        };
        if passive
            && !self.at_tail.get()
            && self.feed_search.is_none()
            && self.latest_jump.get().is_none()
        {
            let mapped = |ix: usize| {
                if ix < range.start {
                    Some(ix)
                } else if ix >= range.end {
                    Some(ix - range.len() + new.len())
                } else {
                    new.iter()
                        .position(|row| Some(row) == self.rows.get(ix))
                        .map(|at| range.start + at)
                }
            };
            let pending = self.list.scroll_anchor_item();
            let anchor = if let Some(ix) = pending {
                mapped(ix).map(|at| (ix, at))
            } else if range.end > top.item_ix {
                let viewport = self.list.viewport_bounds();
                let mut anchor = None;
                let mut next = 0;
                for ix in top.item_ix.max(range.start)..self.rows.len() {
                    let Some(bounds) = self.list.bounds_for_item(ix) else {
                        break;
                    };
                    if bounds.top() >= viewport.bottom() {
                        break;
                    }
                    let row = self.rows[ix].0;
                    // any passive reflow can move the stable content below it.
                    if bounds.top() >= viewport.top() {
                        let at = if ix < range.end {
                            let Some(at) = new[next..].iter().position(|(r, _)| *r == row) else {
                                // a removed row must not hide a later stable reading edge.
                                continue;
                            };
                            let at = next + at;
                            next = at + 1;
                            (new[at] == self.rows[ix]).then_some(range.start + at)
                        } else {
                            mapped(ix)
                        };
                        if let Some(at) = at {
                            anchor = Some((ix, at));
                        }
                    }
                }
                anchor
            } else {
                None
            };
            if let Some((old, new_ix)) = anchor {
                self.list
                    .splice_preserving_item_top(range, new.len(), old, new_ix, keep);
                return;
            }
        }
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

    /// The rows of `entry`, which sit together in entry order.
    pub(super) fn rows_of_entry(&self, entry: usize) -> std::ops::Range<usize> {
        let start = self
            .rows
            .partition_point(|(row, _)| row_entry(*row) < entry);
        let end = self
            .rows
            .partition_point(|(row, _)| row_entry(*row) <= entry);
        start..end
    }

    /// a later turn's poll can change an earlier section's live/failure summary.
    pub(super) fn refresh_activity_headers(&mut self, entry: usize) {
        for ix in self.rows_of_entry(entry) {
            let (row, old) = self.rows[ix];
            if !matches!(row, Row::Activity(..)) {
                continue;
            }
            let shape = super::rows::row_shape(
                &self.transcript,
                &self.folds,
                &self.children,
                row,
                &self.tool_views,
                self.feed_search.is_some(),
            ) ^ self.overlay_shape(row);
            let mut updated = [(row, shape)];
            self.layout_shapes(&mut updated, ix.checked_sub(1).map(|i| self.rows[i].0));
            if updated[0].1 != old {
                self.splice_after_events(ix..ix + 1, &updated);
                self.rows[ix] = updated[0];
            }
        }
    }

    /// What the view draws over `row` beyond the transcript; a change must
    /// expire the row's cached height.
    fn overlay_shape(&self, row: Row) -> u64 {
        // only comments land on a diff line or a test: asking the others
        // too cost diff.relayout (9600 lines) 12% of its instructions.
        if matches!(row, Row::Diff(_) | Row::Test(_)) {
            return self.comment_shape(row);
        }
        self.comment_shape(row)
            ^ self.verdict_shape(row)
            ^ self.voice_shape(row)
            ^ self.search_row_shape(row)
            ^ self.terminal_shape(row)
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
        let tail = tail_start(&self.rows, |row| {
            matches!(row, Row::Compacting(_) | Row::Voice(..))
        });
        let start = tail_start(&self.rows[..tail], |row| matches!(row, Row::Stream(..)));
        self.replace_tail(start, tail, new);
    }

    /// Measures the rows of the lines being spoken again: a line that
    /// grew, one that started, or one whose final words landed.
    pub(super) fn revoice(&mut self) {
        let new = voice_rows(&self.transcript, &self.voice_lines);
        let start = tail_start(&self.rows, |row| matches!(row, Row::Voice(..)));
        self.replace_tail(start, self.rows.len(), new);
    }

    /// Replaces the rows from `start` to `end` with `new`, measuring only
    /// those after their common start.
    fn replace_tail(&mut self, start: usize, end: usize, mut new: Vec<(Row, u64)>) {
        self.layout_shapes(&mut new, start.checked_sub(1).map(|ix| self.rows[ix].0));
        let old = &self.rows[start..end];
        let same = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
        if same == old.len() && same == new.len() {
            return;
        }
        self.splice(start + same..end, &new[same..]);
        self.rows.splice(start..end, new);
    }

    /// a resolved decision changes both its inset and the next row's gap.
    /// include those in the existing shapes so cached list heights expire.
    fn layout_shapes(&self, rows: &mut [(Row, u64)], previous: Option<Row>) {
        let mut previous_activity = previous.is_some_and(|row| self.activity_row(row));
        for (row, shape) in rows {
            let activity = self.activity_row(*row);
            let top = super::drawing::row_spacing(*row, activity, previous_activity);
            *shape ^= u64::from(top.to_bits()) << 32;
            *shape ^= u64::from(activity) << 63;
            previous_activity = activity;
        }
    }

    /// Scrolls the transcript to an item, such as a clicked timeline bar.
    pub fn reveal(&mut self, key: (usize, usize), cx: &mut Context<Self>) {
        self.mark_latest_unseen();
        if let Some(process) = self.transcript.shells.process(key)
            && process.origin != key
        {
            self.folds
                .shells
                .insert(Key::top(process.origin.0, process.origin.1));
            self.folds.calls.insert(Key::top(key.0, key.1));
        }
        self.folds.open.insert(key.0);
        if let Some(activity) = self.containing_activity(Key::top(key.0, key.1)) {
            self.folds.activities.remove(&activity);
        }
        if matches!(
            self.transcript.item(key.0, key.1),
            Some(Item::Assistant { .. })
        ) {
            self.folds.full.insert(Key::top(key.0, key.1));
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
        // the fold key reverses the path-based default for diffs.
        let default_open = self.transcript.tool(key.0, key.1).is_some_and(|t| {
            tools::has_diff(&t.call, t.result.as_ref())
                && Folds::diff_default(&self.transcript.state.session.cwd, t)
        });
        if default_open {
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
    /// moves and the view that holds it, the transcript's pane, draws
    /// again; the bar, the inspector and the box are reused.
    #[cfg(feature = "perf")]
    pub fn scroll_transcript(&mut self, by: Pixels, cx: &mut Context<Self>) {
        // scroll_by skips the wheel handler; benchmark readers leave the tail.
        self.mark_latest_unseen();
        self.list.scroll_by(by);
        self.panes.redraw_transcript(cx);
    }
}

/// Where the rows that `tail` matches start, at the end of `rows`.
/// `layout_from` appends streaming, compacting and voice rows after the
/// transcript's, so a text batch walks only those, whatever the session's length.
fn tail_start(rows: &[(Row, u64)], tail: impl Fn(&Row) -> bool) -> usize {
    let start = rows
        .iter()
        .rposition(|(row, _)| !tail(row))
        .map_or(0, |ix| ix + 1);
    debug_assert_eq!(
        start,
        rows.iter()
            .position(|(row, _)| tail(row))
            .unwrap_or(rows.len())
    );
    start
}

/// a call keeps its scroll anchor when adaptive grouping changes its indentation.
fn same_call(left: Row, right: Row) -> bool {
    match (left, right) {
        (Row::Item(e, i), Row::Nested(f, j)) | (Row::Nested(e, i), Row::Item(f, j)) => {
            (e, i) == (f, j)
        }
        (Row::Child(call, Step::Item(e, i)), Row::Child(other, Step::Nested(f, j)))
        | (Row::Child(call, Step::Nested(e, i)), Row::Child(other, Step::Item(f, j))) => {
            call == other && (e, i) == (f, j)
        }
        (Row::Diff(a), Row::Diff(b)) => (a.entry, a.item, a.line) == (b.entry, b.item, b.line),
        (Row::Test(a), Row::Test(b)) => {
            (a.entry, a.item, a.file, a.case) == (b.entry, b.item, b.file, b.case)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests;
