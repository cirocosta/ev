//! How review comments look: the button that opens one at an anchor, the
//! main composer for writing one, and the cards of draft and sent
//! comments.

use std::rc::Rc;

use ev_gui::{
    AnyElement, App, Bounds, ClickEvent, DispatchPhase, Div, Element, ElementId, Entity,
    FontWeight, GlobalElementId, Hitbox, HitboxBehavior, InteractiveElement, IntoElement, LayoutId,
    MouseMoveEvent, ParentElement, Pixels, Position, Stateful, StatefulInteractiveElement, Style,
    Styled, Window, div, prelude::FluentBuilder, px,
};
use ev_protocol::Comment;

use crate::cards::{clickable, link_button};
use crate::editor::Editor;
use crate::icons::{self, Icon};
use crate::markdown;
use crate::review::{Placed, State};
use crate::session::SessionView;
use crate::theme;

/// The group of an anchor, so that hovering it shows its button without
/// drawing anything else again.
pub const GROUP: &str = "anchor";

pub type OnClick = Box<dyn Fn(&ClickEvent, &mut ev_gui::Window, &mut ev_gui::App) + 'static>;

/// The button that opens a comment at an anchor; it shows while the
/// anchor's group is hovered.
pub fn button(id: ElementId, on_click: OnClick) -> Stateful<Div> {
    shown_button(id, on_click)
        .invisible()
        .group_hover(GROUP, ev_gui::Styled::visible)
}

/// The button that opens a comment, shown: a faint outline icon that
/// takes the accent only while pointed at or pressed.
pub fn shown_button(id: ElementId, on_click: OnClick) -> Stateful<Div> {
    let group = ElementId::NamedChild(Box::new(id.clone()), "icon".into());
    let group = ev_gui::SharedString::from(format!("{group}"));
    clickable(id)
        .group(group.clone())
        .size(px(20.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .hover(|b| b.bg(theme::hover()))
        .active(|b| b.bg(theme::selected()))
        .on_click(on_click)
        .child(
            icons::icon(Icon::MessageSquarePlus, 14., theme::faint())
                .group_hover(group, |s| s.text_color(theme::attention())),
        )
}

type Hover = dyn Fn(&bool, &mut Window, &mut App);
pub type OnHover = Box<Hover>;

/// `body` as an anchor, `inset` pixels right of the margin that holds
/// its comment `button`. Only the hovered anchor gets a button, so the
/// rows in view build no hidden ones; `on_hover` says which it is.
pub fn anchor(
    body: impl IntoElement,
    button: Option<Stateful<Div>>,
    inset: f32,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> Anchor {
    // the anchor reaches into the margin, so the button stays shown while
    // the pointer goes to it.
    Anchor {
        body: body.into_any_element(),
        button: button.map(|b| {
            div()
                .absolute()
                .top(px(2.))
                .left_0()
                .child(b)
                .into_any_element()
        }),
        inset: px(inset),
        on_hover: Rc::new(on_hover),
    }
}

/// A block that a comment can anchor to: the body, reaching `inset`
/// into the margin on its left, and the button over that margin. It is
/// one element rather than a div, as every block of an answer is one,
/// and without a button it lays out as its body alone.
pub struct Anchor {
    body: AnyElement,
    button: Option<AnyElement>,
    inset: Pixels,
    on_hover: Rc<Hover>,
}

impl IntoElement for Anchor {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Anchor {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let body = self.body.request_layout(window, cx);
        let Some(button) = &mut self.button else {
            // the margin only widens the hitbox, which prepaint does.
            return (body, ());
        };
        let mut style = Style {
            position: Position::Relative,
            ..Style::default()
        };
        style.margin.left = (-self.inset).into();
        style.padding.left = self.inset.into();
        let children = [body, button.request_layout(window, cx)];
        (window.request_layout(style, children, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        let bounds = match self.button {
            Some(_) => bounds,
            None => Bounds::from_corners(
                bounds.origin - ev_gui::point(self.inset, px(0.)),
                bounds.bottom_right(),
            ),
        };
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.body.prepaint(window, cx);
        if let Some(button) = &mut self.button {
            button.prepaint(window, cx);
        }
        hitbox
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        // hover handlers act on the state they find, so telling them on
        // every move is the same as telling them on each change.
        let (hitbox, on_hover) = (hitbox.clone(), self.on_hover.clone());
        window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble {
                let hovered = !cx.has_active_drag() && hitbox.is_hovered(window);
                on_hover(&hovered, window, cx);
            }
        });
        self.body.paint(window, cx);
        if let Some(button) = &mut self.button {
            button.paint(window, cx);
        }
    }
}

/// A card's label, set like small caps: mono, upper case, faint, such
/// as `COMMENT · DRAFT`.
fn label(text: &str) -> Div {
    div()
        .font_family(theme::MONO)
        .text_size(px(10.5))
        .text_color(theme::faint())
        .truncate()
        .child(text.to_uppercase())
}

/// A quiet text action of a card, such as Edit; the link color comes
/// only on hover.
fn action(
    id: ElementId,
    text: impl Into<ev_gui::SharedString>,
    on_click: OnClick,
) -> Stateful<Div> {
    clickable(id)
        .px_1p5()
        .py_0p5()
        .rounded(px(5.))
        .text_xs()
        .text_color(theme::faint())
        .hover(|b| b.bg(theme::hover()).text_color(theme::text()))
        .on_click(on_click)
        .child(text.into())
}

/// The calm card of a comment: a hairline, the raised fill, and room.
fn frame() -> Div {
    div()
        .my_1p5()
        .px(px(14.))
        .pt(px(10.))
        .pb(px(12.))
        .flex()
        .flex_col()
        .gap(px(6.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme::border())
        .bg(theme::raised())
        .font_family(theme::SANS)
}

/// The text a reader suggests in place of diff lines, as added lines.
fn suggestion(text: &str) -> Div {
    let lines: Vec<String> = text.lines().map(|l| format!("+ {l}")).collect();
    div()
        .px_2()
        .py_1()
        .rounded(px(6.))
        .bg(theme::fade(theme::added(), 0.09))
        .font_family(theme::MONO)
        .text_xs()
        .text_color(theme::code())
        .child(lines.join("\n"))
}

/// What a card can do: edit or delete a draft, or show the input a sent
/// comment went with.
pub struct Actions {
    pub edit: OnClick,
    pub delete: OnClick,
    /// Jumps to the review input, and the turn it is in.
    pub input: Option<(OnClick, String)>,
}

/// A comment's card: what it is, its text, and what to do with it.
pub fn card(id: usize, placed: &Placed, actions: Actions) -> AnyElement {
    let c = &placed.comment;
    let sent = matches!(placed.state, State::Sent(_));
    let what = if c.suggestion.is_empty() {
        "Comment"
    } else {
        "Suggested edit"
    };
    let state = if sent { "sent" } else { "draft" };
    let id = |name: &'static str| ElementId::NamedInteger(name.into(), id as u64);
    let mut head = div()
        .flex()
        .items_center()
        .gap_1()
        .child(label(&format!("{what} · {state}")))
        .child(div().flex_1());
    head = match (sent, actions.input) {
        (true, Some((jump, turn))) => head.child(action(id("comment-input"), turn, jump)),
        (true, None) => head,
        (false, _) => head
            .child(action(id("comment-edit"), "Edit", actions.edit))
            .child(action(id("comment-delete"), "Delete", actions.delete)),
    };
    let mut card = frame().id(id("comment-card")).child(head);
    if !c.comment.trim().is_empty() {
        card = card.child(
            div()
                .text_size(px(theme::SMALL))
                .line_height(ev_gui::relative(1.5))
                .text_color(if sent { theme::muted() } else { theme::text() })
                .child(markdown::render(
                    &placed.blocks,
                    &markdown::Diagrams::default(),
                )),
        );
    }
    if !c.suggestion.is_empty() {
        card = card.child(suggestion(&c.suggestion));
    }
    card.into_any_element()
}

/// The source stays marked while its comment is written in the main composer.
pub fn composing_marker() -> AnyElement {
    div()
        .debug_selector(|| "comment-source-marker".into())
        .py_1()
        .text_xs()
        .text_color(theme::link())
        .child("Commenting in composer")
        .into_any_element()
}

/// A local review draft in the same input shell as an answer or message.
pub struct Composer<'a> {
    pub location: &'a str,
    pub editor: &'a Entity<Editor>,
    pub can_suggest: bool,
    pub editing: bool,
    pub message_saved: bool,
    pub notice: Option<&'a str>,
    pub height: f32,
    pub view: &'a Entity<SessionView>,
}

impl Composer<'_> {
    pub fn render(self, window: &Window, cx: &App) -> AnyElement {
        use crate::composer::{Mode, center, input_row};
        use ev_gui::Focusable as _;

        let cancel = self.view.clone();
        let focused = self.editor.read(cx).focus_handle(cx).is_focused(window);
        let shell = Mode::Comment
            .shell(focused)
            .debug_selector(|| "comment-composer".into())
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::link())
                            .child(if self.editing {
                                "Editing a comment"
                            } else {
                                "Adding a comment"
                            }),
                    )
                    .child(
                        clickable("comment-cancel")
                            .debug_selector(|| "comment-cancel".into())
                            .text_xs()
                            .text_color(theme::muted())
                            .hover(|button| button.text_color(theme::text()))
                            .on_click(move |_, _, cx| {
                                cancel.update(cx, SessionView::cancel_comment);
                            })
                            .child("Cancel"),
                    ),
            )
            .child(
                div()
                    .id("comment-location")
                    .mt_2()
                    .max_h(px((self.height * 0.12).clamp(24., 66.)))
                    .overflow_y_scroll()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child(self.location.to_owned()),
            )
            .child(
                div()
                    .id("comment-field")
                    .debug_selector(|| "comment-field".into())
                    .mt_3()
                    .pt_3()
                    .border_t_1()
                    .border_color(theme::border())
                    .child(input_row(
                        self.editor,
                        Mode::Comment,
                        (self.height * 0.18).clamp(44., 160.),
                        cx,
                    )),
            )
            .children(self.notice.map(|notice| {
                div()
                    .debug_selector(|| "comment-notice".into())
                    .mt_2()
                    .text_sm()
                    .text_color(theme::link())
                    .child(notice.to_owned())
            }))
            .child(self.actions(cx));
        let send = crate::shortcuts::hints::key("composer.send", cx).map_or_else(
            || "Click Add comment".to_string(),
            |key| format!("{key} to add"),
        );
        let hint = crate::shortcuts::hints::key("composer.interrupt", cx)
            .map_or(send.clone(), |key| format!("{send} · {key} to cancel"));
        center(
            div()
                .w_full()
                .max_w(px(theme::READING_MEASURE))
                .flex()
                .flex_col()
                .child(shell)
                .child(
                    div()
                        .mt_2()
                        .flex()
                        .flex_wrap()
                        .justify_between()
                        .gap_2()
                        .text_xs()
                        .text_color(theme::muted())
                        .child(if self.message_saved {
                            "Message draft preserved"
                        } else {
                            "Comment mode"
                        })
                        .child(hint),
                ),
        )
    }

    fn actions(&self, cx: &App) -> Div {
        let add = self.view.clone();
        let empty = self.editor.read(cx).text().trim().is_empty();
        let suggest = self.can_suggest.then(|| {
            let view = self.view.clone();
            action(
                "comment-suggest".into(),
                "Suggest edit",
                Box::new(move |_, window, cx| {
                    view.update(cx, |view, cx| view.suggest_edit(window, cx));
                }),
            )
        });
        div()
            .debug_selector(|| "comment-actions".into())
            .mt_3()
            .flex()
            .flex_wrap()
            .gap_2()
            .items_center()
            .justify_end()
            .children(suggest)
            .child(
                clickable("comment-add")
                    .debug_selector(|| "comment-add".into())
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .bg(theme::link())
                    .text_color(theme::raised())
                    .when(empty, |button| button.opacity(0.45).cursor_default())
                    .when(!empty, |button| {
                        button.on_click(move |_, _, cx| {
                            add.update(cx, SessionView::add_comment);
                        })
                    })
                    .child(if self.editing {
                        "Save comment"
                    } else {
                        "Add comment"
                    }),
            )
    }
}

/// The prompt of a review input: what it is, its summary, and on request
/// the text the model read.
pub fn review_prompt(
    row: usize,
    key: crate::session::Key,
    review: &ev_protocol::Review,
    text: &str,
    full: bool,
    view: &Entity<SessionView>,
    search: Option<crate::selection::Search>,
) -> AnyElement {
    let view = view.clone();
    let toggle = link_button(ElementId::NamedInteger("review-text".into(), row as u64))
        .mx(px(-4.))
        .text_xs()
        .on_click(move |_, _, cx| view.update(cx, |v, cx| v.toggle_full(key, cx)))
        .child(if full {
            "Hide the text sent"
        } else {
            "Show the text sent"
        });
    let summary = review.summary.trim();
    div()
        .max_w(ev_gui::relative(0.9))
        .px(px(10.))
        .py(px(6.))
        .flex()
        .flex_col()
        .gap_1()
        .rounded(px(8.))
        .bg(theme::bubble())
        .text_size(px(theme::SMALL))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(icons::icon(Icon::MessageSquarePlus, 13., theme::muted()))
                .child(div().font_weight(FontWeight::MEDIUM).child(format!(
                    "Review: {}",
                    crate::review::count(review.comments.len())
                ))),
        )
        .when(!summary.is_empty(), |b| b.child(summary.to_string()))
        .when(full, |b| {
            b.child(
                div()
                    .font_family(theme::MONO)
                    .text_xs()
                    .text_color(theme::muted())
                    .child(match search {
                        Some(search) => {
                            let text: ev_gui::SharedString = text.trim().to_string().into();
                            crate::selection::scope_as_search(
                                crate::cards::hashed("search-review", key),
                                Some(search),
                                |selection| {
                                    selection.text(
                                        ev_gui::StyledText::new(text.clone()),
                                        text,
                                        crate::selection::Join::BLOCK,
                                    )
                                },
                            )
                            .into_any_element()
                        }
                        None => text.trim().to_string().into_any_element(),
                    }),
            )
        })
        .child(div().flex().child(toggle))
        .into_any_element()
}

/// The comment and suggestion of what a reader wrote: a fenced
/// `suggestion` block is the suggested text, the rest the comment.
pub fn split_suggestion(text: &str) -> (String, String) {
    let Some(start) = text.find("```suggestion") else {
        return (text.trim().to_string(), String::new());
    };
    let body_start = text[start..]
        .find('\n')
        .map_or(text.len(), |n| start + n + 1);
    let end = text[body_start..]
        .find("```")
        .map_or(text.len(), |n| body_start + n);
    let suggested = text[body_start..end]
        .trim_end_matches(['\r', '\n'])
        .to_string();
    let after = text.get(end + 3..).unwrap_or_default();
    let comment = format!("{}\n{}", text[..start].trim_end(), after.trim_start())
        .trim()
        .to_string();
    (comment, suggested)
}

/// A comment as a reader wrote it, for the composer to edit again.
pub fn joined(c: &Comment) -> String {
    if c.suggestion.is_empty() {
        return c.comment.clone();
    }
    format!("{}\n```suggestion\n{}\n```", c.comment, c.suggestion)
        .trim_start()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_suggestion_block_splits_from_the_comment() {
        assert_eq!(split_suggestion("plain"), ("plain".into(), String::new()));
        let (comment, suggested) =
            split_suggestion("Use a guard.\n```suggestion\nif x {\n  y\n}\n```\nthanks");
        assert_eq!(
            (comment.as_str(), suggested.as_str()),
            ("Use a guard.\nthanks", "if x {\n  y\n}")
        );
        let c = Comment {
            comment: "Use a guard.".into(),
            suggestion: "if x {}".into(),
            ..Comment::default()
        };
        assert_eq!(
            split_suggestion(&joined(&c)),
            (c.comment.clone(), c.suggestion.clone())
        );
    }

    #[test]
    fn a_crlf_suggestion_keeps_no_stray_carriage_return() {
        let (comment, suggested) =
            split_suggestion("Use a guard.\r\n```suggestion\r\nif x {\r\n}\r\n```\r\nthanks");
        assert_eq!(
            (comment.as_str(), suggested.as_str()),
            ("Use a guard.\nthanks", "if x {\r\n}")
        );
    }

    struct Anchors {
        hovered: Rc<std::cell::Cell<Option<usize>>>,
        bodies: Rc<std::cell::RefCell<Vec<ev_gui::TextLayout>>>,
    }

    impl ev_gui::Render for Anchors {
        fn render(
            &mut self,
            _: &mut ev_gui::Window,
            _: &mut ev_gui::Context<Self>,
        ) -> impl IntoElement {
            self.bodies.borrow_mut().clear();
            div().pl(px(40.)).w(px(300.)).children((0..2).map(|n| {
                let text = ev_gui::StyledText::new(format!("block {n}"));
                self.bodies.borrow_mut().push(text.layout().clone());
                let hovered = self.hovered.clone();
                let button =
                    (hovered.get() == Some(n)).then(|| div().id(("button", n)).size(px(20.)));
                anchor(text, button, 24., move |on, _, _| {
                    if *on {
                        hovered.set(Some(n));
                    } else if hovered.get() == Some(n) {
                        hovered.set(None);
                    }
                })
            }))
        }
    }

    /// The pointer over a block, or over the margin left of it, hovers
    /// that block; moving on to the next or away moves the hover along.
    #[ev_gui::test]
    fn hover_follows_the_pointer_across_anchors(cx: &mut ev_gui::TestAppContext) {
        let hovered = Rc::new(std::cell::Cell::new(None));
        let bodies = Rc::new(std::cell::RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view(|_, _| Anchors {
            hovered: hovered.clone(),
            bodies: bodies.clone(),
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let body = |n: usize| bodies.borrow()[n].bounds();
        assert_eq!(body(0).left(), px(40.), "the margin does not move the body");
        let move_to = |cx: &mut ev_gui::VisualTestContext, at| {
            cx.simulate_mouse_move(at, None, ev_gui::Modifiers::default());
        };
        move_to(cx, body(0).center());
        assert_eq!(hovered.get(), Some(0));
        // the margin that holds the button belongs to the block.
        move_to(cx, ev_gui::point(px(20.), body(1).center().y));
        assert_eq!(hovered.get(), Some(1));
        move_to(cx, ev_gui::point(px(5.), body(1).center().y));
        assert_eq!(hovered.get(), None);
    }
}
