//! The reader's disclosures: what each toggle opens or closes, and laying
//! the rows out again to match.

use ev_protocol::{Entry, Item};
use gpui::{Context, ListOffset, px};

use super::rows::{Row, Step, TestRow, find_run, row_entry};
use super::{Key, SessionView};
use crate::collections::flip;

impl SessionView {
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

    pub(super) fn containing_activity(&self, key: Key) -> Option<Key> {
        let source = self.transcript_of(key)?;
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
        let anchor = collapse.then(|| self.activity_anchor(target)).flatten();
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
                find_run(
                    super::rows::RunContext {
                        transcript: source,
                        folds: &self.folds,
                        key,
                        originals: self.feed_search.is_some(),
                    },
                    turn,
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
}
