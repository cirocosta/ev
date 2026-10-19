//! How review comments look: the button that opens one at an anchor, the
//! composer card under the anchor, and the cards of draft and sent
//! comments.

use ev_protocol::Comment;
use gpui::{
    AnyElement, ClickEvent, Div, ElementId, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Stateful, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};

use crate::cards::clickable;
use crate::editor::Editor;
use crate::icons::{self, Icon};
use crate::markdown;
use crate::review::{Placed, State};
use crate::session::SessionView;
use crate::theme;

/// The group of an anchor, so that hovering it shows its button without
/// drawing anything else again.
pub const GROUP: &str = "anchor";

pub type OnClick = Box<dyn Fn(&ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static>;

/// The button that opens a comment at an anchor; it shows while the
/// anchor's group is hovered.
pub fn button(id: ElementId, on_click: OnClick) -> Stateful<Div> {
    shown_button(id, on_click)
        .invisible()
        .group_hover(GROUP, gpui::Styled::visible)
}

/// The button that opens a comment, shown.
pub fn shown_button(id: ElementId, on_click: OnClick) -> Stateful<Div> {
    clickable(id)
        .size(px(18.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .bg(theme::attention())
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(on_click)
        .child(icons::icon(
            Icon::MessageSquarePlus,
            12.,
            theme::on_attention(),
        ))
}

pub type OnHover = Box<dyn Fn(&bool, &mut gpui::Window, &mut gpui::App) + 'static>;

/// `body` as an anchor, `inset` pixels right of the margin that holds
/// its comment `button`. Only the hovered anchor gets a button, so the
/// rows in view build no hidden ones; `on_hover` says which it is.
pub fn anchor(
    id: ElementId,
    body: impl IntoElement,
    button: Option<Stateful<Div>>,
    inset: f32,
    on_hover: OnHover,
) -> Stateful<Div> {
    // the anchor reaches into the margin, so the button stays shown while
    // the pointer goes to it.
    div()
        .id(id)
        .relative()
        .ml(px(-inset))
        .pl(px(inset))
        .on_hover(on_hover)
        .child(body)
        .children(button.map(|b| div().absolute().top(px(2.)).left_0().child(b)))
}

fn label(text: String) -> Div {
    div()
        .text_size(px(10.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::faint())
        .child(text)
}

fn link(id: ElementId, text: &'static str, on_click: OnClick) -> Stateful<Div> {
    clickable(id)
        .px_1()
        .rounded_sm()
        .text_xs()
        .text_color(theme::link())
        .hover(|b| b.bg(theme::hover()))
        .on_click(on_click)
        .child(text)
}

fn frame(sent: bool) -> Div {
    div()
        .mt_1()
        .mb_1()
        .px_3()
        .py_2()
        .flex()
        .flex_col()
        .gap_1()
        .rounded(px(8.))
        .border_1()
        .border_color(theme::border())
        .bg(theme::raised())
        .when(sent, |card| card.opacity(0.85))
        .font_family(theme::SANS)
}

/// The text a reader suggests in place of diff lines, as added lines.
fn suggestion(text: &str) -> Div {
    let lines: Vec<String> = text.lines().map(|l| format!("+ {l}")).collect();
    div()
        .px_2()
        .py_1()
        .rounded(px(6.))
        .bg(gpui::Rgba {
            a: 0.09,
            ..theme::added()
        })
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
        "COMMENT"
    } else {
        "SUGGESTED EDIT"
    };
    let state = if sent { "SENT" } else { "DRAFT" };
    let id = |name: &'static str| ElementId::NamedInteger(name.into(), id as u64);
    let mut head = div()
        .flex()
        .items_center()
        .gap_1()
        .child(label(format!("{what} . {state}")))
        .child(div().flex_1());
    head = match (sent, actions.input) {
        (true, Some((jump, turn))) => head.child(
            clickable(id("comment-input"))
                .px_1()
                .rounded_sm()
                .text_xs()
                .text_color(theme::faint())
                .hover(|b| b.bg(theme::hover()).text_color(theme::link()))
                .on_click(jump)
                .child(turn),
        ),
        (true, None) => head,
        (false, _) => head
            .child(link(id("comment-edit"), "Edit", actions.edit))
            .child(link(id("comment-delete"), "Delete", actions.delete)),
    };
    let mut card = frame(sent).child(head);
    if !c.comment.trim().is_empty() {
        card = card.child(
            div()
                .text_size(px(theme::SMALL))
                .text_color(theme::text())
                .child(markdown::render(
                    &markdown::parse(&c.comment),
                    &markdown::Diagrams::default(),
                )),
        );
    }
    if !c.suggestion.is_empty() {
        card = card.child(suggestion(&c.suggestion));
    }
    card.into_any_element()
}

/// The composer under an anchor: where the comment is, the editor, and
/// how to add or cancel it.
pub struct Composer<'a> {
    pub location: &'a str,
    pub editor: &'a Entity<Editor>,
    /// Diff lines can take a suggested edit.
    pub can_suggest: bool,
    pub view: &'a Entity<SessionView>,
}

impl Composer<'_> {
    pub fn render(self) -> AnyElement {
        let view = self.view.clone();
        let add = {
            let view = view.clone();
            move |_: &ClickEvent, _: &mut gpui::Window, cx: &mut gpui::App| {
                view.update(cx, SessionView::add_comment);
            }
        };
        let cancel = {
            let view = view.clone();
            move |_: &ClickEvent, _: &mut gpui::Window, cx: &mut gpui::App| {
                view.update(cx, SessionView::cancel_comment);
            }
        };
        let suggest = self.can_suggest.then(|| {
            let view = view.clone();
            link(
                "comment-suggest".into(),
                "Suggest edit",
                Box::new(move |_, window, cx| {
                    view.update(cx, |v, cx| v.suggest_edit(window, cx));
                }),
            )
        });
        // the comment is written straight into the card, as it will read.
        let field = div()
            .id("comment-field")
            .min_h(px(22.))
            .max_h(px(200.))
            .overflow_y_scroll()
            .text_size(px(theme::SMALL))
            .child(self.editor.clone());
        let button = clickable("comment-add")
            .h(px(22.))
            .px_2p5()
            .flex()
            .items_center()
            .rounded(px(6.))
            .bg(theme::attention())
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme::on_attention())
            .on_click(add)
            .child("Comment");
        frame(false)
            .shadow_sm()
            .gap_1p5()
            .child(
                div()
                    .text_xs()
                    .text_color(theme::faint())
                    .child(format!("Comment on {}", self.location)),
            )
            .child(field)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme::faint())
                            .child("Cmd-Enter to add, Esc to cancel"),
                    )
                    .child(div().flex_1())
                    .children(suggest)
                    .child(
                        clickable("comment-cancel")
                            .h(px(22.))
                            .px_2()
                            .flex()
                            .items_center()
                            .rounded(px(6.))
                            .text_xs()
                            .text_color(theme::muted())
                            .hover(|b| b.bg(theme::hover()))
                            .on_click(cancel)
                            .child("Cancel"),
                    )
                    .child(button),
            )
            .into_any_element()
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
) -> AnyElement {
    let view = view.clone();
    let toggle = clickable(ElementId::NamedInteger("review-text".into(), row as u64))
        .px_1()
        .mx(px(-4.))
        .rounded_sm()
        .text_xs()
        .text_color(theme::link())
        .hover(|b| b.bg(theme::hover()))
        .on_click(move |_, _, cx| view.update(cx, |v, cx| v.toggle_full(key, cx)))
        .child(if full {
            "Hide the text sent"
        } else {
            "Show the text sent"
        });
    let summary = review.summary.trim();
    div()
        .max_w(gpui::relative(0.9))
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
                    .child(text.trim().to_string()),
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
    let suggested = text[body_start..end].trim_end_matches('\n').to_string();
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
}
