//! Search decoration and occurrence reveal without changing transcript height keys.

use std::{
    cell::Cell,
    collections::HashMap,
    hash::{Hash, Hasher},
    ops::Range,
    rc::Rc,
};

use ev_protocol::{Entry, Item};
use gpui::{
    AnyElement, Context, Entity, InteractiveElement, IntoElement, ListOffset, ParentElement,
    Styled, StyledText, Window, div, px,
};

use super::{
    Key, Row, SessionView,
    rows::find_run_with,
    search::{DocumentId, Hit, Kind},
};
use crate::{cards, markdown, selection, theme};

type LeafRanges = Rc<[(usize, Range<usize>)]>;
type RangesByDocument = HashMap<DocumentId, LeafRanges>;

#[derive(Default)]
pub(super) struct Ranges {
    generation: u64,
    documents: RangesByDocument,
}

impl SessionView {
    pub(super) fn search_row_shape(&self, row: Row) -> u64 {
        if self.feed_search.is_none() {
            return 0;
        }
        let (Row::Item(entry, item) | Row::Nested(entry, item) | Row::Plan(entry, item)) = row
        else {
            return 0;
        };
        let id = DocumentId {
            entry,
            item,
            kind: Kind::Tool,
        };
        let context = self.search_tool_context().filter(|hit| hit.document == id);
        let count = if context.is_some() {
            0
        } else {
            self.search_ranges(id).map_or(0, |ranges| ranges.len())
        };
        if count == 0 && context.is_none() {
            return 0;
        }
        let mut hash = std::hash::DefaultHasher::new();
        count.hash(&mut hash);
        context.map(|hit| &hit.range).hash(&mut hash);
        hash.finish()
    }

    pub(super) fn search_hit(&self) -> Option<&Hit> {
        let state = self.feed_search.as_ref()?;
        let results = state.results.as_ref()?;
        if !results.accepts(self.search_generation, state.sources.revision()) {
            return None;
        }
        results.hits.get(state.active?)
    }

    fn search_ranges(&self, id: DocumentId) -> Option<LeafRanges> {
        let state = self.feed_search.as_ref()?;
        let results = state.results.as_ref()?;
        if !results.accepts(self.search_generation, state.sources.revision()) {
            return None;
        }
        let mut cache = self.search_ranges.borrow_mut();
        if cache.generation != results.generation {
            let mut grouped: HashMap<DocumentId, Vec<(usize, Range<usize>)>> = HashMap::new();
            for hit in &results.hits {
                grouped
                    .entry(hit.document)
                    .or_default()
                    .push((hit.leaf, hit.range.clone()));
            }
            cache.documents = grouped
                .into_iter()
                .map(|(id, ranges)| (id, ranges.into()))
                .collect();
            cache.generation = results.generation;
        }
        cache.documents.get(&id).cloned()
    }

    pub(super) fn search_decoration(&self, key: Key, kind: Kind) -> Option<selection::Search> {
        if key.call.is_some() {
            return None;
        }
        let id = DocumentId {
            entry: key.entry,
            item: key.item,
            kind,
        };
        let ranges = self.search_ranges(id)?;
        let state = self.feed_search.as_ref()?;
        let active = self.search_hit().filter(|hit| hit.document == id);
        Some(selection::Search {
            ranges,
            active: active.map(|hit| (hit.leaf, hit.range.clone())),
            reveal: active.map(|_| state.reveal.clone()),
        })
    }

    pub(super) fn stream_search_decoration(
        &self,
        key: Key,
        part: usize,
        kept: &[markdown::Block],
        tail: &[markdown::Block],
    ) -> Option<selection::Search> {
        let mut decoration = self.search_decoration(key, Kind::Stream)?;
        let start = super::search_text::leaf_count(&kept[..part.min(kept.len())]);
        let count = if part < kept.len() {
            super::search_text::leaf_count(&kept[part..=part])
        } else {
            super::search_text::leaf_count(tail)
        };
        decoration.ranges = decoration
            .ranges
            .iter()
            .filter(|(leaf, _)| (start..start + count).contains(leaf))
            .map(|(leaf, range)| (leaf - start, range.clone()))
            .collect();
        decoration.active = decoration
            .active
            .filter(|(leaf, _)| (start..start + count).contains(leaf))
            .map(|(leaf, range)| (leaf - start, range));
        if decoration.active.is_none() {
            decoration.reveal = None;
        }
        Some(decoration)
    }

    pub(super) fn active_search_block(&self, key: Key) -> Option<usize> {
        self.search_hit()
            .filter(|hit| {
                key.call.is_none()
                    && hit.document.kind == Kind::Assistant
                    && hit.document.entry == key.entry
                    && hit.document.item == key.item
            })
            .map(|hit| hit.block)
    }

    pub(super) fn search_reveal(&mut self, cx: &mut Context<Self>) {
        let Some(hit) = self.search_hit().cloned() else {
            return;
        };
        self.at_tail.set(false);
        self.shift.borrow_mut().take();
        self.folds.open.insert(hit.document.entry);
        let key = Key::top(hit.document.entry, hit.document.item);
        if let Some(Entry::Turn(turn)) = self.transcript.entries.get(key.entry) {
            if let Some((start, _)) = find_run_with(
                super::rows::RunContext {
                    transcript: &self.transcript,
                    folds: &self.folds,
                    key,
                    originals: true,
                },
                turn,
                &self.tool_views,
                |range| range.0 <= key.item && key.item < range.1,
            ) {
                self.folds.runs.insert(Key::top(key.entry, start));
            }
            if let Some(Item::Tool(tool)) = turn.items.get(key.item) {
                // structured defaults can add diff/test rows; search reveals raw text instead.
                let shown = self.tool_view(key, tool);
                let close_default =
                    super::Folds::diff_default(&self.transcript.state.session.cwd, tool)
                        || shown.tests.as_ref().is_some_and(|tests| tests.failed > 0);
                if close_default {
                    self.folds.calls.insert(key);
                } else {
                    self.folds.calls.remove(&key);
                }
            }
        }
        self.folds.full.insert(key);
        self.relayout(false);
        let row = self.search_row(&hit);
        if let Some(row) = row {
            self.list.scroll_to(ListOffset {
                item_ix: row,
                offset_in_item: px(0.),
            });
        }
        if let Some(state) = &mut self.feed_search {
            state.reveal = Rc::new(Cell::new(None));
            state.pending_reveal = true;
        }
        self.search_reveal_attempts = 0;
        cx.notify();
    }

    fn search_row(&self, hit: &Hit) -> Option<usize> {
        self.rows.iter().position(|(row, _)| match *row {
            Row::Item(entry, item) | Row::Nested(entry, item) | Row::Plan(entry, item) => {
                (entry, item) == (hit.document.entry, hit.document.item)
            }
            Row::Stream(entry, part) if hit.document.kind == Kind::Stream => {
                entry == hit.document.entry
                    && part == hit.block.min(self.stream_markdown.parts()[0].len())
            }
            _ => false,
        })
    }

    pub(super) fn prepare_search_reveal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = &mut self.feed_search else {
            return;
        };
        if !state.pending_reveal {
            return;
        }
        state.pending_reveal = false;
        let reveal = state.reveal.clone();
        let generation = self.search_generation;
        let intent_generation = self.scroll_intent_generation.get();
        let view = cx.weak_entity();
        let viewport = self.list.viewport_bounds();
        let center = if viewport.size.height > px(0.) {
            viewport.center().y
        } else {
            window.viewport_size().height / 2.
        };
        // deferred effects run after this frame has painted its text layouts.
        cx.defer(move |cx| {
            let _ = view.update(cx, |view, cx| {
                if generation != view.search_generation
                    || view
                        .feed_search
                        .as_ref()
                        .is_none_or(|state| !Rc::ptr_eq(&state.reveal, &reveal))
                {
                    return;
                }
                // manual navigation supersedes even an already queued reveal.
                if intent_generation != view.scroll_intent_generation.get() {
                    if let Some(state) = &mut view.feed_search {
                        state.pending_reveal = false;
                    }
                    return;
                }
                let bounds = reveal.take();
                view.search_reveal_attempts += 1;
                let delta = bounds.map(|bounds| bounds.top() - center);
                let moved = delta.is_some_and(|delta| {
                    if delta.abs() <= px(24.) {
                        return false;
                    }
                    let top = view.list.logical_scroll_top();
                    let offset = (top.offset_in_item + delta).max(px(0.));
                    if offset == top.offset_in_item {
                        return false;
                    }
                    view.list.scroll_to(ListOffset {
                        item_ix: top.item_ix,
                        offset_in_item: offset,
                    });
                    true
                });
                let retry = (bounds.is_none() || moved) && view.search_reveal_attempts < 4;
                if let Some(state) = &mut view.feed_search {
                    state.pending_reveal = retry;
                }
                if retry || moved {
                    cx.notify();
                }
            });
        });
    }

    pub(super) fn search_tool_card(
        &self,
        ix: usize,
        key: Key,
        tool: &ev_protocol::ToolCallItem,
        view: &Entity<Self>,
    ) -> Option<AnyElement> {
        let hit = self.search_tool_context().filter(|hit| {
            key.call.is_none() && hit.document.entry == key.entry && hit.document.item == key.item
        })?;
        let source = &tool.result.as_ref()?.text;
        let excerpt = super::search::excerpt(source, &hit.range)?;
        let state = self.feed_search.as_ref()?;
        let decoration = self
            .search_hit()
            .filter(|active| *active == hit)
            .and_then(|_| self.search_ranges(hit.document))
            .map(|ranges| {
                let ranges = ranges
                    .iter()
                    .filter(|(_, range)| {
                        range.start >= excerpt.source.start && range.end <= excerpt.source.end
                    })
                    .map(|(_, range)| {
                        (
                            0,
                            range.start - excerpt.source.start..range.end - excerpt.source.start,
                        )
                    })
                    .collect();
                selection::Search {
                    ranges,
                    active: Some((0, excerpt.hit)),
                    reveal: Some(state.reveal.clone()),
                }
            });
        let shown = self.tool_view(key, tool);
        let header = cards::tool(
            ix,
            key,
            tool,
            (
                &shown.status,
                &shown.body,
                None,
                cards::Shown {
                    expanded: false,
                    full: false,
                    inline: false,
                    live: None,
                },
            ),
            (&self.machine, &self.transcript.state.session.cwd),
            view,
        );
        let text: gpui::SharedString = excerpt.text.to_string().into();
        let output = selection::scope_as_search(
            cards::hashed("search-tool-output", key),
            decoration,
            |selection| selection.text(StyledText::new(text.clone()), text, selection::Join::BLOCK),
        );
        Some(
            div()
                .flex()
                .flex_col()
                .child(header)
                .child(
                    div()
                        .debug_selector(|| "search-tool-window".into())
                        .ml(px(cards::DISCLOSURE_WIDTH + cards::MARK_WIDTH))
                        .p_3()
                        .rounded(px(6.))
                        .bg(theme::code_bg())
                        .font_family("Menlo")
                        .text_size(px(12.))
                        .whitespace_normal()
                        .child(output),
                )
                .into_any_element(),
        )
    }

    pub(super) fn search_tool_badge(&self, key: Key, card: AnyElement) -> AnyElement {
        let count = self
            .search_ranges(DocumentId {
                entry: key.entry,
                item: key.item,
                kind: Kind::Tool,
            })
            .map_or(0, |ranges| ranges.len());
        if key.call.is_some() || count == 0 {
            return card;
        }
        div()
            .flex()
            .flex_col()
            .child(card)
            .child(
                div()
                    .ml(px(42.))
                    .text_xs()
                    .text_color(theme::muted())
                    .child(format!(
                        "{count} {}",
                        if count == 1 { "match" } else { "matches" }
                    )),
            )
            .into_any_element()
    }
}
