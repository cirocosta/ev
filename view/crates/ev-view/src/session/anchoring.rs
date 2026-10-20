//! Comments drawn at their anchors: the cards and the composer under an
//! anchor, the comment button of the hovered one, and the blocks of an
//! answer, the lines of a diff, and the steps of a plan as anchors.

use std::cell::Cell;
use std::rc::Rc;

use ev_protocol::{Entry, Item};
use gpui::{AnyElement, ElementId, Entity, IntoElement, ParentElement, Styled, div};

use super::drawing::column_width;
use super::reviewing::same_item;
use super::rows::DiffRow;
use super::{Key, SessionView};
use crate::comments::{self, Actions};
use crate::diff;
use crate::mark::{self, Mark};
use crate::markdown::column::{Lean, Shift};
use crate::markdown::{self, Block};
use crate::review::{Part, Placed, Spot, State};
use crate::theme;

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
        if let Some(c) = self.reviewing.composing.as_ref().filter(|c| c.spot == spot) {
            out.push(
                comments::Composer {
                    location: &c.location,
                    editor: &self.reviewing.comment_editor,
                    can_suggest: matches!(spot.part, Part::Line(_)),
                    view,
                }
                .render(),
            );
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
    ) -> gpui::Stateful<gpui::Div> {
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
    /// with a hatch.
    pub(super) fn answer_blocks(
        &self,
        ix: usize,
        key: Key,
        blocks: &Rc<Vec<Block>>,
        diagrams: &markdown::Diagrams,
        view: &Entity<Self>,
    ) -> AnyElement {
        let id = crate::cards::hashed("answer-selection", key);
        crate::selection::scope_as(id, |selection| {
            // the answer's diagrams share one scale, though drawn block by block.
            let diagrams = &diagrams
                .grouped(&[blocks.as_slice()])
                .selectable(selection.clone());
            let spot = |part| Spot {
                entry: key.entry,
                item: key.item,
                part,
            };
            let mut n = 0;
            let mut below = false;
            let mut anchor = |part: Part, body: AnyElement| {
                n += 1;
                let (anchor, cards) = self.block_anchor(ix * 64 + n, spot(part), body, view);
                below |= cards;
                anchor
            };
            let mut column = Vec::with_capacity(blocks.len());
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
                column.push((child, from..selection.len()));
            }
            // comment cards change heights as the reader writes them.
            let width = self.list_width.get().filter(|_| !below);
            let heights = width.map(|width| (heights_key(blocks, diagrams), column_width(width)));
            let keep = match self.reviewing.hovered.get() {
                Some(Spot {
                    entry,
                    item,
                    part: Part::Block(b, _),
                }) if (entry, item) == (key.entry, key.item) => Some(b),
                _ => None,
            };
            let lean = if self.at_tail.get() {
                Lean::Tail
            } else {
                Lean::Head
            };
            let shift = Shift {
                row: ix,
                pending: self.shift.clone(),
            };
            let estimates = Rc::clone(blocks);
            let mut out =
                markdown::column::Column::new("blocks".into(), heights, Some(selection), keep)
                    .guessed(
                        move |b, width| markdown::estimate(&estimates[b], width),
                        lean,
                        Some(shift),
                    );
            for (child, slots) in column {
                out.block(child, slots);
            }
            out.into_any_element()
        })
        .into_any_element()
    }

    fn block_anchor(
        &self,
        id: usize,
        spot: Spot,
        body: AnyElement,
        view: &Entity<Self>,
    ) -> (AnyElement, bool) {
        let placed = self.reviewing.placement.get(spot);
        let body = match placed.iter().find(|p| matches!(p.state, State::Draft(_))) {
            _ if placed.is_empty() => body,
            Some(_) => mark::underline(
                body,
                Mark::Light,
                gpui::Rgba {
                    a: 0.55,
                    ..theme::attention()
                },
            ),
            None => mark::underline(body, Mark::Strong, theme::faint()),
        };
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
    ) -> impl Fn(usize, gpui::Div) -> AnyElement + use<> {
        let view = view.clone();
        let placement = Rc::clone(&self.reviewing.placement);
        let composing = self.reviewing.composing.clone();
        let editor = self.reviewing.comment_editor.clone();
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
            let composer = composing.as_ref().filter(|c| c.spot == spot).map(|c| {
                comments::Composer {
                    location: &c.location,
                    editor: &editor,
                    can_suggest: false,
                    view: &view,
                }
                .render()
            });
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
        comments::review_prompt(ix, key, review, text, full, view)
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
/// draws again when it changes.
fn hover_handler(
    view: &Entity<SessionView>,
    hovered: &Rc<Cell<Option<Spot>>>,
    spot: Spot,
) -> comments::OnHover {
    let (view, hovered) = (view.clone(), Rc::clone(hovered));
    Box::new(move |on: &bool, _: &mut gpui::Window, cx: &mut gpui::App| {
        let was = hovered.get();
        if *on {
            hovered.set(Some(spot));
        } else if was == Some(spot) {
            hovered.set(None);
        }
        if hovered.get() != was {
            view.update(cx, |_, cx| cx.notify());
        }
    })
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

/// What the heights of an answer's blocks depend on at a width: the
/// blocks, and which diagrams show their source.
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
