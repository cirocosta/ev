//! Quiet progress and explicit recovery, without changing the draft.

use ev_protocol::{CompactionProgress, Input};
use gpui::{
    Context, Entity, IntoElement, ParentElement, Render, Styled, Task, Window, div, prelude::*, px,
};

use super::{Connection, SessionView};
use crate::{cards, theme};

pub(super) struct Elapsed {
    started: ev_protocol::Time,
    _tick: Task<()>,
}

impl Elapsed {
    fn new(started: ev_protocol::Time, cx: &mut Context<Self>) -> Self {
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        Self {
            started,
            _tick: tick,
        }
    }
}

impl Render for Elapsed {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let ms = (chrono::Utc::now().fixed_offset() - self.started)
            .num_milliseconds()
            .max(0);
        div()
            .flex_none()
            .text_xs()
            .text_color(theme::faint())
            .child(format!("{} elapsed", theme::duration(ms)))
    }
}

fn phase(progress: &CompactionProgress) -> String {
    let attempt = progress.attempt.clamp(1, 4);
    let phase = match progress.phase.as_str() {
        "waiting" => "Waiting for the model",
        "retrying" => "Waiting to retry",
        _ => "Summarizing earlier messages",
    };
    let retry_number = if progress.phase == "retrying" {
        attempt
    } else {
        attempt - 1
    };
    let retry = if retry_number > 0 {
        format!(" · Retry {retry_number} of 3")
    } else {
        String::new()
    };
    format!("{phase} · Attempt {attempt} of 4{retry}")
}

impl SessionView {
    pub(super) fn sync_compaction_clock(&mut self, cx: &mut Context<Self>) {
        let started = self
            .compaction
            .as_ref()
            .and_then(|p| chrono::DateTime::parse_from_rfc3339(&p.started).ok());
        if self
            .compaction_clock
            .as_ref()
            .map(|clock| clock.read(cx).started)
            == started
        {
            return;
        }
        self.compaction_clock = started.map(|started| cx.new(|cx| Elapsed::new(started, cx)));
    }

    pub(super) fn compaction_card(&self) -> gpui::AnyElement {
        let Some(progress) = &self.compaction else {
            return cards::compacting();
        };
        div()
            .id("compacting-context")
            .debug_selector(|| "compacting-context".into())
            .flex()
            .flex_col()
            .gap_1p5()
            .text_xs()
            .text_color(theme::faint())
            .child(cards::rule_note(
                "Compacting earlier messages for the model",
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(div().min_w_0().whitespace_normal().child(phase(progress)))
                    .children(self.compaction_clock.clone()),
            )
            .children(progress.error.as_ref().map(|error| {
                div()
                    .min_w_0()
                    .whitespace_normal()
                    .child(format!("Last attempt: {error}"))
            }))
            .into_any_element()
    }

    pub(super) fn can_resume_compaction(&self, turn: &str) -> bool {
        let state = &self.transcript.state;
        self.connection == Connection::Live
            && self.replayed
            && !state.closed
            && state.compaction_paused.as_deref() == Some(turn)
            && state.turn.is_none()
            && state.approval.is_none()
            && state.question.is_none()
            && self.takes().is_none()
            && self.sending.is_empty()
    }

    pub(super) fn compaction_failure_shape(&self, turn: &ev_protocol::Turn) -> u64 {
        if turn
            .end
            .as_ref()
            .is_none_or(|(_, end)| end.reason != "compaction")
        {
            return 0;
        }
        let paused = self.transcript.state.compaction_paused.as_deref() == Some(turn.id.as_str());
        let pending = self
            .sending
            .iter()
            .any(|input| input.resume.as_deref() == Some(turn.id.as_str()));
        u64::from(paused) << 1
            | u64::from(pending) << 2
            | u64::from(self.can_resume_compaction(&turn.id)) << 3
    }

    pub fn resume_compaction(&mut self, cx: &mut Context<Self>) {
        let Some(turn) = self.transcript.state.compaction_paused.clone() else {
            return;
        };
        if !self.can_resume_compaction(&turn) {
            return;
        }
        let input = Input {
            id: turn.clone(),
            resume: Some(turn),
            text: "Continue from where you stopped.".into(),
            mode: ev_protocol::STEER.into(),
            ..Input::default()
        };
        self.sending.push(input.clone());
        let sent = input.clone();
        self.run(
            false,
            move |client, session| client.submit(session, &sent),
            move |view, result, cx| {
                if let Err(err) = result {
                    view.sending.retain(|pending| pending.id != input.id);
                    if !view.transcript.state.seen(&input.id) {
                        view.failed("resume compaction", &err);
                    }
                }
                view.relayout(false);
                cx.notify();
            },
        );
        self.relayout(false);
        cx.notify();
    }

    pub(super) fn compaction_failure(
        &self,
        turn: &ev_protocol::Turn,
        view: &Entity<Self>,
    ) -> gpui::AnyElement {
        let error = turn
            .end
            .as_ref()
            .map(|(_, end)| end.error.clone())
            .unwrap_or_default();
        let mut block = div()
            .flex()
            .flex_col()
            .gap_2()
            .min_w_0()
            .max_w(px(theme::MEASURE))
            .text_sm()
            .child(div().text_color(theme::danger()).child(
                if self.transcript.state.compaction_paused.as_deref() == Some(turn.id.as_str()) {
                    "Compaction paused"
                } else {
                    "Compaction failed"
                },
            ))
            .child(
                div()
                    .id("compaction-error")
                    .debug_selector(|| "compaction-error".into())
                    .whitespace_normal()
                    .text_color(theme::danger())
                    .child(error),
            )
            .child(div().whitespace_normal().text_color(theme::muted()).child(
                if self.transcript.state.compaction_paused.as_deref() == Some(turn.id.as_str()) {
                    "Your history is preserved. Resume to try again, or send a new message."
                } else {
                    "Earlier messages and tool results remain in this conversation."
                },
            ));
        if self.transcript.state.compaction_paused.as_deref() == Some(turn.id.as_str()) {
            let enabled = self.can_resume_compaction(&turn.id);
            let pending = self
                .sending
                .iter()
                .any(|input| input.resume.as_deref() == Some(turn.id.as_str()));
            let view = view.clone();
            block = block.child(
                div().child(
                    crate::notify::button(
                        "compaction-resume".into(),
                        if pending { "Resuming..." } else { "Resume" },
                        false,
                        false,
                    )
                    .debug_selector(|| "compaction-resume".into())
                    .when(!enabled, |button| button.opacity(0.5).cursor_default())
                    .when(enabled, |button| {
                        button.on_click(move |_, _, cx| view.update(cx, Self::resume_compaction))
                    }),
                ),
            );
        }
        block.child(cards::turn_end(turn)).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_count_names_the_backoff_and_then_the_active_retry() {
        let mut progress = CompactionProgress {
            attempt: 1,
            phase: "retrying".into(),
            ..Default::default()
        };
        assert_eq!(
            phase(&progress),
            "Waiting to retry · Attempt 1 of 4 · Retry 1 of 3"
        );
        progress.attempt = 2;
        progress.phase = "summarizing".into();
        assert_eq!(
            phase(&progress),
            "Summarizing earlier messages · Attempt 2 of 4 · Retry 1 of 3"
        );
        progress.attempt = 4;
        assert!(phase(&progress).ends_with("Attempt 4 of 4 · Retry 3 of 3"));
    }
}
