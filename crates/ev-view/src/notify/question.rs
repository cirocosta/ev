//! Questions are small decision surfaces, shared by toasts and the inbox.

mod answer;
mod width;
pub(super) use answer::Response;
pub(super) use width::preferred_width;

use std::rc::Rc;

use ev_client::Notification;
use ev_protocol::{Query, Question};
use gpui::{Div, Entity, FontWeight, Stateful, Styled, div, prelude::*, px};

use super::{Inbox, Key};
use crate::icons::{self, Icon};
use crate::question::Draft;
use crate::theme;

pub fn question_card(
    key: &Key,
    n: &Notification,
    inbox: &Inbox,
    place: &str,
    handle: &Entity<Inbox>,
) -> Div {
    question_card_owned(key, n, inbox, place, handle, None)
}

pub(super) fn question_card_owned(
    key: &Key,
    n: &Notification,
    inbox: &Inbox,
    place: &str,
    handle: &Entity<Inbox>,
    owner: Option<gpui::WeakEntity<super::center::Center>>,
) -> Div {
    let Some(question) = &n.question else {
        return div();
    };
    let response = inbox.answers.get(key).filter(|r| r.question == *question);
    let fresh;
    let draft = if let Some(response) = response {
        &response.draft
    } else {
        fresh = Draft::new(question);
        &fresh
    };
    let Some(query) = question.questions.get(draft.step) else {
        return div();
    };
    let mut body = div()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_2p5()
        .text_size(px(12.5))
        .line_height(px(19.))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .child(query.question.trim().to_string()),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .text_size(px(11.))
                .text_color(theme::faint())
                .child(if query.multiple {
                    "Choose any"
                } else {
                    "Choose one"
                })
                .children((question.questions.len() > 1).then(|| {
                    div().child(format!(
                        "{} of {}",
                        draft.step + 1,
                        question.questions.len()
                    ))
                })),
        );
    // callbacks from this render share one immutable projection for stale-click checks.
    let expected = Rc::new(question.clone());
    let options = query
        .options
        .iter()
        .enumerate()
        .map(|(index, option)| option_row(key, &expected, draft, index, option, place, handle));
    body = body.child(div().flex().flex_col().gap_1p5().children(options));
    if let Some(notice) = response.and_then(|r| r.notice.as_ref()) {
        body = body.child(
            div()
                .text_size(px(11.5))
                .text_color(theme::attention())
                .child(notice.clone()),
        );
    }
    body = body.child(footer(
        key, &expected, draft, response, place, handle, owner,
    ));
    // Blank space in a form is not a navigation target.
    div().child(
        body.id(gpui::ElementId::Name(
            format!("{place}-form/{}/{}", key.0, key.1).into(),
        ))
        .cursor_default()
        .tab_group()
        .on_key_down(|event, window, cx| {
            let key = &event.keystroke;
            if key.key == "tab"
                && !key.modifiers.control
                && !key.modifiers.alt
                && !key.modifiers.platform
            {
                if key.modifiers.shift {
                    window.focus_prev();
                } else {
                    window.focus_next();
                }
                cx.stop_propagation();
            }
        })
        .on_click(|_, _, cx| cx.stop_propagation()),
    )
}

fn footer(
    key: &Key,
    question: &Rc<Question>,
    draft: &Draft,
    response: Option<&Response>,
    place: &str,
    handle: &Entity<Inbox>,
    owner: Option<gpui::WeakEntity<super::center::Center>>,
) -> Div {
    let mut footer = div().flex().flex_wrap().items_center().gap_2();
    if has_context(&question.questions) || question.questions.len() > 1 {
        let mut trigger = crate::question::context(
            format!("{place}-context/{}/{}/{}", key.0, key.1, question.id),
            &question.questions,
        );
        if let Some(owner) = owner {
            let key = key.clone();
            let id = question.id.clone();
            trigger = trigger.detached().on_create(move |context, cx| {
                let _ = owner.update(cx, |owner, cx| {
                    owner.register_context(key, id, &context, cx);
                });
            });
        }
        footer = footer.child(trigger);
    }
    let open_id = format!("{place}-open/{}/{}", key.0, key.1);
    let (open_key, open_handle) = (key.clone(), handle.clone());
    footer = footer
        .child(
            super::toasts::button_base(open_id.clone(), "Open session", false, false)
                .hover(|b| b.bg(theme::hover()).text_color(theme::text()))
                .debug_selector(move || open_id.clone())
                .border_0()
                .px_1()
                .text_size(px(11.5))
                .tooltip(|_, cx| {
                    cx.new(|_| crate::cards::Tip("Open the session to write another answer"))
                        .into()
                })
                .focusable()
                .tab_index(0)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    open_handle.update(cx, |inbox, cx| inbox.open(&open_key, cx));
                }),
        )
        .child(div().flex_1());
    if draft.step > 0 {
        footer = footer.child(step_button(key, question, draft, "Back", -1, place, handle));
    }
    let label = if response.is_some_and(|r| r.accepted) {
        "Answered"
    } else if draft.sending {
        "Sending…"
    } else if response.is_some_and(|r| r.confirm) {
        "Take control & send"
    } else if draft.step + 1 == question.questions.len() {
        "Send answer"
    } else {
        "Continue"
    };
    footer.child(step_button(key, question, draft, label, 1, place, handle))
}

fn option_row(
    key: &Key,
    question: &Rc<Question>,
    draft: &Draft,
    index: usize,
    option: &ev_protocol::QueryOption,
    place: &str,
    handle: &Entity<Inbox>,
) -> Stateful<Div> {
    let picked = draft.picks[draft.step].contains(&index);
    let multiple = question.questions[draft.step].multiple;
    let id = format!("{place}/{}/{}/{index}", key.0, key.1);
    let icon = match (picked, multiple) {
        (true, true) => Icon::Check,
        (false, true) => Icon::Square,
        (true, false) => Icon::CircleDot,
        (false, false) => Icon::Circle,
    };
    // let GPUI focus the control before the enclosing card stops mouse-down.
    // Suggested is supporting copy, never a preselected answer.
    div()
        .id(gpui::ElementId::Name(id.clone().into()))
        .cursor_pointer()
        .debug_selector(move || id.clone())
        .w_full()
        .min_w_0()
        .px_2p5()
        .py_2()
        .flex()
        .items_start()
        .gap_2()
        .rounded(px(7.))
        .border_1()
        .border_color(if picked {
            theme::accent()
        } else {
            theme::border()
        })
        .bg(if picked {
            theme::selected()
        } else {
            theme::raised()
        })
        .when(!draft.sending, |b| {
            let (key, expected, step, handle) =
                (key.clone(), Rc::clone(question), draft.step, handle.clone());
            b.focusable()
                .tab_index(0)
                .focus(|b| b.border_color(theme::accent()))
                .hover(|b| b.bg(theme::hover()))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    handle.update(cx, |inbox, cx| {
                        if inbox.get(&key).and_then(|n| n.question.as_ref())
                            == Some(expected.as_ref())
                        {
                            inbox.pick_answer(&key, &expected.id, step, index, cx);
                        }
                    });
                })
        })
        .child(div().flex_none().pt(px(2.)).child(icons::icon(
            icon,
            13.,
            if picked {
                theme::accent()
            } else {
                theme::faint()
            },
        )))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(option.title.trim().to_string())
                .children(option.recommended.then(suggested)),
        )
}

fn step_button(
    key: &Key,
    question: &Rc<Question>,
    draft: &Draft,
    label: &str,
    delta: isize,
    place: &str,
    handle: &Entity<Inbox>,
) -> Stateful<Div> {
    let primary = delta > 0;
    let enabled = !draft.sending && (delta < 0 || !draft.picks[draft.step].is_empty());
    let id = format!(
        "{place}-{}-answer/{}/{}",
        if delta < 0 { "back" } else { "next" },
        key.0,
        key.1
    );
    super::toasts::button_base(id.clone(), label, primary, false)
        .debug_selector(move || id.clone())
        .min_h(px(28.))
        .py_0p5()
        .when(primary, |b| {
            b.bg(theme::accent())
                .border_color(theme::accent())
                .text_color(theme::raised())
        })
        .when(!enabled, |b| b.opacity(0.5).cursor_default())
        .when(enabled, |b| {
            let (key, expected, handle) = (key.clone(), Rc::clone(question), handle.clone());
            let step = draft.step;
            b.focusable()
                .tab_index(0)
                .focus(|b| b.border_color(theme::text()))
                .hover(move |b| {
                    if primary {
                        b.bg(theme::accent()).text_color(theme::raised())
                    } else {
                        b.bg(theme::hover()).text_color(theme::text())
                    }
                })
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    handle.update(cx, |inbox, cx| {
                        if inbox.get(&key).and_then(|n| n.question.as_ref())
                            == Some(expected.as_ref())
                            && inbox
                                .answers
                                .get(&key)
                                .is_some_and(|r| r.draft.step == step)
                        {
                            inbox.answer_step(&key, &expected.id, delta, cx);
                        }
                    });
                })
        })
}

pub fn has_context(queries: &[Query]) -> bool {
    queries.iter().any(|query| {
        !query.hint.trim().is_empty()
            || query
                .options
                .iter()
                .any(|option| !option.description.trim().is_empty())
    })
}

pub fn suggested() -> Div {
    div()
        .flex_none()
        .text_size(px(10.5))
        .text_color(theme::muted())
        .child("Suggested")
}
