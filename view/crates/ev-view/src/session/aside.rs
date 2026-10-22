//! `/btw`: a side question answered from the recorded context. The server
//! never writes it to the session's log, and the answer shows only here.

use gpui::{AnyElement, Context, Entity, ParentElement, SharedString, Styled, div, prelude::*, px};

use super::SessionView;
use crate::cards::clickable;
use crate::icons::{self, Icon};
use crate::theme;

/// A side question and where its answer stands.
pub struct Aside {
    question: SharedString,
    answer: Answer,
}

enum Answer {
    Waiting,
    Text(SharedString),
    Failed(SharedString),
}

impl SessionView {
    /// Asks aside off the main thread; one question at a time, as the
    /// server allows.
    pub(super) fn ask_aside(
        &mut self,
        question: String,
        draft: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if self
            .aside
            .as_ref()
            .is_some_and(|a| matches!(a.answer, Answer::Waiting))
        {
            self.notice = Some("A side question is waiting for its answer".into());
            cx.notify();
            return;
        }
        if draft.is_some() {
            self.submitting = draft;
        }
        self.aside = Some(Aside {
            question: question.clone().into(),
            answer: Answer::Waiting,
        });
        let (client, session) = (self.client.clone(), self.id.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { client.side_question(&session, &question) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.finish_draft(draft, result.is_ok(), cx);
                if let Some(aside) = view.aside.as_mut() {
                    aside.answer = match result {
                        Ok(answer) => Answer::Text(answer.text.into()),
                        Err(err) => Answer::Failed(err.to_string().into()),
                    };
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The side question's card: the question, then its answer, which
    /// scrolls when long; the cross dismisses it.
    pub(super) fn aside_card(
        &self,
        view: &Entity<Self>,
        _: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let aside = self.aside.as_ref()?;
        let (body, color) = match &aside.answer {
            Answer::Waiting => (
                SharedString::from("Answering from recorded context..."),
                theme::faint(),
            ),
            Answer::Text(text) => (text.clone(), theme::text()),
            Answer::Failed(why) => (why.clone(), theme::danger()),
        };
        let close = view.clone();
        Some(
            div()
                .debug_selector(|| "aside".into())
                .mx_2()
                .mb_2()
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(theme::border())
                .bg(theme::panel())
                .flex()
                .flex_col()
                .gap_1p5()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .text_color(theme::faint())
                        .child(div().flex_none().child("btw"))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .child(aside.question.clone()),
                        )
                        .child(
                            clickable("aside-close")
                                .flex_none()
                                .on_click(move |_, _, cx| {
                                    close.update(cx, |v, cx| {
                                        v.aside = None;
                                        cx.notify();
                                    });
                                })
                                .child(icons::icon(Icon::X, 12., theme::muted())),
                        ),
                )
                .child(
                    div()
                        .id("aside-answer")
                        .max_h(px(220.))
                        .overflow_y_scroll()
                        .text_sm()
                        .text_color(color)
                        .whitespace_normal()
                        .child(body),
                )
                .into_any_element(),
        )
    }
}
