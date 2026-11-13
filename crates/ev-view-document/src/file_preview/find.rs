//! Display-coordinate find state for a bounded, immutable preview.
use std::{cell::Cell, collections::HashSet, ops::Range, rc::Rc};

use ev_gui::{
    App, Bounds, Context, Entity, KeyDownEvent, Pixels, SharedString, Subscription, Window,
    prelude::*, px,
};
use ev_view_editor::find::{self, Bar, Event};

use super::FilePreview;
use crate::{
    markdown::{self, Block},
    selection::{self, Join},
};

/// The longest query matched; longer ones report instead of scanning.
const MAX_QUERY: usize = 4096;
/// Paints a reveal waits for its row before giving up.
const REVEAL_ATTEMPTS: u8 = 4;

#[derive(Default)]
pub(super) struct Find {
    pub state: find::State,
    pub bar: Option<Entity<Bar>>,
    subscription: Option<Subscription>,
    /// logical text slots in reading order; loaded images keep an empty slot.
    pub texts: selection::Texts,
    /// Each top-level block's leaves.
    pub blocks: Vec<Range<usize>>,
    /// Leaves drawn inside a sideways-scrolling table, with its key.
    tables: Vec<(Range<usize>, u64)>,
    pub ranges: Rc<[(usize, Range<usize>)]>,
    pub active: Option<usize>,
    /// A one-shot correction token: present only after explicit typing or navigation.
    pub reveal: Option<Rc<Cell<Option<Bounds<Pixels>>>>>,
    pending: bool,
    attempts: u8,
}

impl FilePreview {
    pub fn find_state(&self) -> find::State {
        self.find.state.clone()
    }

    /// Mode transfer is passive: source ranges, active match and reveal are never imported.
    pub fn set_find_state(&mut self, state: find::State, cx: &mut Context<Self>) {
        self.cancel_find_reveal();
        self.find.state = state;
        self.ensure_find_bar(cx);
        let query = self.find.state.query.clone();
        if let Some(bar) = &self.find.bar {
            bar.update(cx, |bar, cx| bar.set_query(&query, cx));
        }
        self.match_find(false, cx);
    }

    /// Whether the document or its Find input holds focus.
    pub fn find_is_focused(&self, window: &Window, cx: &App) -> bool {
        self.is_focused(window)
            || self
                .find
                .bar
                .as_ref()
                .is_some_and(|bar| bar.read(cx).is_focused(window, cx))
    }

    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_find_bar(cx);
        self.find.state.visible = true;
        if let Some(bar) = &self.find.bar {
            bar.read(cx).focus(window, cx);
        }
        cx.notify();
    }

    fn ensure_find_bar(&mut self, cx: &mut Context<Self>) {
        if self.find.bar.is_some() {
            return;
        }
        let bar = cx.new(|cx| Bar::new("PREVIEW", &self.find.state.query, cx));
        self.find.subscription = Some(cx.subscribe(&bar, |preview, _, event, cx| match event {
            Event::Query(query) if *query != preview.find.state.query => {
                preview.find.state.query.clone_from(query);
                preview.match_find(true, cx);
            }
            Event::Query(_) => {}
            Event::Next | Event::Previous | Event::Commit => {
                preview.step_find(matches!(event, Event::Previous), cx);
            }
            Event::Document => {
                preview.find_document_focus = true;
                cx.notify();
            }
            Event::Close => {
                preview.find.state.visible = false;
                preview.cancel_find_reveal();
                preview.find_document_focus = true;
                cx.notify();
            }
        }));
        self.find.bar = Some(bar);
    }

    /// Derives the displayed leaves again after a parse or representation toggle.
    pub(super) fn rebuild_find(&mut self, cx: &mut Context<Self>) {
        let active = self.find.active.and_then(|index| {
            let (leaf, bytes) = self.find.ranges.get(index)?;
            let block = self
                .find
                .blocks
                .iter()
                .position(|range| range.contains(leaf))?;
            Some((block, leaf - self.find.blocks[block].start, bytes.clone()))
        });
        let reveal = self.find.reveal.clone();
        let pending = self.find.pending;
        let attempts = self.find.attempts;
        let derived = display_texts(
            &self.blocks,
            &self.sources,
            self.table_namespace,
            &self.images,
        );
        self.find.texts = derived.texts.into();
        self.find.blocks = derived.blocks;
        self.find.tables = derived.tables;
        self.match_find(false, cx);
        if let Some((block, local, bytes)) = active
            && let Some(range) = self.find.blocks.get(block)
            && let Some(leaf) = range
                .start
                .checked_add(local)
                .filter(|leaf| range.contains(leaf))
            && let Some(index) = self
                .find
                .ranges
                .iter()
                .position(|(at, range)| *at == leaf && *range == bytes)
        {
            self.find.active = Some(index);
            self.find.reveal = reveal;
            self.find.pending = pending;
            self.find.attempts = attempts;
        }
    }

    fn match_find(&mut self, reveal: bool, cx: &mut Context<Self>) {
        self.cancel_find_reveal();
        let query = self.find.state.query.as_str();
        // the preview is bounded to 256 KiB / 4000 lines, so one synchronous pass suffices.
        self.find.ranges = if query.is_empty() || query.len() > MAX_QUERY {
            Rc::from([])
        } else {
            self.find
                .texts
                .iter()
                .enumerate()
                .flat_map(|(leaf, (text, _))| {
                    text.match_indices(query)
                        .map(move |(at, _)| (leaf, at..at + query.len()))
                })
                .collect::<Vec<_>>()
                .into()
        };
        self.find.active = (!self.find.ranges.is_empty()).then_some(0);
        if reveal {
            self.reveal_find();
        }
        cx.notify();
    }

    fn step_find(&mut self, previous: bool, cx: &mut Context<Self>) {
        let count = self.find.ranges.len();
        if count == 0 {
            return;
        }
        self.find.active = Some(match self.find.active {
            Some(at) if previous => (at + count - 1) % count,
            Some(at) => (at + 1) % count,
            None if previous => count - 1,
            None => 0,
        });
        self.reveal_find();
        cx.notify();
    }

    fn reveal_find(&mut self) {
        self.cancel_find_reveal();
        let Some((leaf, _)) = self.find.active.map(|i| &self.find.ranges[i]) else {
            return;
        };
        let block = self.find.blocks.partition_point(|range| range.end <= *leaf);
        if block >= self.blocks.len() {
            return;
        }
        // coarse: the hit's row; the painted hit then corrects within it once.
        self.list.scroll_to(ev_gui::ListOffset {
            item_ix: block,
            offset_in_item: px(0.),
        });
        self.find.reveal = Some(Rc::new(Cell::new(None)));
        self.find.pending = true;
        self.find.attempts = 0;
    }

    pub(super) fn cancel_find_reveal(&mut self) {
        self.find.reveal = None;
        self.find.pending = false;
    }

    /// Schedules the one-shot correction after this frame paints the active hit.
    pub(super) fn prepare_find_reveal(&mut self, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.find.pending) {
            return;
        }
        let Some(token) = self.find.reveal.clone() else {
            return;
        };
        let table = self.find.active.and_then(|i| {
            let leaf = self.find.ranges[i].0;
            self.find
                .tables
                .iter()
                .find(|(range, _)| range.contains(&leaf))
                .map(|(_, key)| *key)
        });
        let preview = cx.weak_entity();
        // deferred effects run after this frame has painted its text layouts.
        cx.defer(move |cx| {
            let _ = preview.update(cx, |preview, cx| {
                if !preview
                    .find
                    .reveal
                    .as_ref()
                    .is_some_and(|current| Rc::ptr_eq(current, &token))
                {
                    return;
                }
                preview.find.attempts += 1;
                let Some(target) = token.take() else {
                    if preview.find.attempts < REVEAL_ATTEMPTS {
                        preview.find.pending = true;
                        cx.notify();
                    } else {
                        preview.cancel_find_reveal();
                    }
                    return;
                };
                let mut moved = table.is_some_and(|key| markdown::table::reveal(key, target));
                let viewport = preview.list.viewport_bounds();
                let margin = (viewport.size.height / 4.).min(px(48.));
                if target.top() < viewport.top() + margin
                    || target.bottom() > viewport.bottom() - margin
                {
                    let delta = target.top() - (viewport.top() + viewport.size.height / 3.);
                    let at = |list: &ev_gui::ListState| {
                        let top = list.logical_scroll_top();
                        (top.item_ix, top.offset_in_item)
                    };
                    let before = at(&preview.list);
                    preview.list.scroll_by(delta);
                    moved |= at(&preview.list) != before;
                }
                // a move repaints the hit once more to confirm; otherwise the token is spent.
                if moved && preview.find.attempts < REVEAL_ATTEMPTS {
                    preview.find.pending = true;
                } else {
                    preview.cancel_find_reveal();
                }
                cx.notify();
            });
        });
    }

    pub(super) fn find_decoration(&self) -> selection::Search {
        let visible = self.find.state.visible;
        selection::Search {
            ranges: if visible {
                self.find.ranges.clone()
            } else {
                Rc::from([])
            },
            active: visible
                .then(|| self.find.active.map(|i| self.find.ranges[i].clone()))
                .flatten(),
            reveal: self.find.reveal.clone(),
        }
    }

    pub(super) fn find_count(&self) -> String {
        if self.find.state.query.is_empty() {
            String::new()
        } else if self.find.state.query.len() > MAX_QUERY {
            "query exceeds 4 KiB".into()
        } else if self.find.ranges.is_empty() {
            "no match".into()
        } else {
            format!(
                "{}/{}",
                self.find.active.map_or(0, |i| i + 1),
                self.find.ranges.len()
            )
        }
    }

    pub(super) fn find_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_focused(window) {
            return;
        }
        let keystroke = &event.keystroke;
        let modified = keystroke.modifiers.platform
            || keystroke.modifiers.control
            || keystroke.modifiers.alt
            || keystroke.modifiers.function;
        match keystroke.key_char.as_deref() {
            Some("/") if !modified => self.open_find(window, cx),
            Some("n" | "N") if !modified && !self.find.ranges.is_empty() => {
                self.find.state.visible = true;
                self.step_find(keystroke.key_char.as_deref() == Some("N"), cx);
            }
            // any other document navigation is the reader's own movement.
            _ => {
                self.cancel_find_reveal();
                return;
            }
        }
        window.prevent_default();
        cx.stop_propagation();
    }
}

#[derive(Default)]
struct Derived {
    texts: Vec<(SharedString, Join)>,
    blocks: Vec<Range<usize>>,
    tables: Vec<(Range<usize>, u64)>,
}

/// logical text slots reserved by the renderer, including empty loaded-image slots.
fn display_texts(
    blocks: &[Block],
    sources: &HashSet<u64>,
    namespace: u64,
    images: &markdown::PreviewImages,
) -> Derived {
    let mut derived = Derived::default();
    let mut pending = None;
    for block in blocks {
        let start = derived.texts.len();
        walk(
            block,
            0,
            sources,
            namespace,
            images,
            &mut derived,
            &mut pending,
        );
        derived.blocks.push(start..derived.texts.len());
    }
    derived
}

fn walk(
    block: &Block,
    depth: usize,
    sources: &HashSet<u64>,
    namespace: u64,
    images: &markdown::PreviewImages,
    out: &mut Derived,
    pending: &mut Option<Join>,
) {
    let mut push = |text: &str| {
        let join = pending.take().unwrap_or_default();
        out.texts.push((text.to_owned().into(), join));
    };
    match block {
        Block::Paragraph(text) | Block::Heading(_, text) => {
            out.texts
                .push((text.text.clone(), pending.take().unwrap_or_default()));
        }
        Block::Code { text, .. } => push(text.trim_end()),
        Block::Diagram {
            source,
            problem: Some(_),
            ..
        } => push(markdown::document::diagram_source(source)),
        Block::Diagram { source, hash, .. } if sources.contains(hash) => {
            push(markdown::document::diagram_source(source));
        }
        Block::Svg { source, hash, .. } if sources.contains(hash) => push(source.trim_end()),
        Block::Frontmatter(metadata) => {
            markdown::frontmatter::texts(metadata, sources, &mut out.texts, pending);
        }
        Block::List { start, items } => {
            for (index, item) in items.iter().enumerate() {
                *pending = Some(Join::item(
                    start.map(|first| first + index as u64),
                    index == 0,
                    depth,
                ));
                for child in item {
                    walk(child, depth + 1, sources, namespace, images, out, pending);
                }
            }
        }
        Block::Quote(children) => {
            for child in children {
                walk(child, depth, sources, namespace, images, out, pending);
            }
        }
        Block::Table {
            aligns, head, rows, ..
        } => {
            let start = out.texts.len();
            let columns = head.len();
            for (row, cells) in std::iter::once(head).chain(rows).enumerate() {
                // the renderer draws one cell per head column.
                for (column, cell) in cells.iter().take(columns).enumerate() {
                    let join = match (row, column) {
                        (0, 0) => pending.take().unwrap_or_default(),
                        (_, 0) => Join::LINE,
                        _ => Join::CELL,
                    };
                    let align = match aligns.get(column) {
                        Some(markdown::Align::Center) => ev_gui::TextAlign::Center,
                        Some(markdown::Align::Right) => ev_gui::TextAlign::Right,
                        _ => ev_gui::TextAlign::Left,
                    };
                    out.texts.push((cell.text.clone(), join.aligned(align)));
                }
            }
            out.tables.push((
                start..out.texts.len(),
                markdown::table::preview_key(namespace, start),
            ));
        }
        Block::Image { source, alt, .. } => {
            if let Some(text) = markdown::image::fallback(source, alt, images) {
                push(&text);
            } else {
                // keep nested text identities stable without consuming the next copy marker.
                out.texts.push((SharedString::default(), Join::BLOCK));
            }
        }
        Block::Rule | Block::Diagram { .. } | Block::Svg { .. } => {}
    }
}
