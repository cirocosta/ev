//! The reader's disclosures: what each toggle opens or closes, and laying
//! the rows out again to match.

use ev_gui::{Context, ListOffset, px};
use ev_protocol::{Entry, Item};

use super::rows::{
    Row, Step, TestRow, activity_group, activity_header, activity_key, activity_ranges, stream_key,
};
use super::{Key, SessionView};
use crate::collections::flip;

impl SessionView {
    /// Shows or hides a tool call's output, or a subagent's child.
    pub fn toggle(&mut self, key: Key, cx: &mut Context<Self>) {
        flip(&mut self.folds.calls, key);
        self.want_tool_thumbs();
        self.load_thumbs(cx);
        // a child followed or dropped changes the rows of its call, and
        // what the inspector and the timeline show.
        if self.sync_children(cx) {
            self.relayout(false);
            cx.notify();
        } else {
            self.refold(key.row_entry(), cx);
        }
    }

    /// A disclosure changed: only the rows from `entry` on show it.
    fn refold(&mut self, entry: usize, cx: &mut Context<Self>) {
        self.relayout_from(false, entry);
        self.panes.redraw_transcript(cx);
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
        self.panes.redraw_transcript(cx);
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
        if let Some((reading, _)) = &mut self.search.restore {
            reading.folds.latest = Some(key);
            reading.folds.auto_full.insert(key);
        }
        if let Some(previous) = previous.filter(|previous| *previous != key) {
            // the former latest answer regains its ordinary disclosure footer.
            self.relayout_from(false, previous.row_entry());
        }
    }

    /// An item landing in the running turn moves the key the streaming
    /// text will land as; what the answer shows stays with it. Whoever
    /// moved the key lays the rows out.
    pub(super) fn carry_stream_folds(&mut self, was: Option<Key>) {
        if self.streamed.text.trim().is_empty() {
            return;
        }
        let (Some(was), Some(now)) = (was, stream_key(&self.transcript)) else {
            return;
        };
        if was == now {
            return;
        }
        self.folds.move_stream(was, now);
        // a search's saved folds follow too.
        if let Some(search) = &mut self.feed_search {
            search.move_stream(was, now);
        }
        if let Some((reading, _)) = &mut self.search.restore {
            reading.folds.move_stream(was, now);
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
            stream_key(&self.transcript)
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
        self.refold(key.row_entry(), cx);
    }

    /// Focus survives list-row replacement when an output disclosure changes height.
    pub(crate) fn raw_output_focus(&self, key: Key, cx: &mut ev_gui::App) -> ev_gui::FocusHandle {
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
        self.refold(key.row_entry(), cx);
    }

    pub(crate) fn toggle_mcp_section(&mut self, key: Key, section: u8, cx: &mut Context<Self>) {
        flip(&mut self.folds.mcp_sections, (key, section));
        self.refold(key.row_entry(), cx);
    }

    /// Shows a structured result as raw output, without changing its text cap.
    pub fn toggle_raw(&mut self, key: Key, cx: &mut Context<Self>) {
        flip(&mut self.folds.raw, key);
        self.refold(key.row_entry(), cx);
    }

    /// Shows a message's diagram as its source, or as a diagram again.
    pub fn toggle_source(&mut self, key: Key, hash: u64, cx: &mut Context<Self>) {
        flip(&mut self.folds.sources, (key, hash));
        self.refold(key.row_entry(), cx);
    }

    /// Opens a plan into its steps, or folds it to its line.
    pub fn toggle_plan(&mut self, key: Key, cx: &mut Context<Self>) {
        flip(&mut self.folds.plans, key);
        self.refold(key.row_entry(), cx);
    }

    /// Opens a file of a test run into its cases, or a case into its
    /// message, or folds it.
    pub(super) fn toggle_test(&mut self, row: TestRow, cx: &mut Context<Self>) {
        flip(&mut self.folds.tests, (row.key(), row.file, row.case));
        self.refold(row.entry, cx);
    }

    pub fn toggle_setup(&mut self, entry: usize, cx: &mut Context<Self>) {
        flip(&mut self.folds.setup, entry);
        self.refold(entry, cx);
    }

    pub(super) fn containing_activity(&self, key: Key) -> Option<Key> {
        let source = self.transcript_of(key)?;
        let Entry::Turn(turn) = source.entries.get(key.entry)? else {
            return None;
        };
        activity_ranges(turn)
            .find(|(start, end)| *start <= key.item && key.item < *end)
            .map(|(item, _)| Key { item, ..key })
            .filter(|key| activity_group(turn, self.activity_context(source, *key)))
    }

    /// Every activity section known now, loaded children's too.
    pub(super) fn activity_keys(&self) -> Vec<Key> {
        let mut keys = Vec::new();
        let mut collect = |source: &ev_protocol::Transcript, call| {
            for (entry, value) in source.entries.iter().enumerate() {
                let Entry::Turn(turn) = value else { continue };
                let key = Key {
                    call,
                    entry,
                    item: 0,
                };
                keys.extend(
                    activity_ranges(turn)
                        .map(|(item, _)| Key { item, ..key })
                        .filter(|key| activity_group(turn, self.activity_context(source, *key))),
                );
            }
        };
        collect(&self.transcript, None);
        for (&call, child) in &self.children {
            collect(&child.transcript, Some(call));
        }
        keys
    }

    fn activity_anchor(&self) -> Option<Row> {
        let row = self.rows.get(self.list.logical_scroll_top().item_ix)?.0;
        // a child's descendants disappear with the parent call's section too.
        let parent = match row {
            Row::Child((e, i), _) => self.containing_activity(Key::top(e, i)),
            _ => None,
        };
        let key = parent.or_else(|| self.containing_activity(activity_key(row)?))?;
        Some(activity_header(key))
    }

    pub fn toggle_activity(&mut self, key: Key, cx: &mut Context<Self>) {
        let collapsed = self.folds.activity_collapsed(key);
        // a search draws every section open, so a click there is no
        // expansion by hand; it flips the saved choice as before.
        if collapsed && self.folds.compact && self.feed_search.is_none() {
            // opening one by hand ends the mode; the others stay as they show.
            let keys = self.activity_keys();
            self.set_compact_folds(false, Some(&keys));
            // a restore still to land keeps the group open too.
            let restores = [
                self.search
                    .restore
                    .as_mut()
                    .map(|(reading, _)| &mut reading.folds),
                self.restore_anchor
                    .as_mut()
                    .map(|(local, _)| &mut local.folds),
            ];
            for folds in restores.into_iter().flatten() {
                folds.reveal_activity(key);
            }
            crate::layout::Panes::release_compact(cx);
            let bar = self.panes.bar_id();
            let app: &mut ev_gui::App = cx;
            app.notify(bar);
        }
        let anchor = if collapsed {
            None
        } else {
            self.rows
                .get(self.list.logical_scroll_top().item_ix)
                .and_then(|(row, _)| {
                    let own = activity_key(*row).and_then(|k| self.containing_activity(k));
                    let parent = match row {
                        Row::Child((e, i), _) => self.containing_activity(Key::top(*e, *i)),
                        _ => None,
                    };
                    (own == Some(key) || parent == Some(key)).then_some(activity_header(key))
                })
        };
        flip(&mut self.folds.activities, key);
        self.mark_latest_unseen();
        self.refold(key.row_entry(), cx);
        if let Some(anchor) = anchor
            && let Some(item_ix) = self.rows.iter().position(|(row, _)| *row == anchor)
        {
            self.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
        }
    }

    /// Folds a turn into its header, or unfolds it.
    pub fn toggle_turn(&mut self, entry: usize, cx: &mut Context<Self>) {
        flip(&mut self.folds.open, entry);
        self.at_tail.set(false);
        self.refold(entry, cx);
    }

    /// Turns compact mode on or off for every session, as its toggle does.
    pub(super) fn toggle_compact(&mut self, cx: &mut Context<Self>) {
        let compact = !self.folds.compact;
        self.apply_compact(compact, None, cx);
        crate::layout::Panes::set_compact(compact, cx);
    }

    /// A resized pane draws everything again; a mode another session
    /// changed draws only the rows and the bar.
    pub(super) fn observe_panes(cx: &mut Context<Self>) -> ev_gui::Subscription {
        let mut seen = crate::layout::Panes::of(cx);
        cx.observe_global::<crate::layout::Panes>(move |view, cx| {
            let panes = crate::layout::Panes::of(cx);
            let compact = panes.compact.on();
            if compact != view.folds.compact {
                let released = panes.compact == crate::layout::Compact::Released;
                let keys = released.then(|| view.activity_keys());
                view.apply_compact(compact, keys.as_deref(), cx);
            }
            if !panes.same_split(&seen) {
                cx.notify();
            }
            seen = panes;
        })
    }

    /// Lays the rows out under `compact`, keeping the section at the top
    /// of the viewport in view as it collapses.
    fn apply_compact(&mut self, compact: bool, keep: Option<&[Key]>, cx: &mut Context<Self>) {
        let anchor = (compact && !self.at_tail.get())
            .then(|| self.activity_anchor())
            .flatten();
        self.set_compact_folds(compact, keep);
        self.relayout(false);
        if let Some(anchor) = anchor
            && let Some(item_ix) = self.rows.iter().position(|(row, _)| *row == anchor)
        {
            self.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
        }
        self.panes.redraw_transcript(cx);
        // the toggle shows the mode.
        let bar = self.panes.bar_id();
        let app: &mut ev_gui::App = cx;
        app.notify(bar);
    }

    /// the folds a search or a restore will put back follow the mode too.
    fn set_compact_folds(&mut self, compact: bool, keep: Option<&[Key]>) {
        self.folds.set_compact(compact, keep);
        if let Some(search) = &mut self.feed_search {
            search.set_compact(compact, keep);
        }
        if let Some((reading, _)) = &mut self.search.restore {
            reading.folds.set_compact(compact, keep);
        }
        if let Some((local, _)) = &mut self.restore_anchor {
            local.folds.set_compact(compact, keep);
        }
    }

    pub(super) fn fold_all(&mut self, fold: bool, cx: &mut Context<Self>) {
        if fold {
            self.folds.open.clear();
        } else {
            self.folds.open.extend(self.turn_entries());
        }
        self.mark_latest_unseen();
        self.relayout(false);
        self.panes.redraw_transcript(cx);
    }

    /// `/fold` and `/unfold` also cleared the box and its notice.
    pub(super) fn fold_command(&mut self, fold: bool, cx: &mut Context<Self>) {
        self.fold_all(fold, cx);
        cx.notify();
    }
}
