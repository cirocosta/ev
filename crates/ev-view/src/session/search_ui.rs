//! Ephemeral feed search. The ordinary composer is never edited or replaced.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use ev_gui::{
    AnyElement, Bounds, Context, Entity, Focusable, KeyDownEvent, ListOffset, ParentElement,
    Pixels, Styled, Subscription, Task, Window, div, prelude::*, px,
};
use ev_protocol::{Entry, Item};

use super::naming::Refocus;
use super::rows::{row_entry, stream_key};
use super::search;
use super::{Folds, Row, SessionView};
use crate::editor::{Editor, EditorEvent};
use crate::{composer::Mode, theme};

#[derive(Clone)]
pub(super) struct Reading {
    pub(super) folds: Folds,
    pub(super) top: ListOffset,
    pub(super) row: Option<Row>,
    pub(super) tail: bool,
    pub(super) intent_generation: u64,
}

struct Checkpoint {
    query: String,
    query_capped: bool,
    results: Option<Rc<search::Results>>,
    active: Option<usize>,
    reading: Reading,
}

#[derive(Clone, Copy, PartialEq)]
enum Intent {
    None,
    Preview,
    Resume,
}

pub(super) struct State {
    pub(super) editor: Entity<Editor>,
    pub(super) editing: bool,
    pub(super) sources: search::Sources,
    pub(super) results: Option<Rc<search::Results>>,
    pub(super) active: Option<usize>,
    pub(super) original: Reading,
    pub(super) reveal: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(super) pending_reveal: bool,
    edit_origin: Reading,
    committed: Option<Checkpoint>,
    query: String,
    query_capped: bool,
    intent: Intent,
    focus: Option<ev_gui::FocusHandle>,
    worker: search::Worker,
    _events: [Subscription; 2],
    _results: Task<()>,
}

/// What a view keeps of its search beyond [`State`], some of it to finish
/// after the search closes.
#[derive(Default)]
pub(super) struct Tracking {
    pub(super) follow: Cell<bool>,
    pub(super) restore: Option<(Reading, u64)>,
    pub(super) generation: u64,
    restore_epoch: u64,
    pub(super) ranges: RefCell<super::search_drawing::Ranges>,
    pub(super) reveal_attempts: u8,
}

impl State {
    fn checkpoint(&self, reading: Reading) -> Checkpoint {
        Checkpoint {
            query: self.query.clone(),
            query_capped: self.query_capped,
            results: self.results.clone(),
            active: self.active,
            reading,
        }
    }

    fn begin_edit(&mut self, reading: Reading) {
        if !self.editing {
            self.committed = Some(self.checkpoint(reading.clone()));
            self.edit_origin = reading;
            self.editing = true;
        }
    }

    /// Starts revealing over, as what the last reveal measured is stale.
    pub(super) fn fresh_reveal(&mut self, pending: bool) {
        self.reveal = Rc::default();
        self.pending_reveal = pending;
    }

    pub(super) fn move_stream(&mut self, from: super::Key, to: super::Key) {
        self.original.folds.move_stream(from, to);
        self.edit_origin.folds.move_stream(from, to);
        if let Some(checkpoint) = &mut self.committed {
            checkpoint.reading.folds.move_stream(from, to);
        }
    }

    pub(super) fn set_compact(&mut self, compact: bool, keep: Option<&[super::Key]>) {
        self.original.folds.set_compact(compact, keep);
        self.edit_origin.folds.set_compact(compact, keep);
        if let Some(checkpoint) = &mut self.committed {
            checkpoint.reading.folds.set_compact(compact, keep);
        }
    }

    pub(super) fn auto_expand_answer(&mut self, key: super::Key) {
        self.original.folds.latest = Some(key);
        self.original.folds.auto_full.insert(key);
        self.edit_origin.folds.latest = Some(key);
        self.edit_origin.folds.auto_full.insert(key);
        if let Some(checkpoint) = &mut self.committed {
            checkpoint.reading.folds.latest = Some(key);
            checkpoint.reading.folds.auto_full.insert(key);
        }
    }
}

/// The first entry whose tool rows take another shape from new results: a
/// shape reads how many hits its document has and where the active hit is.
/// Hits come in document order.
fn changed_tool_rows(
    old: &[search::Hit],
    old_active: Option<&search::Hit>,
    new: &[search::Hit],
    new_active: Option<&search::Hit>,
) -> Option<usize> {
    let tool = |hit: &&search::Hit| hit.document.kind == search::Kind::Tool;
    let first = |a: Option<&search::Hit>, b: Option<&search::Hit>| {
        a.into_iter().chain(b).map(|hit| hit.document.entry).min()
    };
    let (mut was, mut is) = (old.iter().filter(tool), new.iter().filter(tool));
    let listed = loop {
        match (was.next(), is.next()) {
            (None, None) => break None,
            (a, b) if a.map(|hit| hit.document) == b.map(|hit| hit.document) => {}
            (a, b) => break first(a, b),
        }
    };
    let (a, b) = (old_active.filter(tool), new_active.filter(tool));
    let active = if a == b { None } else { first(a, b) };
    listed.into_iter().chain(active).min()
}

impl SessionView {
    fn search_reading(&self) -> Reading {
        let top = self.list.logical_scroll_top();
        Reading {
            folds: self.folds.clone(),
            top,
            row: self.rows.get(top.item_ix).map(|(row, _)| *row),
            tail: self.at_tail.get(),
            intent_generation: self.scroll_intent_generation.get(),
        }
    }

    pub(super) fn start_feed_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.begin_feed_search(cx) {
            self.focus_box(window, cx);
        }
    }

    pub(super) fn begin_feed_search(&mut self, cx: &mut Context<Self>) -> bool {
        if self.attaching.markup.is_some() {
            return false;
        }
        if self.file_focused()
            || self.draft.is_some()
            || self.changes_in_feed()
            || self.editor.read(cx).draft_snapshot().is_none()
        {
            return false;
        }
        self.mark_latest_unseen();
        self.search.restore = None;
        self.search.restore_epoch = self.search.restore_epoch.wrapping_add(1);
        let reading = self.search_reading();
        if let Some(state) = self.feed_search.as_mut() {
            state.begin_edit(reading);
            self.refocus = Refocus::Box;
            self.panes.box_changed();
            cx.notify();
            return true;
        }
        let editor = cx.new(|cx| Editor::new("Search this chat", cx).single_line());
        let events = [
            cx.observe(&editor, |view, _, cx| view.preview_feed_search(cx)),
            cx.subscribe(&editor, |view, _, event, cx| match event {
                EditorEvent::Send | EditorEvent::Queue => view.confirm_feed_search(cx),
                EditorEvent::Interrupt => view.cancel_feed_search(cx),
                _ => {}
            }),
        ];
        let (tx, rx) = async_channel::bounded(1);
        let worker = search::Worker::new(super::search_text::parse, move |result| {
            let _ = tx.force_send(result);
        });
        let results = cx.spawn(async move |view, cx| {
            while let Ok(result) = rx.recv().await {
                if view
                    .update(cx, |view, cx| view.accept_feed_search(result, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        self.feed_search = Some(State {
            editor: editor.clone(),
            editing: true,
            sources: search::Sources::default(),
            results: None,
            active: None,
            original: reading.clone(),
            edit_origin: reading,
            reveal: Rc::new(Cell::new(None)),
            pending_reveal: false,
            committed: None,
            query: String::new(),
            query_capped: false,
            intent: Intent::Preview,
            focus: None,
            worker,
            _events: events,
            _results: results,
        });
        self.search.follow.set(true);
        self.at_tail.set(false);
        self.relayout(false);
        self.sync_search_sources(0, true, cx);
        self.refocus = Refocus::Box;
        self.panes.box_changed();
        cx.notify();
        true
    }

    pub(super) fn search_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.feed_focus.contains_focused(window, cx)
            || event.keystroke.modifiers.platform
            || event.keystroke.modifiers.control
            || event.keystroke.modifiers.alt
        {
            return;
        }
        let key = event.keystroke.key.as_str();
        if key == "/" {
            self.start_feed_search(window, cx);
            cx.stop_propagation();
            return;
        }
        let Some(state) = self.feed_search.as_mut().filter(|state| !state.editing) else {
            return;
        };
        match key {
            "escape" => self.cancel_feed_search(cx),
            "n" | "N" => {
                let backwards = key == "N" || event.keystroke.modifiers.shift;
                state.active = state
                    .results
                    .as_ref()
                    .and_then(|results| results.step(state.active, backwards));
                state.fresh_reveal(state.active.is_some());
                self.search_reveal(cx);
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn preview_feed_search(&mut self, cx: &mut Context<Self>) {
        let reading = self.search_reading();
        let Some(state) = self.feed_search.as_mut() else {
            return;
        };
        let text = state.editor.read(cx).text().to_owned();
        if state.query == text {
            return;
        }
        state.begin_edit(reading);
        let query = search::Query::new(&text);
        state.query_capped = query.capped;
        if query.capped {
            state
                .editor
                .update(cx, |editor, cx| editor.set_text(&query.text, cx));
        }
        state.query = query.text;
        state.intent = Intent::Preview;
        self.search.restore = None;
        self.search.restore_epoch = self.search.restore_epoch.wrapping_add(1);
        self.submit_feed_search(cx);
    }

    fn submit_feed_search(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.feed_search.as_mut() else {
            return;
        };
        self.search.generation = self.search.generation.wrapping_add(1);
        if state.pending_reveal && state.intent == Intent::None {
            state.intent = Intent::Resume;
        }
        state.fresh_reveal(false);
        state.worker.submit(
            state
                .sources
                .request(self.search.generation, search::Query::new(&state.query)),
        );
        self.redraw_search(cx);
    }

    /// A scan began or ended: only the rows' marks and the box's count
    /// show it, and streaming text starts a scan per batch.
    fn redraw_search(&self, cx: &mut Context<Self>) {
        self.panes.redraw_transcript(cx);
        self.panes.redraw_box(cx);
    }

    fn accept_feed_search(&mut self, result: search::Results, cx: &mut Context<Self>) {
        let Some(state) = self.feed_search.as_mut() else {
            return;
        };
        if !result.accepts(self.search.generation, state.sources.revision()) {
            return;
        }
        let old_hit = state
            .results
            .as_ref()
            .and_then(|results| state.active.and_then(|at| results.hits.get(at)));
        let finalized = old_hit.is_some_and(|old| {
            old.document.kind == search::Kind::Stream
                && result.hits.iter().any(|hit| {
                    hit.document.kind == search::Kind::Assistant
                        && hit.document.entry == old.document.entry
                        && hit.document.item == old.document.item
                })
        });
        let preview = state.intent == Intent::Preview;
        let reveal = state.intent != Intent::None || finalized;
        let old = state
            .results
            .as_ref()
            .and_then(|results| state.active.and_then(|at| results.hits.get(at)));
        state.active = if preview {
            let entry = state.edit_origin.row.map_or(0, row_entry);
            result
                .hits
                .iter()
                .position(|hit| hit.document.entry >= entry)
                .or_else(|| (!result.hits.is_empty()).then_some(0))
        } else {
            result.retain_active(old)
        };
        let tool_rows = changed_tool_rows(
            state.results.as_ref().map_or(&[], |old| &old.hits),
            old,
            &result.hits,
            state.active.and_then(|at| result.hits.get(at)),
        );
        state.results = Some(Rc::new(result));
        state.fresh_reveal(reveal && state.active.is_some());
        if state.active.is_none() && preview {
            self.search.restore = Some((
                state.edit_origin.clone(),
                self.scroll_intent_generation.get(),
            ));
        }
        state.intent = Intent::None;
        if reveal {
            self.search_reveal(cx);
        } else if let Some(entry) = tool_rows {
            self.relayout_from(false, entry);
        }
        self.redraw_search(cx);
    }

    fn confirm_feed_search(&mut self, cx: &mut Context<Self>) {
        self.preview_feed_search(cx);
        let reading = self.search_reading();
        let Some(state) = self.feed_search.as_mut() else {
            return;
        };
        if state.query.is_empty()
            && let Some(checkpoint) = &state.committed
        {
            state.query.clone_from(&checkpoint.query);
            state.query_capped = checkpoint.query_capped;
            let text = state.query.clone();
            state
                .editor
                .update(cx, |editor, cx| editor.set_text(&text, cx));
            state.intent = Intent::Preview;
        }
        state.editing = false;
        state.focus = Some(self.feed_focus.clone());
        state.committed = Some(state.checkpoint(reading));
        // a scan may still be pending when Enter confirms the query.
        self.submit_feed_search(cx);
        self.panes.box_changed();
        cx.notify();
    }

    pub(super) fn cancel_feed_search(&mut self, cx: &mut Context<Self>) {
        self.search.restore_epoch = self.search.restore_epoch.wrapping_add(1);
        self.search.generation = self.search.generation.wrapping_add(1);
        self.shift.borrow_mut().take();
        let Some(mut state) = self.feed_search.take() else {
            return;
        };
        state.worker.cancel(self.search.generation);
        state.fresh_reveal(false);
        if state.editing
            && let Some(checkpoint) = state.committed.take()
        {
            state.query.clone_from(&checkpoint.query);
            state.query_capped = checkpoint.query_capped;
            state
                .editor
                .update(cx, |editor, cx| editor.set_text(&checkpoint.query, cx));
            state.results.clone_from(&checkpoint.results);
            state.active = checkpoint.active;
            self.search.restore = Some((
                checkpoint.reading.clone(),
                self.scroll_intent_generation.get(),
            ));
            state.committed = Some(checkpoint);
            state.editing = false;
            state.focus = Some(self.feed_focus.clone());
            state.intent = Intent::None;
            state.worker.submit(
                state
                    .sources
                    .request(self.search.generation, search::Query::new(&state.query)),
            );
            self.feed_search = Some(state);
        } else {
            self.search.restore = Some((state.original, self.scroll_intent_generation.get()));
            self.refocus = super::naming::Refocus::Box;
        }
        self.relayout(false);
        self.panes.box_changed();
        cx.notify();
    }

    pub(crate) fn leave_feed_search(&mut self, cx: &mut Context<Self>) {
        if self.feed_search.is_none() {
            return;
        }
        self.search.generation = self.search.generation.wrapping_add(1);
        if let Some(state) = self.feed_search.take() {
            state.worker.cancel(self.search.generation);
        }
        self.search.restore = None;
        self.search.restore_epoch = self.search.restore_epoch.wrapping_add(1);
        self.search.follow.set(false);
        self.at_tail.set(false);
        self.shift.borrow_mut().take();
        self.refocus = super::naming::Refocus::Box;
        self.relayout(false);
        self.panes.box_changed();
        cx.notify();
    }

    pub(crate) fn find_feed(
        &mut self,
        _: &super::FindFeed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.find_file(window, cx) {
            return;
        }
        let focused = self.feed_focus.contains_focused(window, cx)
            || (self.commenting()
                && self
                    .reviewing
                    .comment_editor
                    .read(cx)
                    .focus_handle(cx)
                    .contains_focused(window, cx))
            || (self.answering()
                && (self.asking.focus.contains_focused(window, cx)
                    || self
                        .asking
                        .editor
                        .read(cx)
                        .focus_handle(cx)
                        .contains_focused(window, cx)))
            || self
                .editor
                .read(cx)
                .focus_handle(cx)
                .contains_focused(window, cx)
            || self.feed_search.as_ref().is_some_and(|state| {
                state
                    .editor
                    .read(cx)
                    .focus_handle(cx)
                    .contains_focused(window, cx)
            });
        if focused {
            self.start_feed_search(window, cx);
        }
    }

    pub(super) fn prepare_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.presentation.focus != super::pane::Focus::Session {
            return;
        }
        self.prepare_search_reveal(window, cx);
        if let Some(state) = self.feed_search.as_mut()
            && let Some(focus) = state.focus.take()
        {
            focus.focus(window);
        }
        let Some((reading, generation)) = self.search.restore.take() else {
            return;
        };
        if generation != self.scroll_intent_generation.get() {
            if self.feed_search.is_none() {
                self.search.follow.set(false);
            }
            return;
        }
        self.shift.borrow_mut().take();
        self.folds = reading.folds.clone();
        self.sync_children(cx);
        self.relayout(false);
        let epoch = self.search.restore_epoch;
        let view = cx.weak_entity();
        // restore after this frame measures the composer, not a platform display tick.
        cx.defer(move |cx| {
            let _ = view.update(cx, |view, cx| {
                if epoch != view.search.restore_epoch {
                    return;
                }
                if view.feed_search.is_none() {
                    view.search.follow.set(false);
                }
                if view.scroll_intent_generation.get() != generation {
                    return;
                }
                let item_ix = reading
                    .row
                    .and_then(|row| {
                        view.rows
                            .iter()
                            .position(|(candidate, _)| *candidate == row)
                    })
                    .unwrap_or(reading.top.item_ix)
                    .min(view.rows.len());
                view.list.scroll_to(ListOffset {
                    item_ix,
                    offset_in_item: reading.top.offset_in_item,
                });
                view.shift.borrow_mut().take();
                if view.feed_search.is_none() {
                    view.at_tail.set(false);
                    view.search.follow.set(false);
                }
                cx.notify();
            });
        });
    }

    pub(super) fn sync_search_sources(&mut self, from: usize, reset: bool, cx: &mut Context<Self>) {
        if self.feed_search.is_none() {
            return;
        }
        let from = if reset { 0 } else { from };
        let mut documents = Vec::new();
        for (entry, value) in self.transcript.entries.iter().enumerate().skip(from) {
            let Entry::Turn(turn) = value else {
                continue;
            };
            for (item, value) in turn.items.iter().enumerate() {
                let (kind, text) = match value {
                    Item::User { text, input, .. } => (
                        if self.review_of(input).is_some() {
                            search::Kind::Review
                        } else {
                            search::Kind::User
                        },
                        text.as_str(),
                    ),
                    Item::Assistant { text, .. } => (search::Kind::Assistant, text.as_str()),
                    Item::Tool(tool) => match &tool.result {
                        Some(result) => (search::Kind::Tool, result.text.as_str()),
                        None => continue,
                    },
                    _ => continue,
                };
                documents.push(search::Document {
                    id: search::DocumentId { entry, item, kind },
                    source: Arc::from(text),
                });
            }
        }
        if !self.streamed.text.is_empty()
            && let Some(key) = stream_key(&self.transcript)
            && key.entry >= from
        {
            documents.push(search::Document {
                id: search::DocumentId {
                    entry: key.entry,
                    item: key.item,
                    kind: search::Kind::Stream,
                },
                source: Arc::from(self.streamed.text.as_str()),
            });
        }
        let state = self.feed_search.as_mut().unwrap();
        state.sources.replace_from(from, documents);
        self.submit_feed_search(cx);
    }

    pub(super) fn search_tool_context(&self) -> Option<&search::Hit> {
        if let Some(hit) = self
            .search_hit()
            .filter(|hit| hit.document.kind == search::Kind::Tool)
        {
            return Some(hit);
        }
        let state = self.feed_search.as_ref()?;
        let current = state.results.as_ref().is_some_and(|results| {
            results.accepts(self.search.generation, state.sources.revision())
        });
        if !state.editing
            || (current
                && state
                    .results
                    .as_ref()
                    .is_some_and(|results| !results.hits.is_empty()))
        {
            return None;
        }
        let checkpoint = state.committed.as_ref()?;
        checkpoint
            .results
            .as_ref()?
            .hits
            .get(checkpoint.active?)
            .filter(|hit| hit.document.kind == search::Kind::Tool)
    }

    fn feed_search_count(&self, state: &State) -> String {
        let Some(result) = state
            .results
            .as_ref()
            .filter(|result| result.accepts(self.search.generation, state.sources.revision()))
        else {
            return if state.query.is_empty() {
                "this chat".into()
            } else {
                "searching".into()
            };
        };
        let count = if result.hits.is_empty() && !result.query.text.is_empty() {
            "no match".to_string()
        } else {
            format!(
                "{}/{}",
                state.active.map_or(0, |at| at + 1),
                result.count_label()
            )
        };
        if state.query_capped {
            format!("{count} (query limited to 4 KiB)")
        } else {
            count
        }
    }

    pub(super) fn search_composer(
        &self,
        view: &Entity<Self>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let state = self.feed_search.as_ref()?;
        let view = view.clone();
        let (model, effort) = self.picked();
        let field = Mode::Search
            .shell(state.editing)
            .debug_selector(|| "feed-search-field".into())
            .on_mouse_down(ev_gui::MouseButton::Left, move |_, window, cx| {
                view.update(cx, |view, cx| view.start_feed_search(window, cx));
            })
            .child(
                Mode::Search
                    .row()
                    .child(
                        div()
                            .id("feed-search-query")
                            .flex_1()
                            .min_w_0()
                            .text_size(px(theme::TEXT))
                            .max_h(px(44.))
                            .overflow_y_scroll()
                            .child(state.editor.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_family(theme::MONO)
                            .text_color(theme::muted())
                            .flex_none()
                            .max_w(ev_gui::relative(0.5))
                            .truncate()
                            .child(self.feed_search_count(state)),
                    ),
            );
        let hint = if state.editing && state.committed.is_some() {
            "Enter keep, Esc restore search"
        } else if state.editing {
            "Enter keep, Esc return to draft"
        } else {
            "n next, N previous, / edit, Esc return to draft"
        };
        Some(crate::composer::center(
            div()
                .w_full()
                .max_w(px(theme::READING_MEASURE))
                .flex()
                .flex_col()
                .debug_selector(|| "session-composer".into())
                .child(field)
                .child(crate::composer::search_footer(
                    &model,
                    &effort,
                    hint,
                    self.composer_stop(cx),
                )),
        ))
    }
}

#[cfg(test)]
#[path = "search_ui_tests.rs"]
mod tests;
