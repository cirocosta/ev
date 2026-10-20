//! The question's full projection on compact notification surfaces.

use ev_client::Notification;
use ev_protocol::Query;
use gpui::{Div, Entity, FontWeight, div, prelude::*, px};

use super::{Inbox, Key, actions, button};
use crate::theme;

/// The prompt and answer controls, never the long supporting copy.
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
    let Some(query) = question.questions.first() else {
        return div();
    };
    let simple = question.questions.len() == 1 && !query.multiple;
    let mut body = div()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_2()
        .text_size(px(12.5))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .child(query.question.clone()),
        );
    if simple {
        body = body.child(actions(key, n, inbox, place, handle));
    } else {
        let instruction = if query.multiple && question.questions.len() == 1 {
            "Select one or more options in the session"
        } else {
            "Answer each question in the session"
        };
        body = body.child(div().text_color(theme::muted()).child(instruction));
    }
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
        body = body.child(trigger);
    }
    let open_id = format!("{place}-open/{}/{}", key.0, key.1);
    let (key, handle) = (key.clone(), handle.clone());
    body.child(
        button(
            open_id.clone(),
            if simple {
                "Open question / write an answer"
            } else {
                "Open to answer"
            },
            false,
            false,
        )
        .debug_selector(move || open_id.clone())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            handle.update(cx, |inbox, cx| inbox.open(&key, cx));
        }),
    )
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

/// A suggestion is distinct from both selection and control takeover.
pub fn suggested() -> Div {
    div()
        .flex_none()
        .text_size(px(10.5))
        .text_color(theme::muted())
        .child("Suggested")
}
