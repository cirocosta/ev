//! Comments drawn at their anchors: the cards and the composer under an
//! anchor, the comment button of the hovered one, and the blocks of an
//! answer, the lines of a diff, and the steps of a plan as anchors.

use std::cell::Cell;
use std::rc::Rc;

use ev_gui::{AnyElement, ElementId, Entity, IntoElement, ParentElement, Styled, div};
use ev_protocol::{Entry, Item};

use super::drawing::column_width;
use super::reviewing::same_item;
use super::rows::DiffRow;
use super::{Key, SessionView};
use crate::comments::{self, Actions};
use crate::diff;
use crate::markdown::column::{Lean, Shift};
use crate::markdown::{self, Block};
use crate::review::{Part, Placed, Spot, State};

impl SessionView {
    /// The cards of the comments at `spot`, and the composer when it is
    /// there.
    pub(super) fn below(&self, ix: usize, spot: Spot, view: &Entity<Self>) -> Vec<AnyElement> {
        let mut out: Vec<AnyElement> = self
            .reviewing
            .placement
            .get(spot)
            .iter()
            .enumerate()
            .map(|(k, placed)| self.card(ix * 64 + k, placed, view))
            .collect();
        if self
            .reviewing
            .composing
            .as_ref()
            .is_some_and(|c| c.spot == spot)
        {
            out.push(comments::composing_marker());
        }
        out
    }

    /// A comment's card; a sent one links to the prompt that sent it.
    fn card(&self, id: usize, placed: &Placed, view: &Entity<Self>) -> AnyElement {
        let input = match &placed.state {
            State::Sent(id) => self.input_place(id).map(|(entry, item)| {
                let view = view.clone();
                let jump: comments::OnClick =
                    Box::new(move |_, _, cx| view.update(cx, |v, cx| v.reveal((entry, item), cx)));
                (jump, format!("sent in turn {}", self.turn_number(entry)))
            }),
            State::Draft(_) => None,
        };
        card(id, placed, view, input)
    }

    /// The prompt row of an input, by its id.
    fn input_place(&self, input: &str) -> Option<(usize, usize)> {
        self.transcript
            .entries
            .iter()
            .enumerate()
            .find_map(|(entry, e)| match e {
                Entry::Turn(turn) => turn
                    .items
                    .iter()
                    .position(|i| matches!(i, Item::User { input: id, .. } if id == input))
                    .map(|item| (entry, item)),
                Entry::Note(_) | Entry::Setup(_) => None,
            })
    }

    /// The button that opens a comment at `spot`, for the hovered anchor.
    fn shown_comment_button(
        id: ElementId,
        spot: Spot,
        view: &Entity<Self>,
    ) -> ev_gui::Stateful<ev_gui::Div> {
        let view = view.clone();
        comments::shown_button(
            id,
            Box::new(move |e, window, cx| {
                let extend = e.modifiers().shift;
                view.update(cx, |v, cx| v.compose(spot, extend, window, cx));
            }),
        )
    }

    /// `body` as an anchor at `spot`, with its comments under it.
    pub(super) fn anchored(
        &self,
        ix: usize,
        spot: Spot,
        body: AnyElement,
        view: &Entity<Self>,
    ) -> AnyElement {
        let id = crate::cards::hashed("comment-at", spot);
        let anchor = anchor_at(view, &self.reviewing.hovered, id, spot, body, 24.);
        with_below(anchor, self.below(ix, spot, view))
    }

    /// An answer drawn block by block, each an anchor: a paragraph, a
    /// code block, or an item of a list. Commented blocks are underlined
    /// with a hatch. Without comments, a block is built only when a frame
    /// lays it out, once its texts are known.
    pub(super) fn answer_blocks(
        &self,
        ix: usize,
        key: Key,
        blocks: &Rc<Vec<Block>>,
        diagrams: &markdown::Diagrams,
        view: &Entity<Self>,
    ) -> AnyElement {
        let id = crate::cards::hashed("answer-selection", key);
        crate::selection::scope_as_search(
            id,
            self.search_decoration(key, super::search::Kind::Assistant),
            |selection| {
                // the answer's diagrams share one scale, though drawn block by block.
                let diagrams = diagrams
                    .grouped(&[blocks.as_slice()])
                    .selectable(selection.clone());
                // comment cards change heights as the reader writes them.
                let commented = self.answer_commented(key);
                let width = self.list_width.get().filter(|_| !commented);
                let stamp = heights_key(blocks, &diagrams);
                let heights = width.map(|width| (stamp, column_width(width)));
                let reading = self.answer_reading_anchor(key, blocks.len(), commented);
                let keep = self
                    .active_search_block(key)
                    .or(self.hovered_answer_block(key))
                    .or(reading.map(|anchor| anchor.block));
                let lean = Lean::Head;
                let shift = Shift {
                    row: ix,
                    pending: self.shift.clone(),
                };
                let estimates = Rc::clone(blocks);
                let mut out = markdown::column::Column::new(
                    "blocks".into(),
                    heights,
                    Some(selection.clone()),
                    keep,
                )
                .container_width(self.list_width.get())
                .guessed(
                    move |b, width| markdown::estimate(&estimates[b], width),
                    lean,
                    reading.is_none().then_some(shift),
                );
                if commented {
                    self.commented_blocks(ix, key, blocks, &diagrams, &selection, view, &mut out);
                    return out.into_any_element();
                }
                let plain = PlainBlocks {
                    blocks: Rc::clone(blocks),
                    diagrams,
                    view: view.clone(),
                    hovered: Rc::clone(&self.reviewing.hovered),
                    ix,
                    key,
                };
                // a column laid out whole builds every block anyway, and one of
                // a few blocks lays most of them out.
                let lazy = heights.is_some() && blocks.len() >= LAZY_BLOCKS;
                let split_sources = selection.searching() && has_diagram(blocks);
                let known = lazy
                    .then(|| self.answer_texts(key, stamp, blocks.len(), split_sources))
                    .flatten();
                // with none known yet, every block builds now, and tells its own.
                let mut learned =
                    (lazy && known.is_none()).then(|| Vec::with_capacity(blocks.len()));
                let mut shared: Option<markdown::column::Build> = None;
                let mut n = 0;
                for (b, block) in blocks.iter().enumerate() {
                    let first = n;
                    n += anchors(block);
                    let from = selection.len();
                    // a join left waiting crosses blocks: those build now.
                    let joined = selection.joining();
                    match known.as_ref().and_then(|k| k.blocks[b].clone()) {
                        Some(range)
                            if !joined && reading.is_none_or(|anchor| anchor.block != b) =>
                        {
                            let known = known.as_ref().expect("known texts");
                            selection.reserve_all(&known.texts[range]);
                            let build = shared.get_or_insert_with(|| {
                                let plain = plain.clone();
                                Rc::new(move |b| plain.block(b, plain.first(b)))
                            });
                            out.later(build, from..selection.len());
                        }
                        _ => {
                            let child = plain.block(b, first);
                            let child = if reading.is_some_and(|anchor| anchor.block == b) {
                                super::reading::preserve(child, self.stream_anchor.clone())
                            } else {
                                child
                            };
                            let to = selection.len();
                            if let Some(learned) = &mut learned {
                                learned.push((!joined && !selection.joining()).then_some(from..to));
                            }
                            out.block(child, from..to);
                        }
                    }
                }
                if let Some(learned) = learned {
                    self.cache_answer_texts(key, stamp, split_sources, &selection, learned);
                }
                out.into_any_element()
            },
        )
        .clip_height(
            (!self.folds.text_full(key)).then(|| ev_gui::px(crate::cards::disclosure::CAP)),
        )
        .into_any_element()
    }

    fn hovered_answer_block(&self, key: Key) -> Option<usize> {
        match self.reviewing.hovered.get() {
            Some(Spot {
                entry,
                item,
                part: Part::Block(b, _),
            }) if (entry, item) == (key.entry, key.item) => Some(b),
            _ => None,
        }
    }

    /// Whether comments, or the composer, sit at blocks of the answer at
    /// `key`.
    fn answer_commented(&self, key: Key) -> bool {
        let here = |spot: &Spot| {
            (spot.entry, spot.item) == (key.entry, key.item) && matches!(spot.part, Part::Block(..))
        };
        self.reviewing.placement.at.keys().any(here)
            || self
                .reviewing
                .composing
                .as_ref()
                .is_some_and(|c| here(&c.spot))
    }

    fn cache_answer_texts(
        &self,
        key: Key,
        stamp: u64,
        split_sources: bool,
        selection: &crate::selection::Selection,
        blocks: Vec<Option<std::ops::Range<usize>>>,
    ) {
        let texts = AnswerTexts {
            split_sources,
            texts: selection.texts(0..selection.len()),
            blocks,
        };
        self.answer_texts
            .borrow_mut()
            .insert(key, (stamp, Rc::new(texts)));
    }

    /// The texts the blocks of the answer at `key` reserved when all
    /// were last built, while `stamp` says they still hold.
    fn answer_texts(
        &self,
        key: Key,
        stamp: u64,
        count: usize,
        split_sources: bool,
    ) -> Option<Rc<AnswerTexts>> {
        self.answer_texts
            .borrow()
            .get(&key)
            .filter(|(at, texts)| {
                *at == stamp && texts.blocks.len() == count && texts.split_sources == split_sources
            })
            .map(|(_, texts)| Rc::clone(texts))
    }

    /// The blocks of an answer with comments, each an anchor with its
    /// cards under it, all built at once.
    #[allow(clippy::too_many_arguments)]
    fn commented_blocks(
        &self,
        ix: usize,
        key: Key,
        blocks: &[Block],
        diagrams: &markdown::Diagrams,
        selection: &crate::selection::Selection,
        view: &Entity<Self>,
        out: &mut markdown::column::Column,
    ) {
        let spot = |part| Spot {
            entry: key.entry,
            item: key.item,
            part,
        };
        let mut n = 0;
        let mut anchor = |part: Part, body: AnyElement| {
            n += 1;
            self.block_anchor(ix * 64 + n, spot(part), body, view).0
        };
        for (b, block) in blocks.iter().enumerate() {
            let from = selection.len();
            let child = match block {
                Block::List { start, items } => div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .children(items.iter().enumerate().map(|(i, item)| {
                        let body = markdown::render_item(*start, i, item, diagrams);
                        anchor(Part::Block(b, Some(i)), body.into_any_element())
                    }))
                    .into_any_element(),
                _ => anchor(
                    Part::Block(b, None),
                    markdown::render_block(block, diagrams),
                ),
            };
            out.block(child, from..selection.len());
        }
    }

    fn block_anchor(
        &self,
        id: usize,
        spot: Spot,
        body: AnyElement,
        view: &Entity<Self>,
    ) -> (AnyElement, bool) {
        let element = ElementId::NamedInteger("comment-block".into(), id as u64);
        let anchor = anchor_at(view, &self.reviewing.hovered, element, spot, body, 24.);
        let below = self.below(id, spot, view);
        let cards = !below.is_empty();
        (with_below(anchor, below), cards)
    }

    /// What a diff line row adds: its comment button, whether it is in a
    /// commented range or the composer's, and the cards under it.
    pub(super) fn line_extra(
        &self,
        ix: usize,
        row: DiffRow,
        line: usize,
        view: &Entity<Self>,
    ) -> diff::Extra {
        let spot = Spot {
            entry: row.entry,
            item: row.item,
            part: Part::Line(line),
        };
        let composing = self.reviewing.composing.as_ref().is_some_and(|c| {
            same_item(c.spot, spot)
                && matches!(c.spot.part, Part::Line(end) if (c.from.unwrap_or(end)..=end).contains(&line))
        });
        let hovered = &self.reviewing.hovered;
        diff::Extra {
            button: (hovered.get() == Some(spot)).then(|| {
                let id = ElementId::NamedInteger("comment-line".into(), ix as u64);
                Self::shown_comment_button(id, spot, view)
            }),
            selected: composing || self.reviewing.placement.in_range(row.entry, row.item, line),
            below: self.below(ix, spot, view),
            on_hover: Some(hover_handler(view, hovered, spot)),
        }
    }

    /// Plan steps as anchors, with their comments under them.
    pub(super) fn plan_steps(
        &self,
        ix: usize,
        key: Key,
        view: &Entity<Self>,
    ) -> impl Fn(usize, ev_gui::Div) -> AnyElement + use<> {
        let view = view.clone();
        let placement = Rc::clone(&self.reviewing.placement);
        let composing = self.reviewing.composing.clone();
        let hovered = Rc::clone(&self.reviewing.hovered);
        move |step, body| {
            let spot = Spot {
                entry: key.entry,
                item: key.item,
                part: Part::Step(step),
            };
            let id = ElementId::NamedInteger("comment-step".into(), (ix * 64 + step) as u64);
            let anchor = anchor_at(&view, &hovered, id, spot, body.into_any_element(), 34.);
            let cards = placement
                .get(spot)
                .iter()
                .enumerate()
                .map(|(k, placed)| card(ix * 64 + 32 + k + step, placed, &view, None));
            let composer = composing
                .as_ref()
                .filter(|c| c.spot == spot)
                .map(|_| comments::composing_marker());
            with_below(anchor, cards.chain(composer).collect())
        }
    }

    /// A review input's prompt: what it is and its summary, with the text
    /// the model read on request.
    pub(super) fn review_prompt(
        &self,
        ix: usize,
        key: Key,
        review: &ev_protocol::Review,
        text: &str,
        view: &Entity<Self>,
    ) -> AnyElement {
        let full = self.folds.full.contains(&key);
        self.with_fork(
            ix,
            key,
            comments::review_prompt(
                ix,
                key,
                review,
                text,
                full,
                view,
                self.search_decoration(key, super::search::Kind::Review),
            ),
            view,
        )
    }
}

/// A comment's card, with `input` linking to the prompt that sent it.
fn card(
    id: usize,
    placed: &Placed,
    view: &Entity<SessionView>,
    input: Option<(comments::OnClick, String)>,
) -> AnyElement {
    let index = match placed.state {
        State::Draft(i) => i,
        State::Sent(_) => usize::MAX,
    };
    let (edit_view, delete_view) = (view.clone(), view.clone());
    comments::card(
        id,
        placed,
        Actions {
            edit: Box::new(move |_, window, cx| {
                edit_view.update(cx, |v, cx| v.edit_comment(index, window, cx));
            }),
            delete: Box::new(move |_, _, cx| {
                delete_view.update(cx, |v, cx| v.delete_comment(index, cx));
            }),
            input,
        },
    )
}

/// `body` as an anchor at `spot`, with a comment button while `hovered`
/// holds it.
fn anchor_at(
    view: &Entity<SessionView>,
    hovered: &Rc<Cell<Option<Spot>>>,
    id: ElementId,
    spot: Spot,
    body: AnyElement,
    inset: f32,
) -> comments::Anchor {
    let button = (hovered.get() == Some(spot)).then(move || {
        let id = ElementId::NamedChild(Box::new(id), "comment".into());
        SessionView::shown_comment_button(id, spot, view)
    });
    comments::anchor(body, button, inset, hover_handler(view, hovered, spot))
}

/// Keeps `hovered` on `spot` while the pointer is over its anchor, and
/// draws the transcript again when it changes: only its rows read it.
fn hover_handler(
    view: &Entity<SessionView>,
    hovered: &Rc<Cell<Option<Spot>>>,
    spot: Spot,
) -> comments::OnHover {
    let (view, hovered) = (view.clone(), Rc::clone(hovered));
    Box::new(
        move |on: &bool, _: &mut ev_gui::Window, cx: &mut ev_gui::App| {
            let was = hovered.get();
            if *on {
                hovered.set(Some(spot));
            } else if was == Some(spot) {
                hovered.set(None);
            }
            if hovered.get() != was {
                view.update(cx, |view, cx| view.panes.redraw_transcript(cx));
            }
        },
    )
}

/// An anchor with the cards under it; the anchor alone when it has none.
fn with_below(anchor: comments::Anchor, below: Vec<AnyElement>) -> AnyElement {
    if below.is_empty() {
        return anchor.into_any_element();
    }
    div()
        .flex()
        .flex_col()
        .child(anchor)
        .children(below)
        .into_any_element()
}

/// The texts the blocks of an answer reserve in its selection, and how
/// each joins the copy, learned when every block was built.
pub(super) struct AnswerTexts {
    split_sources: bool,
    texts: crate::selection::Texts,
    /// Each block's range of `texts`; `None` for a block that leaves a
    /// join waiting for the next, or takes one, so it is always built.
    blocks: Vec<Option<std::ops::Range<usize>>>,
}

/// The fewest blocks of an answer that a frame builds only as it lays
/// them out: below that, a column lays most of its blocks out anyway.
const LAZY_BLOCKS: usize = 32;

/// What building a block of an answer without comments takes, kept for
/// blocks a frame builds only when it lays them out.
#[derive(Clone)]
struct PlainBlocks {
    blocks: Rc<Vec<Block>>,
    diagrams: markdown::Diagrams,
    view: Entity<SessionView>,
    hovered: Rc<Cell<Option<Spot>>>,
    ix: usize,
    key: Key,
}

impl PlainBlocks {
    /// How many anchors the blocks before block `b` hold.
    fn first(&self, b: usize) -> usize {
        self.blocks[..b].iter().map(anchors).sum()
    }

    /// Block `b` as an anchor, or a list of anchors, one per item, the
    /// first of them anchor `first + 1`.
    fn block(&self, b: usize, first: usize) -> AnyElement {
        #[cfg(test)]
        BUILT.set(BUILT.get() + 1);
        let anchor = |n: usize, part: Part, body: AnyElement| {
            let id = ElementId::NamedInteger("comment-block".into(), (self.ix * 64 + n) as u64);
            let spot = Spot {
                entry: self.key.entry,
                item: self.key.item,
                part,
            };
            anchor_at(&self.view, &self.hovered, id, spot, body, 24.).into_any_element()
        };
        match &self.blocks[b] {
            Block::List { start, items } => div()
                .flex()
                .flex_col()
                .gap_1p5()
                .children(items.iter().enumerate().map(|(i, item)| {
                    let body = markdown::render_item(*start, i, item, &self.diagrams);
                    anchor(
                        first + i + 1,
                        Part::Block(b, Some(i)),
                        body.into_any_element(),
                    )
                }))
                .into_any_element(),
            block => anchor(
                first + 1,
                Part::Block(b, None),
                markdown::render_block(block, &self.diagrams),
            ),
        }
    }
}

/// How many anchors a block holds: one per item of a list, else one.
fn anchors(block: &Block) -> usize {
    match block {
        Block::List { items, .. } => items.len(),
        _ => 1,
    }
}

/// What the heights of an answer's blocks depend on at a width: the
/// blocks, and which diagrams show their source.
// only diagram sources change reservation topology between ordinary copy and search.
fn has_diagram(blocks: &[Block]) -> bool {
    blocks.iter().any(|block| match block {
        Block::Diagram { .. } | Block::Svg { .. } => true,
        Block::List { items, .. } => items.iter().any(|item| has_diagram(item)),
        Block::Quote(blocks) => has_diagram(blocks),
        _ => false,
    })
}

fn heights_key(blocks: &Rc<Vec<Block>>, diagrams: &markdown::Diagrams) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    Rc::as_ptr(blocks).hash(&mut hasher);
    blocks.len().hash(&mut hasher);
    let mut sources: Vec<u64> = diagrams.sources.iter().copied().collect();
    sources.sort_unstable();
    sources.hash(&mut hasher);
    diagrams.refs.as_ref().map(Rc::as_ptr).hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
thread_local! {
    /// Blocks of answers without comments built so far.
    static BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use ev_gui::{TestAppContext, VisualTestContext, px};

    use super::{BUILT, Key, SessionView};

    /// An answer of `blocks` paragraphs, short lists and tables, each
    /// with words of its own.
    fn answer(blocks: usize) -> String {
        (0..blocks)
            .map(|b| match b % 6 {
                2 => format!("- item {b} `a`\n- item {b} **b**"),
                4 => format!("| head {b} | more |\n|---|---|\n| cell {b} | `x` |"),
                _ => format!(
                    "Paragraph {b} {}",
                    "words to wrap the line ".repeat(1 + b % 9)
                ),
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    fn session<'a>(
        cx: &'a mut TestAppContext,
        answer: &str,
    ) -> (ev_gui::Entity<SessionView>, &'a mut VisualTestContext) {
        let batch: Vec<_> = crate::session::batch(super::super::fixture::answer_session(1, answer));
        let (view, cx) = cx.add_window_view(move |_, cx| {
            let mut view = crate::session::test_view("test", "test", cx);
            view.apply(batch, cx);
            let turns = view.turn_entries();
            view.folds.open.extend(turns);
            view.relayout(true);
            view
        });
        cx.simulate_resize(ev_gui::size(px(900.), px(600.)));
        (view, cx)
    }

    /// Draws the transcript again, as a frame a column asks for does.
    fn redraw(view: &ev_gui::Entity<SessionView>, cx: &mut VisualTestContext) {
        view.update(cx, |view, cx| view.panes.redraw_transcript(cx));
        cx.update(|window, cx| window.draw(cx).clear());
    }

    /// The texts of the answer's selection when last drawn.
    fn texts(key: Key) -> Vec<(String, crate::selection::Join)> {
        let id = crate::cards::hashed("answer-selection", key);
        crate::selection::drawn(&id)
            .expect("the answer drew")
            .iter()
            .map(|(text, join)| (text.to_string(), *join))
            .collect()
    }

    /// A comment parses when placed: frames and relayouts keep the placement.
    #[ev_gui::test]
    fn frames_and_relayouts_keep_parsed_comments(cx: &mut TestAppContext) {
        let (view, cx) = session(cx, &answer(1));
        let placement = view.update(cx, |view, _| {
            view.reviewing.drafts = crate::review::Drafts::load_from(None);
            view.toggle_draft("prompt:t0:0");
            view.relayout(false);
            assert_eq!(view.reviewing.placement.at.len(), 1);
            view.reviewing.placement.clone()
        });
        for _ in 0..2 {
            redraw(&view, cx);
            view.update(cx, |view, _| view.relayout(false));
        }
        view.read_with(cx, |view, _| {
            assert!(std::rc::Rc::ptr_eq(&view.reviewing.placement, &placement));
        });
    }

    /// Crossing an anchor draws the transcript again, and neither the bar
    /// nor the inspector, which do not show the comment button.
    #[ev_gui::test]
    fn hovering_an_anchor_leaves_the_chrome_as_drawn(cx: &mut TestAppContext) {
        let (view, cx) = session(cx, &answer(1));
        cx.run_until_parked();
        let (chrome, bounds) = view.read_with(cx, |view, cx| {
            let answer = super::super::rows::Row::Item(0, 1);
            let row = view.rows.iter().position(|row| row.0 == answer).unwrap();
            let bounds = view.list.bounds_for_item(row).unwrap();
            (view.panes.chrome_renders(cx), bounds)
        });
        cx.simulate_mouse_move(bounds.center(), None, ev_gui::Modifiers::default());
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert!(view.reviewing.hovered.get().is_some());
            assert_eq!(view.panes.chrome_renders(cx), chrome);
        });
    }

    /// Blocks that a frame does not lay out are not built, yet the
    /// answer's selection holds every text in reading order, joined as
    /// when every block was built.
    #[ev_gui::test]
    fn blocks_built_later_keep_every_text(cx: &mut TestAppContext) {
        let (view, cx) = session(cx, &answer(300));
        let key = Key {
            call: None,
            entry: 0,
            item: 1,
        };
        cx.update(|window, cx| window.draw(cx).clear());
        let all = texts(key);
        assert!(all.len() > 300, "texts: {}", all.len());
        assert!(all.iter().any(|(t, _)| t == "cell 4"), "table cells");
        let mut frames = 0;
        while crate::markdown::column::asked() {
            BUILT.set(0);
            redraw(&view, cx);
            assert_eq!(texts(key), all, "frame {frames}");
            assert!(
                BUILT.get() < 60,
                "frame {frames} built {} blocks",
                BUILT.get()
            );
            frames += 1;
            assert!(frames < 100, "the column settles");
        }
        for step in 0..6 {
            BUILT.set(0);
            view.update(cx, |view, cx| {
                view.list.scroll_by(px(-1500.));
                view.panes.redraw_transcript(cx);
            });
            cx.update(|window, cx| window.draw(cx).clear());
            assert_eq!(texts(key), all, "scroll {step}");
            assert!(
                BUILT.get() < 30,
                "scroll {step} built {} blocks",
                BUILT.get()
            );
        }
    }
}
