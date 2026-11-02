//! The transcript list: laying its rows out again as the session and
//! the reader's folds change, measuring only the rows that changed, and
//! keeping the reader's place.

use ev_protocol::{Entry, Item};
use gpui::{Context, ListOffset, Pixels, px};

#[cfg(test)]
use super::rows::shape;
use super::rows::{
    Folds, Row, Step, TestRow, ToolCache, find_run_with, row_entry, shaped_rows_with_originals,
    stream_rows, voice_rows,
};
use super::{Connection, Key, SessionView, flip};
use crate::tools;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Opening {
    Pending,
    Applied,
}

impl SessionView {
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
            Row::Item(entry, item) => matches!(self.transcript.entries.get(*entry),
                Some(Entry::Turn(turn)) if matches!(turn.items.get(*item), Some(Item::User { .. }))),
            _ => false,
        }) else { return; };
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
                let bottom = view
                    .rows
                    .len()
                    .checked_sub(1)
                    .and_then(|ix| view.list.bounds_for_item(ix));
                if bottom.is_some_and(|bounds| {
                    bounds.bottom() + px(super::TRANSCRIPT_BOTTOM_PADDING)
                        <= view.list.viewport_bounds().bottom() + px(0.5)
                }) {
                    view.at_tail.set(true);
                    view.panes.redraw_transcript(cx);
                }
            });
        });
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
        self.scroll_intent_generation
            .set(self.scroll_intent_generation.get().wrapping_add(1));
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
                let bottom = view
                    .rows
                    .len()
                    .checked_sub(1)
                    .and_then(|ix| view.list.bounds_for_item(ix));
                if remaining == 4
                    || measuring
                    || bottom.is_none_or(|bounds| {
                        bounds.bottom() + px(super::TRANSCRIPT_BOTTOM_PADDING)
                            > view.list.viewport_bounds().bottom() + px(0.5)
                    })
                {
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
        self.layout_from(reset, from, true, false);
    }

    pub(super) fn relayout_after_events(&mut self, reset: bool, from: usize) {
        self.layout_from(reset, from, true, true);
    }

    fn layout_from(&mut self, reset: bool, from: usize, protect: bool, passive: bool) {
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
        if !reset && protect {
            let visible = self
                .rows
                .get(self.list.logical_scroll_top().item_ix)
                .map(|r| r.0);
            protect_regrouping(
                &self.transcript,
                &self.children,
                &self.tool_views,
                &mut self.folds,
                &self.rows[kept..],
                visible,
                from,
                self.feed_search.is_some(),
            );
        }
        let originals = self.feed_search.is_some();
        let mut rows: Vec<(Row, u64)> = shaped_rows_with_originals(
            &self.transcript,
            &self.folds,
            &self.children,
            &self.tool_views,
            from,
            originals,
        )
        .into_iter()
        .map(|(row, shape)| {
            let shape = shape
                ^ self.comment_shape(row)
                ^ self.verdict_shape(row)
                ^ self.voice_shape(row)
                ^ self.search_row_shape(row)
                ^ self.terminal_shape(row);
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
        if !self.replayed || self.connection != Connection::Live || self.activity != "compacting" {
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

    /// a later turn's poll can change an earlier section's live/failure summary.
    pub(super) fn refresh_activity_headers(&mut self, entry: usize) {
        let start = self
            .rows
            .partition_point(|(row, _)| row_entry(*row) < entry);
        let end = self
            .rows
            .partition_point(|(row, _)| row_entry(*row) <= entry);
        for ix in start..end {
            let (row, old) = self.rows[ix];
            if !matches!(row, Row::Activity(..)) {
                continue;
            }
            let shape = super::rows::shape_with_originals(
                &self.transcript,
                &self.folds,
                &self.children,
                row,
                Some(&self.tool_views),
                self.feed_search.is_some(),
            ) ^ self.comment_shape(row)
                ^ self.verdict_shape(row)
                ^ self.voice_shape(row)
                ^ self.search_row_shape(row)
                ^ self.terminal_shape(row);
            let mut updated = [(row, shape)];
            self.layout_shapes(&mut updated, ix.checked_sub(1).map(|i| self.rows[i].0));
            if updated[0].1 != old {
                self.splice_after_events(ix..ix + 1, &updated);
                self.rows[ix] = updated[0];
            }
        }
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
        let tail = self.tail_start(|row| matches!(row, Row::Compacting(_) | Row::Voice(..)));
        let start = self
            .rows
            .iter()
            .position(|(row, _)| matches!(row, Row::Stream(..)))
            .unwrap_or(tail);
        self.replace_tail(start, tail, new);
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

    /// Shows or hides a tool call's output, or a subagent's child.
    pub fn toggle(&mut self, key: Key, cx: &mut Context<Self>) {
        flip(&mut self.folds.calls, key);
        self.want_tool_thumbs();
        self.load_thumbs(cx);
        // a child followed or dropped changes the rows of its call.
        let from = if self.sync_children(cx) {
            0
        } else {
            key.row_entry()
        };
        self.relayout_from(false, from);
        cx.notify();
    }

    pub(crate) fn text_disclosure_changed(&mut self, key: Key, cx: &mut Context<Self>) {
        let row = self.rows.iter().position(|(row, _)| match row {
            Row::Item(e, i) | Row::Nested(e, i) => {
                key.call.is_none() && (*e, *i) == (key.entry, key.item)
            }
            Row::Stream(e, usize::MAX) => key.call.is_none() && *e == key.entry,
            Row::Child(call, Step::Item(e, i) | Step::Nested(e, i)) => {
                key.call == Some(*call) && (*e, *i) == (key.entry, key.item)
            }
            _ => false,
        });
        if let Some(ix) = row {
            self.splice(ix..ix + 1, &self.rows[ix..=ix]);
            self.mark_latest_unseen();
        }
        cx.notify();
    }

    /// keeps the focused block-comment editor outside a collapsed preview.
    pub(crate) fn text_fold_locked(&self, key: Key) -> bool {
        key.call.is_none()
            && self.reviewing.composing.as_ref().is_some_and(|c| {
                (c.spot.entry, c.spot.item) == (key.entry, key.item)
                    && matches!(c.spot.part, crate::review::Part::Block(..))
            })
    }

    /// defaults are sticky for this visit; a new answer never folds one being read.
    pub(super) fn auto_expand_answer(&mut self, key: Key) {
        let previous = self.folds.latest.replace(key);
        self.folds.auto_full.insert(key);
        if let Some(search) = &mut self.feed_search {
            search.auto_expand_answer(key);
        }
        if let Some((reading, _)) = &mut self.search_restore {
            reading.folds.latest = Some(key);
            reading.folds.auto_full.insert(key);
        }
        if let Some(previous) = previous.filter(|previous| *previous != key) {
            // the former latest answer regains its ordinary disclosure footer.
            self.relayout_from(false, previous.row_entry());
        }
    }

    pub(super) fn auto_expand_latest_answer(&mut self) {
        let key = if self.streamed.text.trim().is_empty() {
            self.transcript
                .entries
                .iter()
                .enumerate()
                .rev()
                .find_map(|(entry, value)| {
                    let ev_protocol::Entry::Turn(turn) = value else {
                        return None;
                    };
                    turn.items
                        .iter()
                        .rposition(|item| matches!(item, Item::Assistant { .. }))
                        .map(|item| Key::top(entry, item))
                })
        } else {
            super::rows::stream_key(&self.transcript)
        };
        if let Some(key) = key {
            self.auto_expand_answer(key);
        }
    }

    pub fn toggle_full(&mut self, key: Key, cx: &mut Context<Self>) {
        if self.folds.latest == Some(key) || self.text_fold_locked(key) {
            return;
        }
        if self.folds.auto_full.contains(&key) {
            if self.folds.text_full(key) {
                self.folds.full.remove(&key);
                self.folds.preview.insert(key);
            } else {
                self.folds.preview.remove(&key);
                self.folds.full.insert(key);
            }
        } else {
            flip(&mut self.folds.full, key);
        }
        self.relayout_from(false, key.row_entry());
        cx.notify();
    }

    /// Focus survives list-row replacement when an output disclosure changes height.
    pub(crate) fn raw_output_focus(&self, key: Key, cx: &mut gpui::App) -> gpui::FocusHandle {
        self.tool_views.raw_focus(key, cx)
    }

    /// Selects a program body explicitly; selecting the current mode is idempotent.
    pub(crate) fn inspect_program(&mut self, key: Key, source: bool, cx: &mut Context<Self>) {
        self.folds.calls.insert(key);
        self.want_tool_thumbs();
        self.load_thumbs(cx);
        if source {
            self.folds.raw.insert(key);
        } else {
            self.folds.raw.remove(&key);
        }
        self.relayout_from(false, key.row_entry());
        cx.notify();
    }

    pub(crate) fn toggle_mcp_section(&mut self, key: Key, section: u8, cx: &mut Context<Self>) {
        flip(&mut self.folds.mcp_sections, (key, section));
        self.relayout_from(false, key.row_entry());
        cx.notify();
    }

    /// Shows a structured result as raw output, without changing its text cap.
    pub fn toggle_raw(&mut self, key: Key, cx: &mut Context<Self>) {
        flip(&mut self.folds.raw, key);
        self.relayout_from(false, key.row_entry());
        cx.notify();
    }

    /// Shows a message's diagram as its source, or as a diagram again.
    pub fn toggle_source(&mut self, key: Key, hash: u64, cx: &mut Context<Self>) {
        flip(&mut self.folds.sources, (key, hash));
        self.relayout_from(false, key.row_entry());
        cx.notify();
    }

    /// Opens a plan into its steps, or folds it to its line.
    pub fn toggle_plan(&mut self, key: Key, cx: &mut Context<Self>) {
        flip(&mut self.folds.plans, key);
        self.relayout_from(false, key.row_entry());
        cx.notify();
    }

    /// Opens a file of a test run into its cases, or a case into its
    /// message, or folds it.
    pub(super) fn toggle_test(&mut self, row: TestRow, cx: &mut Context<Self>) {
        flip(&mut self.folds.tests, (row.key(), row.file, row.case));
        self.relayout_from(false, row.entry);
        cx.notify();
    }

    pub fn toggle_setup(&mut self, entry: usize, cx: &mut Context<Self>) {
        flip(&mut self.folds.setup, entry);
        self.relayout_from(false, entry);
        cx.notify();
    }

    fn containing_activity(&self, key: Key) -> Option<Key> {
        let source = match key.call {
            Some(call) => &self.children.get(&call)?.transcript,
            None => &self.transcript,
        };
        let Entry::Turn(turn) = source.entries.get(key.entry)? else {
            return None;
        };
        super::rows::activity_ranges(turn)
            .into_iter()
            .find(|(start, end)| *start <= key.item && key.item < *end)
            .map(|(item, _)| Key { item, ..key })
            .filter(|key| {
                super::rows::activity_group(
                    turn,
                    super::rows::RunContext {
                        transcript: source,
                        folds: &self.folds,
                        key: *key,
                        originals: self.feed_search.is_some(),
                    },
                    Some(&self.tool_views),
                )
            })
    }

    fn activity_keys(&self, target: Option<usize>) -> Vec<Key> {
        let mut keys = Vec::new();
        let mut collect = |source: &ev_protocol::Transcript, call| {
            for (entry, value) in source.entries.iter().enumerate() {
                let key = Key {
                    call,
                    entry,
                    item: 0,
                };
                if target.is_some_and(|e| e != key.row_entry()) {
                    continue;
                }
                let Entry::Turn(turn) = value else { continue };
                keys.extend(
                    super::rows::activity_ranges(turn)
                        .into_iter()
                        .map(|(item, _)| Key { item, ..key })
                        .filter(|key| {
                            super::rows::activity_group(
                                turn,
                                super::rows::RunContext {
                                    transcript: source,
                                    folds: &self.folds,
                                    key: *key,
                                    originals: self.feed_search.is_some(),
                                },
                                Some(&self.tool_views),
                            )
                        }),
                );
            }
        };
        collect(&self.transcript, None);
        for (&call, child) in &self.children {
            collect(&child.transcript, Some(call));
        }
        keys
    }

    fn activity_anchor(&self, target: Option<usize>) -> Option<Row> {
        let row = self.rows.get(self.list.logical_scroll_top().item_ix)?.0;
        // a child's descendants disappear with the parent call's section too.
        let parent = match row {
            Row::Child((e, i), _) => self.containing_activity(Key::top(e, i)),
            _ => None,
        };
        let key = parent.or_else(|| self.containing_activity(super::rows::activity_key(row)?))?;
        if target.is_some_and(|e| e != key.row_entry()) {
            return None;
        }
        Some(super::rows::activity_header(key))
    }

    pub fn toggle_activity(&mut self, key: Key, cx: &mut Context<Self>) {
        let anchor = if self.folds.activities.contains(&key) {
            None
        } else {
            self.rows
                .get(self.list.logical_scroll_top().item_ix)
                .and_then(|(row, _)| {
                    let own =
                        super::rows::activity_key(*row).and_then(|k| self.containing_activity(k));
                    let parent = match row {
                        Row::Child((e, i), _) => self.containing_activity(Key::top(*e, *i)),
                        _ => None,
                    };
                    (own == Some(key) || parent == Some(key))
                        .then_some(super::rows::activity_header(key))
                })
        };
        flip(&mut self.folds.activities, key);
        self.mark_latest_unseen();
        self.layout_from(false, key.row_entry(), false, false);
        if let Some(anchor) = anchor
            && let Some(item_ix) = self.rows.iter().position(|(row, _)| *row == anchor)
        {
            self.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
        }
        cx.notify();
    }

    /// Opens a run of tool calls into one line per call, or closes it.
    pub fn toggle_run(&mut self, key: Key, cx: &mut Context<Self>) {
        flip(&mut self.folds.runs, key);
        self.relayout_from(false, key.row_entry());
        cx.notify();
    }

    /// Folds a turn into its header, or unfolds it.
    pub fn toggle_turn(&mut self, entry: usize, cx: &mut Context<Self>) {
        flip(&mut self.folds.open, entry);
        self.at_tail.set(false);
        self.relayout_from(false, entry);
        cx.notify();
    }

    /// the top viewport row owns the target, including rows inside a child.
    pub(super) fn visible_turn(&self) -> Option<usize> {
        let top = self.list.logical_scroll_top().item_ix;
        let row = self
            .rows
            .get(top)
            .or_else(|| {
                // an explicit jump can point just past the end until the list is painted.
                (top == self.rows.len()).then(|| self.rows.last()).flatten()
            })?
            .0;
        let entry = row_entry(row);
        matches!(self.transcript.entries.get(entry), Some(Entry::Turn(_))).then_some(entry)
    }

    /// change group headers only, even in folded turns and loaded children.
    pub(super) fn fold_groups(
        &mut self,
        target: Option<usize>,
        collapse: bool,
        cx: &mut Context<Self>,
    ) {
        let anchor = collapse
            .then(|| {
                self.activity_anchor(target)
                    .or_else(|| self.collapsing_group_anchor(target))
            })
            .flatten();
        for key in self.group_keys(target) {
            if collapse {
                self.folds.runs.remove(&key);
            } else {
                self.folds.runs.insert(key);
            }
        }
        for key in self.activity_keys(target) {
            if collapse {
                self.folds.activities.insert(key);
            } else {
                self.folds.activities.remove(&key);
            }
        }
        self.at_tail.set(false);
        // explicit group choices must not be undone by viewport protection.
        self.layout_from(false, 0, false, false);
        if let Some(anchor) = anchor
            && let Some(item_ix) = self.rows.iter().position(|(row, _)| *row == anchor)
        {
            self.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
        }
        cx.notify();
    }

    /// enumerate actual headers, not saved keys that may outlive regrouping.
    pub(super) fn group_keys(&self, target: Option<usize>) -> Vec<Key> {
        let keys = std::cell::RefCell::new(Vec::new());
        let collect = |source: &ev_protocol::Transcript, call: Option<(usize, usize)>| {
            for (entry, value) in source.entries.iter().enumerate() {
                let key = Key {
                    call,
                    entry,
                    item: 0,
                };
                if target.is_some_and(|target| key.row_entry() != target) {
                    continue;
                }
                let Entry::Turn(turn) = value else { continue };
                find_run_with(
                    super::rows::RunContext {
                        transcript: source,
                        folds: &self.folds,
                        key,
                        originals: self.feed_search.is_some(),
                    },
                    turn,
                    &self.tool_views,
                    |(item, _)| {
                        keys.borrow_mut().push(Key { item, ..key });
                        false
                    },
                );
            }
        };
        collect(&self.transcript, None);
        for (&call, child) in &self.children {
            collect(&child.transcript, Some(call));
        }
        keys.into_inner()
    }

    /// a nested row disappears on collapse; keep its surviving group at the viewport.
    fn collapsing_group_anchor(&self, target: Option<usize>) -> Option<Row> {
        let row = self.rows.get(self.list.logical_scroll_top().item_ix)?.0;
        let key = inspected_call(row)?;
        if target.is_some_and(|entry| key.row_entry() != entry) {
            return None;
        }
        let source = match key.call {
            Some(call) => &self.children.get(&call)?.transcript,
            None => &self.transcript,
        };
        let Entry::Turn(turn) = source.entries.get(key.entry)? else {
            return None;
        };
        let (start, _) = find_run_with(
            super::rows::RunContext {
                transcript: source,
                folds: &self.folds,
                key,
                originals: self.feed_search.is_some(),
            },
            turn,
            &self.tool_views,
            |(start, end)| start <= key.item && key.item < end,
        )?;
        Some(match key.call {
            Some(call) => Row::Child(call, Step::Run(key.entry, start)),
            None => Row::Run(key.entry, start),
        })
    }

    pub(super) fn fold_all(&mut self, fold: bool, cx: &mut Context<Self>) {
        if fold {
            self.folds.open.clear();
        } else {
            self.folds.open.extend(self.turn_entries());
        }
        self.mark_latest_unseen();
        self.relayout(false);
        cx.notify();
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
        if matches!(self.transcript.entries.get(key.0), Some(Entry::Turn(turn)) if matches!(turn.items.get(key.1), Some(Item::Assistant { .. })))
        {
            self.folds.full.insert(Key::top(key.0, key.1));
        }
        if let Some(Entry::Turn(turn)) = self.transcript.entries.get(key.0)
            && let Some((start, _)) = find_run_with(
                super::rows::RunContext {
                    transcript: &self.transcript,
                    folds: &self.folds,
                    key: Key::top(key.0, 0),
                    originals: self.feed_search.is_some(),
                },
                turn,
                &self.tool_views,
                |r| r.0 <= key.1 && key.1 < r.1,
            )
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
        // the fold key reverses the path-based default for diffs.
        let default_open = match self.transcript.entries.get(key.0) {
            Some(Entry::Turn(turn)) => matches!(turn.items.get(key.1),
                Some(Item::Tool(t)) if tools::has_diff(&t.call, t.result.as_ref())
                    && Folds::diff_default(&self.transcript.state.session.cwd, t)),
            _ => false,
        };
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

/// The call whose row or output the reader is inspecting.
fn inspected_call(row: Row) -> Option<Key> {
    match row {
        Row::Item(e, i) | Row::Nested(e, i) => Some(Key::top(e, i)),
        Row::Child(call, Step::Item(e, i) | Step::Nested(e, i)) => Some(Key::child(call, e, i)),
        Row::Diff(row) => Some(Key::top(row.entry, row.item)),
        Row::Test(row) => Some(row.key()),
        _ => None,
    }
}

/// newly formed runs must not swallow something the reader was inspecting.
#[allow(clippy::too_many_arguments)] // row and lookup visibility must agree during protection.
#[allow(clippy::too_many_lines)] // preserve old run visibility and new membership in one pass.
fn protect_regrouping(
    transcript: &ev_protocol::Transcript,
    children: &std::collections::HashMap<(usize, usize), crate::subagent::Child>,
    views: &ToolCache,
    folds: &mut Folds,
    old: &[(Row, u64)],
    visible: Option<Row>,
    from: usize,
    originals: bool,
) {
    use std::collections::{BTreeMap, BTreeSet};

    let visible = visible.and_then(inspected_call).filter(|key| {
        let source = key.call.map_or(Some(transcript), |call| {
            children.get(&call).map(|c| &c.transcript)
        });
        key.row_entry() >= from
            && matches!(source.and_then(|t| t.entries.get(key.entry)),
            Some(Entry::Turn(turn)) if matches!(turn.items.get(key.item), Some(Item::Tool(_))))
    });
    // ordinary status updates need no protection maps or old-row scan.
    if visible.is_none()
        && !folds.calls.iter().any(|key| key.row_entry() >= from)
        && !folds.runs.iter().any(|key| key.row_entry() >= from)
    {
        return;
    }
    if !views.grouping_changed(transcript, children, folds, visible, from, originals) {
        return;
    }
    #[cfg(test)]
    views
        .protection_passes
        .set(views.protection_passes.get() + 1);
    let mut protected = BTreeMap::new();
    let mut protect = |key: Key, origin: Option<usize>| {
        if key.row_entry() >= from {
            protected
                .entry((key.call, key.entry))
                .or_insert_with(BTreeMap::new)
                .entry(key.item)
                .and_modify(|old: &mut Option<usize>| *old = old.or(origin))
                .or_insert(origin);
        }
    };
    for &key in &folds.calls {
        protect(key, None);
    }
    if let Some(key) = visible {
        protect(key, None);
    }
    let mut previous_runs = BTreeSet::new();
    let mut expanded = BTreeMap::new();
    for (row, _) in old {
        let run = match *row {
            Row::Run(e, i) => Some(Key::top(e, i)),
            Row::Child(call, Step::Run(e, i)) => Some(Key::child(call, e, i)),
            _ => None,
        };
        if let Some(key) = run {
            previous_runs.insert((key.call, key.entry, key.item));
            expanded.insert(
                (key.call, key.entry),
                folds.runs.contains(&key).then_some(key.item),
            );
        } else if let Some(key) = inspected_call(*row) {
            let scope = (key.call, key.entry);
            match row {
                Row::Nested(..) | Row::Child(_, Step::Nested(..)) => {
                    if let Some(Some(start)) = expanded.get(&scope) {
                        protect(key, Some(*start));
                    }
                }
                Row::Item(..) | Row::Child(_, Step::Item(..)) => {
                    expanded.insert(scope, None);
                }
                _ => {}
            }
        }
    }
    for ((call, entry), items) in protected {
        let source = match call {
            Some(call) => children.get(&call).map(|child| &child.transcript),
            None => Some(transcript),
        };
        let Some(Entry::Turn(turn)) = source.and_then(|t| t.entries.get(entry)) else {
            continue;
        };
        // visit each affected turn once, including turns inside child sessions.
        let opened = std::cell::RefCell::new(Vec::new());
        let collapsed: Vec<_> = super::rows::activity_ranges(turn)
            .into_iter()
            .filter(|(item, _)| {
                let key = Key {
                    call,
                    entry,
                    item: *item,
                };
                folds.activities.contains(&key)
                    && super::rows::activity_group(
                        turn,
                        super::rows::RunContext {
                            transcript: source.expect("source turn"),
                            folds,
                            key,
                            originals,
                        },
                        Some(views),
                    )
            })
            .collect();
        find_run_with(
            super::rows::RunContext {
                transcript: source.expect("source turn"),
                folds,
                key: Key {
                    call,
                    entry,
                    item: 0,
                },
                originals,
            },
            turn,
            views,
            |(start, end)| {
                if collapsed
                    .iter()
                    .any(|(first, last)| *first <= start && start < *last)
                {
                    return false;
                }
                if items.range(start..end).any(|(_, origin)| {
                    !previous_runs.contains(&(call, entry, start))
                        || origin.is_some_and(|old_start| old_start != start)
                }) {
                    opened.borrow_mut().push(Key {
                        call,
                        entry,
                        item: start,
                    });
                }
                false
            },
        );
        folds.runs.extend(opened.into_inner());
    }
}

#[cfg(test)]
mod tests {
    use gpui::AppContext as _;

    use super::*;

    /// A view fed a recorded fixture, as its replay shows it.
    fn with_fixture(name: &str, check: impl FnOnce(&mut SessionView, &mut Context<SessionView>)) {
        let path = format!(
            "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
            env!("CARGO_MANIFEST_DIR")
        );
        let batch = std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| {
                let e = serde_json::from_str(line).unwrap();
                crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(e)))
            })
            .collect();
        let mut cx = gpui::TestAppContext::single();
        cx.new(|cx| {
            let (_tx, rx) = async_channel::unbounded();
            let client = ev_client::Client::new(
                ev_client::Endpoint::Socket("/nonexistent/ev-view-test.sock".into()),
                "ev-view-test",
            );
            let mut view = SessionView::with_feed(
                "test".into(),
                "test".into(),
                client,
                crate::subagent::Clients::default(),
                rx,
                cx,
            );
            view.apply(batch, cx);
            check(&mut view, cx);
            view
        });
    }

    #[test]
    fn visible_turn_handles_empty_non_turn_rows_and_pending_tail() {
        with_fixture("shell", |view, _cx| {
            view.rows.clear();
            view.list.reset(0);
            assert_eq!(view.visible_turn(), None);
            view.transcript.entries = vec![view.transcript.entries[0].clone()];
            let time = chrono::Utc::now().fixed_offset();
            view.transcript
                .entries
                .push(Entry::Setup(Box::new(ev_protocol::Setup {
                    start: time,
                    end: None,
                    repository: String::new(),
                    base_ref: String::new(),
                    path: String::new(),
                    branch: String::new(),
                    commit: String::new(),
                    skills: vec![],
                    instructions: String::new(),
                    instruction_sources: vec![],
                    failed: false,
                    error: None,
                })));
            view.transcript
                .entries
                .push(Entry::Note(ev_protocol::Note::Discard {
                    time,
                    text: String::new(),
                    reason: String::new(),
                    input: String::new(),
                }));
            for row in [Row::Setup(1), Row::SetupDetails(1), Row::Note(2)] {
                view.rows = vec![(row, 0)];
                view.list.reset(1);
                assert_eq!(view.visible_turn(), None);
            }
            view.rows = vec![(Row::Turn(0), 0), (Row::TurnEnd(0), 0)];
            view.list.reset(2);
            view.list.scroll_to(ListOffset {
                item_ix: 2,
                offset_in_item: px(0.),
            });
            assert_eq!(view.visible_turn(), Some(0));
        });
    }

    #[test]
    fn later_shell_completion_refreshes_an_earlier_activity_header() {
        with_fixture("shell", |view, _cx| {
            let events: Vec<ev_protocol::Event> =
                include_str!("../../../ev-protocol/tests/fixtures/continuous-shell.jsonl")
                    .lines()
                    .map(|line| serde_json::from_str(line).unwrap())
                    .collect();
            view.transcript = ev_protocol::Transcript::from_events(&events[..8]);
            view.folds = Folds::default();
            view.folds.open.insert(0);
            view.folds.activities.insert(Key::top(0, 2));
            view.folds.shells.insert(Key::top(0, 2));
            view.relayout(true);
            let ix = view
                .rows
                .iter()
                .position(|r| r.0 == Row::Activity(0, 2))
                .unwrap();
            let before = view.rows[ix].1;
            for event in &events[8..] {
                view.transcript.push(event);
            }
            view.refresh_terminal_entry(0);
            assert_ne!(view.rows[ix].1, before);
            assert!(view.folds.activities.contains(&Key::top(0, 2)));
        });
    }

    #[test]
    fn thinking_rows_share_the_activity_rail_and_spacing() {
        with_fixture("shell", |view, _cx| {
            let Entry::Turn(turn) = &mut view.transcript.entries[0] else {
                panic!("turn")
            };
            let item = turn.items.len();
            turn.items.push(Item::Thinking {
                segment: "t".into(),
                text: "reason".into(),
                duration_ms: Some(35),
                ended: true,
                truncated: false,
                interrupted: false,
            });
            assert!(view.activity_row(Row::Item(0, item)));
            assert_eq!(
                view.spacing(Row::Item(0, item), Some(Row::Activity(0, item))),
                0.
            );
            assert_eq!(
                view.spacing(Row::Run(0, item), Some(Row::Item(0, item))),
                0.
            );
        });
    }

    #[test]
    fn activity_folds_reveal_bulk_and_child_collapse_anchor() {
        with_fixture("shell", |view, cx| {
            install_child(view, 5);
            let Entry::Turn(turn) = &mut view.transcript.entries[0] else {
                panic!("turn")
            };
            turn.items.insert(2, turn.items[1].clone());
            let parent = Key::top(0, 1);
            let child = Key::child((0, 1), 0, 1);
            view.folds.runs.insert(child);
            view.relayout(false);
            let nested = Row::Child((0, 1), Step::Nested(0, 2));
            let item_ix = view.rows.iter().position(|r| r.0 == nested).unwrap();
            view.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(5.),
            });
            view.toggle_activity(child, cx);
            assert_eq!(
                view.rows[view.list.logical_scroll_top().item_ix].0,
                super::super::rows::activity_header(child)
            );
            assert!(!view.rows.iter().any(|r| r.0 == nested));
            assert!(view.folds.runs.contains(&child));
            view.toggle_activity(child, cx);
            assert!(view.rows.iter().any(|r| r.0 == nested));
            let item_ix = view.rows.iter().position(|r| r.0 == nested).unwrap();
            view.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(5.),
            });
            view.fold_groups(None, true, cx);
            assert_eq!(
                view.rows[view.list.logical_scroll_top().item_ix].0,
                super::super::rows::activity_header(parent)
            );
            assert!(view.folds.activities.contains(&parent));
            assert!(view.folds.activities.contains(&child));
            view.relayout_after_events(false, 0);
            assert!(view.folds.activities.contains(&parent));
            view.reveal((0, 1), cx);
            assert!(!view.folds.activities.contains(&parent));
            assert!(view.folds.activities.contains(&child));
            view.fold_groups(None, false, cx);
            assert!(view.folds.activities.is_empty());
        });
    }

    #[test]
    fn group_keys_ignore_stale_choices_and_empty_scopes() {
        with_fixture("shell", |view, cx| {
            view.transcript =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(5, 1));
            view.folds = Folds::default();
            view.folds.runs.insert(Key::top(99, 99));
            let keys = view.group_keys(None);
            assert_eq!(keys.len(), 1);
            assert!(keys.iter().all(|key| !view.folds.runs.contains(key)));
            assert_eq!(view.group_keys(Some(99)), []);
            view.fold_groups(None, false, cx);
            assert!(
                view.group_keys(None)
                    .iter()
                    .all(|key| view.folds.runs.contains(key))
            );
            view.transcript.entries.clear();
            assert_eq!(view.group_keys(None), []);
            assert_eq!(view.turn_entries(), [] as [usize; 0]);
        });
    }

    #[test]
    fn group_actions_preserve_turns_outputs_and_viewport_scope() {
        with_fixture("shell", |view, cx| {
            view.transcript =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(5, 1));
            let turn = view.transcript.entries[0].clone();
            view.transcript.entries = vec![turn; 3];
            view.folds = Folds::default();
            view.folds.open.extend([0, 1]);
            view.folds.calls.insert(Key::top(0, 2));
            view.rows.clear();
            view.relayout(true);
            let top = view
                .rows
                .iter()
                .position(|(r, _)| *r == Row::Activity(0, 1))
                .unwrap();
            view.list.scroll_to(ListOffset {
                item_ix: top,
                offset_in_item: px(0.),
            });
            assert_eq!(view.visible_turn(), Some(0), "not the latest turn");
            let open = view.folds.open.clone();
            let calls = view.folds.calls.clone();
            view.fold_groups(Some(0), false, cx);
            assert!(view.folds.runs.contains(&Key::top(0, 1)));
            assert!(!view.folds.runs.contains(&Key::top(1, 1)));
            // inspect a nested row: explicit collapse must beat regrouping protection.
            let nested = view
                .rows
                .iter()
                .position(|(r, _)| *r == Row::Nested(0, 2))
                .unwrap();
            view.list.scroll_to(ListOffset {
                item_ix: nested,
                offset_in_item: px(0.),
            });
            view.fold_groups(Some(0), true, cx);
            assert!(!view.folds.runs.contains(&Key::top(0, 1)));
            view.relayout(false);
            assert!(!view.folds.runs.contains(&Key::top(0, 1)));
            view.fold_groups(None, false, cx);
            for entry in 0..3 {
                assert!(view.folds.runs.contains(&Key::top(entry, 1)));
            }
            view.fold_groups(Some(1), true, cx);
            assert!(view.folds.runs.contains(&Key::top(0, 1)));
            assert!(!view.folds.runs.contains(&Key::top(1, 1)));
            view.fold_groups(None, true, cx);
            assert!(view.folds.runs.is_empty());
            assert_eq!(view.folds.open, open);
            assert_eq!(view.folds.calls, calls);
            assert!(view.rows.iter().any(|(r, _)| matches!(r, Row::Item(0, 0))));
            view.fold_all(true, cx);
            assert!(view.folds.open.is_empty());
            view.fold_all(false, cx);
            assert_eq!(view.folds.open.len(), 3);
        });
    }

    #[test]
    fn collapsing_all_groups_keeps_the_later_group_in_view() {
        with_fixture("shell", |view, cx| {
            view.transcript =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(5, 1));
            let turn = view.transcript.entries[0].clone();
            view.transcript.entries = vec![turn; 3];
            view.folds = Folds::default();
            view.folds.open.extend(0..3);
            view.fold_groups(None, false, cx);
            let nested = view
                .rows
                .iter()
                .position(|(r, _)| *r == Row::Nested(2, 2))
                .unwrap();
            view.list.scroll_to(ListOffset {
                item_ix: nested,
                offset_in_item: px(3.),
            });
            view.fold_groups(None, true, cx);
            assert_eq!(
                view.rows[view.list.logical_scroll_top().item_ix].0,
                Row::Activity(2, 1)
            );
        });
    }

    #[test]
    fn group_actions_include_loaded_children_in_the_owning_turn() {
        with_fixture("shell", |view, cx| {
            install_child(view, 5);
            let child = Key::child((0, 1), 0, 1);
            view.fold_groups(Some(1), false, cx);
            assert!(!view.folds.runs.contains(&child));
            view.fold_groups(Some(0), false, cx);
            assert!(view.folds.runs.contains(&child));
            let nested = view
                .rows
                .iter()
                .position(|(r, _)| *r == Row::Child((0, 1), Step::Nested(0, 2)))
                .unwrap();
            view.list.scroll_to(ListOffset {
                item_ix: nested,
                offset_in_item: px(0.),
            });
            assert_eq!(view.visible_turn(), Some(0));
            view.fold_groups(Some(0), true, cx);
            assert_eq!(
                view.rows[view.list.logical_scroll_top().item_ix].0,
                Row::Child((0, 1), Step::Activity(0, 1))
            );
            assert!(!view.folds.runs.contains(&child));
            assert!(view.folds.open.contains(&0));
            assert!(view.folds.calls.contains(&Key::top(0, 1)));
        });
    }

    /// A child's batch lays out only the entries from its call on, and
    /// leaves the rows a layout of every entry would.
    #[test]
    fn a_child_batch_leaves_the_rows_of_a_full_layout() {
        with_fixture("shell", |view, cx| {
            install_child(view, 3);
            let turn = view.transcript.entries[0].clone();
            view.transcript.entries = vec![turn; 4];
            view.folds.open.extend(0..4);
            // the child of a later turn's call, with turns on both sides.
            let call = (2, 1);
            let mut child = view.children.remove(&(0, 1)).unwrap();
            view.folds.calls.remove(&Key::top(0, 1));
            view.folds.calls.insert(Key::top(call.0, call.1));
            // the child's turn is still running: its last events follow.
            let mut events = super::super::fixture::diff_session(3, 1);
            let rest = events.split_off(events.len() - 2);
            child.transcript = ev_protocol::Transcript::from_events(&events);
            view.children.insert(call, child);
            view.relayout(true);
            let kept = view
                .rows
                .partition_point(|(row, _)| row_entry(*row) < call.0);
            assert!(kept > 0, "the turns before the call keep their rows");
            assert!(
                view.rows
                    .iter()
                    .any(|(row, _)| matches!(row, Row::Child(c, _) if *c == call)),
                "the child's rows show"
            );
            let before = view.rows.clone();
            let batch = rest
                .into_iter()
                .map(|e| crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(e))))
                .collect();
            view.child_changed(call, batch, cx);
            assert_ne!(view.rows, before, "the child's rows changed");
            let narrow = view.rows.clone();
            view.relayout(false);
            assert_eq!(view.rows, narrow);
        });
    }

    #[test]
    fn closed_histories_do_not_prime_grouping_or_failure_caches() {
        with_fixture("shell", |view, _cx| {
            install_child(view, 40);
            let turn = view.children[&(0, 1)].transcript.entries[0].clone();
            view.transcript.entries = vec![turn.clone(); 100];
            view.children.get_mut(&(0, 1)).unwrap().transcript.entries = vec![turn; 100];
            view.folds = Folds::default();
            view.rows.clear();
            view.tool_views.clear();
            let before = view.tool_views.protection_passes.get();
            view.relayout(true);
            assert_eq!(view.tool_views.grouping_cache_sizes(), (0, 0));
            view.relayout(false);
            view.relayout_from(false, 50);
            assert_eq!(view.tool_views.grouping_cache_sizes(), (0, 0));
            assert_eq!(view.tool_views.protection_passes.get(), before);
        });
    }

    #[test]
    fn diff_disclosures_skip_protection_bookkeeping() {
        with_fixture("shell", |view, cx| {
            view.transcript =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(4, 20));
            view.folds = Folds::default();
            view.folds.open.insert(0);
            view.folds.runs.insert(Key::top(0, 1));
            view.rows.clear();
            view.relayout(true);
            // the first inspection lazily establishes the protected scope.
            view.relayout(false);
            let before = view.tool_views.protection_passes.get();
            view.toggle(Key::top(0, 2), cx);
            view.toggle_full(Key::top(0, 2), cx);
            view.toggle_raw(Key::top(0, 2), cx);
            view.relayout(false);
            assert_eq!(view.tool_views.protection_passes.get(), before);
        });
    }

    #[test]
    fn grouping_neutral_relayouts_skip_protection_bookkeeping() {
        with_fixture("shell", |view, cx| {
            install_child(view, 4);
            view.folds.runs.insert(Key::child((0, 1), 0, 1));
            view.relayout(false);
            let before = view.tool_views.protection_passes.get();
            view.toggle_full(Key::top(0, 1), cx);
            view.toggle_raw(Key::top(0, 1), cx);
            view.relayout(false);
            assert_eq!(view.tool_views.protection_passes.get(), before);
            view.children.get_mut(&(0, 1)).unwrap().transcript =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(5, 1));
            view.relayout(false);
            assert_eq!(view.tool_views.protection_passes.get(), before + 1);
        });
    }

    #[test]
    fn child_reset_replays_with_fresh_grouping_protection() {
        with_fixture("shell", |view, cx| {
            let call = (0, 1);
            install_child(view, 4);
            view.folds.runs.insert(Key::child(call, 0, 1));
            view.relayout(false);
            let before = view.tool_views.protection_passes.get();
            view.child_changed(
                call,
                vec![crate::feed::Followed::Signal(ev_client::Signal::Reset)],
                cx,
            );
            let replay = super::super::fixture::diff_session(4, 1)
                .into_iter()
                .map(|event| {
                    crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(event)))
                })
                .collect();
            view.child_changed(call, replay, cx);
            assert_eq!(view.tool_views.protection_passes.get(), before + 1);
            assert!(
                view.rows
                    .iter()
                    .any(|row| row.0 == Row::Child(call, Step::Nested(0, 2)))
            );
        });
    }

    #[test]
    fn fourth_call_preserves_an_explicitly_opened_small_batch() {
        with_fixture("shell", |view, cx| {
            let mut complete =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(4, 1));
            complete.state.session.cwd = "/elsewhere".into();
            view.transcript = complete.clone();
            let Entry::Turn(turn) = &mut view.transcript.entries[0] else {
                panic!("turn")
            };
            turn.items.truncate(4);
            view.folds = Folds::default();
            view.folds.open.insert(0);
            view.rows.clear();
            view.relayout(true);
            view.toggle(Key::top(0, 2), cx);
            assert!(view.rows.iter().any(|r| r.0 == Row::Nested(0, 2)));
            view.transcript = complete;
            view.relayout_from(false, 0);
            assert!(view.folds.runs.contains(&Key::top(0, 1)));
            assert!(view.rows.iter().any(|r| r.0 == Row::Nested(0, 2)));
            view.toggle_activity(Key::top(0, 1), cx);
            assert!(
                !view.rows.iter().any(|r| r.0 == Row::Nested(0, 2)),
                "an explicit collapse must still work"
            );
        });
    }

    #[test]
    fn fourth_call_preserves_the_scrolled_call_and_offset() {
        with_fixture("shell", |view, _cx| {
            let complete =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(4, 1));
            view.transcript = complete.clone();
            let Entry::Turn(turn) = &mut view.transcript.entries[0] else {
                panic!("turn")
            };
            turn.items.truncate(4);
            view.folds = Folds::default();
            view.folds.open.insert(0);
            view.rows.clear();
            view.relayout(true);
            let item_ix = view
                .rows
                .iter()
                .position(|r| r.0 == Row::Nested(0, 2))
                .unwrap();
            view.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(7.),
            });
            view.transcript = complete;
            view.relayout_from(false, 0);
            let top = view.list.logical_scroll_top();
            assert_eq!(view.rows[top.item_ix].0, Row::Nested(0, 2));
            assert_eq!(top.offset_in_item, px(7.));
        });
    }

    #[test]
    fn failure_split_preserves_both_chunks_of_an_expanded_run() {
        let mut transcript =
            ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(9, 1));
        let mut folds = Folds::default();
        folds.runs.insert(Key::top(0, 1));
        let mut old = vec![(Row::Run(0, 1), 0)];
        old.extend((1..=9).map(|item| (Row::Nested(0, item), 0)));
        let Entry::Turn(turn) = &mut transcript.entries[0] else {
            panic!("turn")
        };
        let Item::Tool(tool) = &mut turn.items[5] else {
            panic!("call")
        };
        tool.result.as_mut().unwrap().failed = true;
        protect_regrouping(
            &transcript,
            &std::collections::HashMap::default(),
            &ToolCache::default(),
            &mut folds,
            &old,
            None,
            0,
            false,
        );
        assert!(folds.runs.contains(&Key::top(0, 1)));
        assert!(folds.runs.contains(&Key::top(0, 6)));

        folds.runs.clear();
        protect_regrouping(
            &transcript,
            &std::collections::HashMap::default(),
            &ToolCache::default(),
            &mut folds,
            &old,
            None,
            0,
            false,
        );
        assert!(
            folds.runs.is_empty(),
            "a collapsed run must not propagate expansion"
        );
    }

    #[test]
    fn merging_existing_runs_preserves_the_expanded_later_group() {
        let transcript =
            ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(9, 1));
        for call in [None, Some((0, 1))] {
            let key = |item| Key {
                call,
                entry: 0,
                item,
            };
            let row = |step| match call {
                Some(call) => Row::Child(call, step),
                None => match step {
                    Step::Run(e, i) => Row::Run(e, i),
                    Step::Nested(e, i) => Row::Nested(e, i),
                    Step::Item(e, i) => Row::Item(e, i),
                    _ => unreachable!(),
                },
            };
            let mut children = std::collections::HashMap::default();
            if let Some(call) = call {
                let mut child = crate::subagent::Child::new("local".into(), "child".into());
                child.transcript = transcript.clone();
                children.insert(call, child);
            }
            let mut folds = Folds::default();
            folds.runs.insert(key(6));
            // a previously visible boundary is now transparent. the first run
            // stays at its old start, but must retain the second run's contents.
            let mut old = vec![
                (row(Step::Run(0, 1)), 0),
                (row(Step::Item(0, 5)), 0),
                (row(Step::Run(0, 6)), 0),
            ];
            old.extend((6..=9).map(|item| (row(Step::Nested(0, item)), 0)));
            protect_regrouping(
                &transcript,
                &children,
                &ToolCache::default(),
                &mut folds,
                &old,
                None,
                0,
                false,
            );
            assert!(
                folds.runs.contains(&key(1)),
                "expanded contents swallowed: {call:?}"
            );
        }
    }

    #[test]
    fn singleton_promotion_and_demotion_keep_open_details_and_reader_offset() {
        with_fixture("shell", |view, _cx| {
            view.transcript =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(1, 1));
            view.transcript.state.session.cwd = "/elsewhere".into();
            view.folds = Folds::default();
            view.folds.open.insert(0);
            view.folds.calls.insert(Key::top(0, 1));
            view.tool_views.clear();
            view.relayout(true);
            assert!(!view.rows.iter().any(|r| matches!(r.0, Row::Activity(..))));
            assert!(
                view.rows
                    .iter()
                    .any(|r| matches!(r.0, Row::Diff(d) if !d.nested))
            );
            let item_ix = view
                .rows
                .iter()
                .position(|r| r.0 == Row::Item(0, 1))
                .unwrap();
            view.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(7.),
            });
            let original = view.transcript.clone();
            let Entry::Turn(turn) = &mut view.transcript.entries[0] else {
                panic!("turn")
            };
            turn.items.insert(2, turn.items[1].clone());
            view.relayout_after_events(false, 0);
            let top = view.list.logical_scroll_top();
            assert_eq!(view.rows[top.item_ix].0, Row::Nested(0, 1));
            assert_eq!(top.offset_in_item, px(7.));
            assert!(view.folds.calls.contains(&Key::top(0, 1)));
            assert!(
                view.rows
                    .iter()
                    .any(|r| matches!(r.0, Row::Diff(d) if d.nested))
            );
            view.transcript = original;
            view.relayout_after_events(false, 0);
            let top = view.list.logical_scroll_top();
            assert_eq!(view.rows[top.item_ix].0, Row::Item(0, 1));
            assert_eq!(top.offset_in_item, px(7.));
            assert!(view.folds.calls.contains(&Key::top(0, 1)));
        });
    }

    #[test]
    fn singleton_parent_keeps_child_group_independent() {
        with_fixture("shell", |view, cx| {
            install_child(view, 2);
            let parent = Key::top(0, 1);
            let child = Key::child((0, 1), 0, 1);
            assert!(view.rows.iter().any(|r| r.0 == Row::Item(0, 1)));
            assert!(!view.rows.iter().any(|r| r.0 == Row::Activity(0, 1)));
            assert!(
                view.rows
                    .iter()
                    .any(|r| r.0 == Row::Child((0, 1), Step::Activity(0, 1)))
            );
            view.folds.activities.insert(parent);
            view.relayout(false);
            assert!(view.rows.iter().any(|r| r.0 == Row::Item(0, 1)));
            view.toggle_activity(child, cx);
            assert!(view.rows.iter().any(|r| r.0 == Row::Item(0, 1)));
            assert!(
                !view
                    .rows
                    .iter()
                    .any(|r| r.0 == Row::Child((0, 1), Step::Nested(0, 1)))
            );
            assert!(view.folds.activities.contains(&parent));
        });
    }

    #[test]
    fn output_subrows_keep_their_anchor_when_indentation_changes() {
        let test = TestRow {
            entry: 0,
            item: 2,
            file: 1,
            case: Some(3),
            nested: false,
        };
        let nested = TestRow {
            nested: true,
            ..test
        };
        assert!(same_call(Row::Test(test), Row::Test(nested)));
        assert_eq!(inspected_call(Row::Test(test)), Some(Key::top(0, 2)));
        assert!(!same_call(
            Row::Test(test),
            Row::Test(TestRow { file: 2, ..nested })
        ));
    }

    fn install_child(view: &mut SessionView, count: usize) {
        let call = (0, 1);
        view.transcript =
            ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(1, 1));
        let Entry::Turn(parent) = &mut view.transcript.entries[0] else {
            panic!("parent turn")
        };
        let Item::Tool(tool) = &mut parent.items[1] else {
            panic!("parent call")
        };
        tool.call.name = "subagent".into();
        tool.child = Some(ev_protocol::Child {
            machine: "local".into(),
            session: "child".into(),
        });
        let mut child = crate::subagent::Child::new("local".into(), "child".into());
        child.transcript =
            ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(count, 1));
        child.transcript.state.session.cwd = "/elsewhere".into();
        view.children.insert(call, child);
        view.folds = Folds::default();
        view.folds.open.insert(0);
        view.folds.calls.insert(Key::top(0, 1));
        view.rows.clear();
        view.relayout(true);
    }

    #[test]
    fn fourth_child_call_preserves_open_output_and_explicit_collapse() {
        with_fixture("shell", |view, cx| {
            let call = (0, 1);
            install_child(view, 3);
            view.folds.calls.insert(Key::child(call, 0, 2));
            view.relayout_from(false, 0);
            assert!(
                view.rows
                    .iter()
                    .any(|r| r.0 == Row::Child(call, Step::Nested(0, 2)))
            );
            view.children.get_mut(&call).unwrap().transcript =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(4, 1));
            view.relayout_from(false, 0);
            assert!(view.folds.runs.contains(&Key::child(call, 0, 1)));
            assert!(
                view.rows
                    .iter()
                    .any(|r| r.0 == Row::Child(call, Step::Nested(0, 2)))
            );
            view.toggle_activity(Key::child(call, 0, 1), cx);
            assert!(
                !view
                    .rows
                    .iter()
                    .any(|r| r.0 == Row::Child(call, Step::Nested(0, 2)))
            );
            assert!(view.folds.calls.contains(&Key::child(call, 0, 2)));
        });
    }

    #[test]
    fn fourth_child_call_preserves_scrolled_call_offset() {
        with_fixture("shell", |view, _cx| {
            let call = (0, 1);
            install_child(view, 3);
            let item_ix = view
                .rows
                .iter()
                .position(|r| r.0 == Row::Child(call, Step::Nested(0, 2)))
                .unwrap();
            view.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(7.),
            });
            view.children.get_mut(&call).unwrap().transcript =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(4, 1));
            view.relayout_from(false, 0);
            let top = view.list.logical_scroll_top();
            assert_eq!(
                view.rows[top.item_ix].0,
                Row::Child(call, Step::Nested(0, 2))
            );
            assert_eq!(top.offset_in_item, px(7.));
            assert!(!same_call(
                Row::Child(call, Step::Nested(0, 2)),
                Row::Child((0, 2), Step::Nested(0, 2))
            ));
        });
    }

    #[test]
    fn failure_keeps_child_activity_calls_visible() {
        with_fixture("shell", |view, cx| {
            let call = (0, 1);
            install_child(view, 9);
            let Entry::Turn(turn) =
                &mut view.children.get_mut(&call).unwrap().transcript.entries[0]
            else {
                panic!("child turn")
            };
            let Item::Tool(tool) = &mut turn.items[5] else {
                panic!("child call")
            };
            let mut result = tool.result.take().unwrap();
            view.tool_views.clear();
            view.relayout_from(false, 0);
            let Entry::Turn(turn) =
                &mut view.children.get_mut(&call).unwrap().transcript.entries[0]
            else {
                panic!("child turn")
            };
            let Item::Tool(tool) = &mut turn.items[5] else {
                panic!("child call")
            };
            result.failed = true;
            tool.result = Some(result);
            view.relayout_from(false, 0);
            assert!(!view.folds.activities.contains(&Key::child(call, 0, 1)));
            for item in [1, 4, 6, 9] {
                assert!(
                    view.rows
                        .iter()
                        .any(|r| r.0 == Row::Child(call, Step::Nested(0, item)))
                );
            }
            view.toggle_activity(Key::child(call, 0, 1), cx);
            assert!(
                !view
                    .rows
                    .iter()
                    .any(|r| r.0 == Row::Child(call, Step::Nested(0, 6)))
            );
        });
    }

    #[test]
    fn program_mode_selection_is_idempotent_independent_and_invalidates_height() {
        with_fixture("shell", |view, cx| {
            let key = Key::top(0, 1);
            let other = Key::child((0, 1), 0, 1);
            view.inspect_program(key, true, cx);
            let source = shape(
                &view.transcript,
                &view.folds,
                &view.children,
                Row::Nested(0, 1),
            );
            view.inspect_program(key, true, cx);
            assert!(view.folds.calls.contains(&key));
            assert!(view.folds.raw.contains(&key));
            assert!(!view.folds.raw.contains(&other));
            assert_eq!(
                shape(
                    &view.transcript,
                    &view.folds,
                    &view.children,
                    Row::Nested(0, 1)
                ),
                source
            );
            view.inspect_program(key, false, cx);
            assert!(view.folds.calls.contains(&key));
            assert!(!view.folds.raw.contains(&key));
            assert_ne!(
                shape(
                    &view.transcript,
                    &view.folds,
                    &view.children,
                    Row::Nested(0, 1)
                ),
                source
            );
            view.inspect_program(other, true, cx);
            assert!(!view.folds.raw.contains(&key));
            assert!(view.folds.raw.contains(&other));
        });
    }

    #[test]
    fn raw_and_full_toggles_are_independent_per_key() {
        with_fixture("shell", |view, cx| {
            let key = view
                .transcript
                .entries
                .iter()
                .enumerate()
                .find_map(|(entry, e)| match e {
                    Entry::Turn(turn) => turn
                        .items
                        .iter()
                        .position(|item| matches!(item, Item::Tool(_)))
                        .map(|item| Key::top(entry, item)),
                    _ => None,
                })
                .expect("shell call");
            let other = Key::child((key.entry, key.item), key.entry, key.item);
            let row = Row::Item(key.entry, key.item);
            let original = shape(&view.transcript, &view.folds, &view.children, row);
            view.toggle_raw(key, cx);
            let raw = shape(&view.transcript, &view.folds, &view.children, row);
            assert_ne!(raw, original, "raw output must invalidate measurement");
            assert!(!view.folds.full.contains(&key));
            assert!(!view.folds.raw.contains(&other));
            view.toggle_full(key, cx);
            assert!(view.folds.raw.contains(&key));
            assert_ne!(
                shape(&view.transcript, &view.folds, &view.children, row),
                raw
            );
            view.toggle_raw(key, cx);
            assert!(view.folds.full.contains(&key));
            assert!(!view.folds.raw.contains(&key));
            view.toggle_raw(other, cx);
            assert!(!view.folds.raw.contains(&key));
            assert!(view.folds.raw.contains(&other));
        });
    }

    #[test]
    fn jumping_to_a_grouped_edit_opens_its_run_and_diff() {
        for cwd in ["/w", "/elsewhere"] {
            with_fixture("shell", |view, cx| {
                view.transcript = ev_protocol::Transcript::from_events(
                    &super::super::fixture::diff_session(4, 1),
                );
                view.transcript.state.session.cwd = cwd.into();
                view.folds = super::super::rows::Folds::default();
                view.tool_views.clear();
                view.relayout(false);
                view.jump((0, 2), cx);
                assert!(view.folds.runs.contains(&Key::top(0, 1)));
                assert!(view.rows.iter().any(|(row, _)| *row == Row::Nested(0, 2)));
                assert!(
                    view.rows
                        .iter()
                        .any(|(row, _)| matches!(row, Row::Diff(d) if d.item == 2)),
                    "jump should open a diff from {cwd}"
                );
                view.toggle_activity(Key::top(0, 1), cx);
                assert!(!view.rows.iter().any(|(row, _)| matches!(row, Row::Diff(_))));
            });
        }
    }

    #[test]
    fn streamed_edit_groups_match_replay_after_results_and_boundaries() {
        use crate::feed::Followed;
        use ev_client::Signal;
        use ev_protocol::Event;

        let signal = |event: Event| Followed::Signal(Signal::Event(Box::new(event)));
        let lines = |view: &SessionView| {
            let Entry::Turn(turn) = &view.transcript.entries[0] else {
                panic!("turn")
            };
            (1..=4)
                .map(|item| {
                    let Item::Tool(tool) = &turn.items[item] else {
                        panic!("edit")
                    };
                    let shown = view.tool_view(Key::top(0, item), tool);
                    let tools::Body::Diff(diff) = &shown.body else {
                        panic!("diff")
                    };
                    diff.lines.clone()
                })
                .collect::<Vec<_>>()
        };
        for attachment in [false, true] {
            with_fixture("shell", |view, cx| {
                let source = super::super::fixture::diff_session(4, 1);
                let mut events: Vec<_> = [0, 1, 2, 3, 4, 6, 8, 10, 5, 7, 9, 11, 12, 13]
                    .into_iter()
                    .map(|index| source[index].clone())
                    .collect();
                if attachment {
                    events[8].message.as_mut().unwrap().attachments =
                        vec![ev_protocol::Attachment {
                            reference: "a".repeat(64),
                            name: "result.png".into(),
                            mime: "image/png".into(),
                            ..ev_protocol::Attachment::default()
                        }];
                }
                for (index, event) in events.iter_mut().enumerate() {
                    event.seq = (index + 1) as u64;
                }
                view.apply(vec![Followed::Signal(Signal::Reset)], cx);
                view.apply(events[..5].iter().cloned().map(signal).collect(), cx);
                view.apply(
                    vec![signal(
                        serde_json::from_value(
                            serde_json::json!({"type":"live", "time":"2026-10-18T21:41:58Z"}),
                        )
                        .unwrap(),
                    )],
                    cx,
                );
                assert!(view.rows.iter().any(|(row, _)| *row == Row::Item(0, 1)));
                let Item::Tool(pending) = &view.transcript.turns().next().unwrap().items[1] else {
                    panic!("edit")
                };
                let pending = view.tool_view(Key::top(0, 1), pending);
                view.apply(events[5..8].iter().cloned().map(signal).collect(), cx);
                assert!(view.rows.iter().any(|(row, _)| *row == Row::Activity(0, 1)));
                assert!(view.rows.iter().any(|(row, _)| matches!(row, Row::Diff(_))));
                assert_eq!(
                    view.rows
                        .iter()
                        .filter(|(row, _)| matches!(row, Row::Nested(_, 1..=4)))
                        .count(),
                    4
                );
                view.apply(events[8..].iter().cloned().map(signal).collect(), cx);
                let streamed_rows = view.rows.clone();
                let streamed_lines = lines(view);
                let tools::Body::Diff(pending) = &pending.body else {
                    panic!("pending diff")
                };
                assert_ne!(
                    pending.lines, streamed_lines[0],
                    "the result replaces its pending preview"
                );
                assert!(
                    view.rows
                        .iter()
                        .any(|(row, _)| matches!(row, Row::Activity(..)))
                );
                view.apply(vec![Followed::Signal(Signal::Reset)], cx);
                view.apply(events.into_iter().map(signal).collect(), cx);
                // compare both paths after replay has reached the live boundary,
                // where the newest answer receives its default expansion.
                view.apply(
                    vec![signal(
                        serde_json::from_value(
                            serde_json::json!({"type":"live", "time":"2026-10-18T21:41:58Z"}),
                        )
                        .unwrap(),
                    )],
                    cx,
                );
                view.folds.open.insert(0);
                view.toggle_run(Key::top(0, 1), cx);
                assert_eq!(view.rows, streamed_rows);
                assert_eq!(lines(view), streamed_lines);
            });
        }
    }

    #[test]
    fn a_toggle_lays_out_what_a_full_layout_does() {
        for name in ["multiturn", "shell", "tests", "plan", "facts"] {
            with_fixture(name, |view, cx| {
                let check = |view: &mut SessionView, what: &str| {
                    let rows = view.rows.clone();
                    view.relayout(false);
                    assert!(view.rows == rows, "{name}: {what}");
                };
                for entry in view.turn_entries() {
                    view.toggle_turn(entry, cx);
                    check(view, "turn");
                }
                let rows: Vec<Row> = view.rows.iter().map(|(row, _)| *row).collect();
                for row in rows {
                    match row {
                        Row::Run(entry, start) => {
                            view.toggle_run(Key::top(entry, start), cx);
                            check(view, "run");
                        }
                        Row::Item(entry, item) | Row::Nested(entry, item) => {
                            let key = Key::top(entry, item);
                            view.toggle(key, cx);
                            check(view, "call");
                            view.toggle_full(key, cx);
                            check(view, "full");
                        }
                        Row::Plan(entry, item) => {
                            view.toggle_plan(Key::top(entry, item), cx);
                            check(view, "plan");
                        }
                        _ => {}
                    }
                }
            });
        }
    }
}
