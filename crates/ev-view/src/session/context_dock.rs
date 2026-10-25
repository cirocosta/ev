//! A bounded session preview, never another conversation fold.
use std::cell::RefCell;

use ev_protocol::{Entry, Item};
use gpui::{
    AnyElement, Context, Entity, IntoElement, ParentElement, Styled, Subscription, div, prelude::*,
    px,
};

use super::{Connection, HideContextDock, OpenContextDock, SessionView};
use crate::{
    cards,
    icons::{self, Icon},
    markdown, theme,
};

// bound parsing as well as layout; the full conversation keeps the entire reply.
const PREVIEW_BYTES: usize = 2400;

pub(super) struct Updated;

pub(super) struct Dock {
    target: gpui::WeakEntity<SessionView>,
    parsed: RefCell<(String, Vec<markdown::Block>)>,
    _updates: Subscription,
    _state: Subscription,
}

#[derive(Debug, Default)]
struct Preview<'a> {
    question: &'a str,
    answer: String,
    truncated: bool,
    status: &'a str,
    warning: bool,
}

impl SessionView {
    pub(crate) fn set_context_dock(
        &mut self,
        target: Option<Entity<Self>>,
        cx: &mut Context<Self>,
    ) {
        let target = target.filter(|target| target.entity_id() != cx.entity_id());
        if self
            .context_dock
            .as_ref()
            .and_then(|dock| dock.target.upgrade())
            == target
        {
            return;
        }
        self.context_dock = target.map(|target| Dock {
            target: target.downgrade(),
            parsed: RefCell::default(),
            _updates: cx.subscribe(&target, |view, _, _: &Updated, cx| {
                view.panes.redraw_box(cx);
            }),
            // reset clears aside metadata before replay; connection updates still matter.
            _state: cx.observe(&target, |view, _, cx| view.panes.redraw_box(cx)),
        });
        self.panes.redraw_box(cx);
    }

    pub(super) fn context_dock(
        &self,
        owner: &Entity<Self>,
        surface_height: f32,
        cx: &gpui::App,
    ) -> Option<AnyElement> {
        let dock = self.context_dock.as_ref()?;
        let target = dock.target.upgrade()?;
        let session = target.read(cx);
        let preview = session.context_preview();
        let mut parsed = dock.parsed.borrow_mut();
        if parsed.0 != preview.answer {
            parsed.1 = markdown::parse(&preview.answer);
            parsed.0.clone_from(&preview.answer);
        }
        let question = if preview.question.is_empty() {
            "Fork conversation"
        } else {
            preview.question
        };
        let reply_height = ((surface_height - 320.) * 0.5).clamp(0., 164.);
        let body = div()
            .debug_selector(|| "context-dock".into())
            .min_w_0()
            .px_4()
            .pt_3()
            .pb_3()
            .bg(theme::panel())
            .border_b_1()
            .border_color(theme::border())
            .child(dock_header(owner, preview.status, preview.warning))
            .child(
                div()
                    .mt_2()
                    .w_full()
                    .flex()
                    .min_w_0()
                    .pl_3()
                    .border_l_2()
                    .border_color(theme::fade(theme::accent(), 0.45))
                    .child(
                        div()
                            .debug_selector(|| "context-dock-question".into())
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .text_color(theme::muted())
                            .truncate()
                            .child(question.to_string()),
                    ),
            )
            .when(!preview.answer.is_empty() && reply_height >= 48., |panel| {
                panel.child(
                    div()
                        .id("context-dock-answer")
                        .debug_selector(|| "context-dock-answer".into())
                        .mt_3()
                        .min_w_0()
                        .max_h(px(reply_height))
                        .overflow_y_scroll()
                        .text_size(px(14.))
                        .text_color(theme::text())
                        .child(markdown::render(&parsed.1, &markdown::Diagrams::default())),
                )
            })
            .when(preview.truncated, |panel| {
                panel.child(
                    div()
                        .mt_2()
                        .text_xs()
                        .text_color(theme::muted())
                        .child("Preview only. Open conversation for the full reply."),
                )
            });
        Some(body.into_any_element())
    }

    fn context_preview(&self) -> Preview<'_> {
        if !self.replayed {
            let mut preview = Preview {
                status: "Loading conversation",
                ..Preview::default()
            };
            self.preview_connection(&mut preview);
            return preview;
        }
        let mut preview = Preview::default();
        if let Some(input) = self.transcript.state.queue().last() {
            preview.question = &input.text;
            preview.status = "Question queued";
        } else if let Some(turn) =
            self.transcript
                .entries
                .iter()
                .rev()
                .find_map(|entry| match entry {
                    Entry::Turn(turn) => Some(turn),
                    _ => None,
                })
        {
            preview.read_turn(turn);
            if self.transcript.state.turn.as_deref() == Some(&turn.id) {
                preview.append(&self.streamed.text);
                preview.status = if self.streamed.gap {
                    "Reconnecting reply"
                } else {
                    "Replying"
                };
            }
        }
        self.preview_connection(&mut preview);
        preview
    }

    fn preview_connection(&self, preview: &mut Preview<'_>) {
        match &self.connection {
            Connection::Connecting => {
                preview.status = "Connecting";
                preview.warning = true;
            }
            Connection::Lost(_) | Connection::Ended(Some(_)) => {
                preview.status = "Disconnected";
                preview.warning = true;
            }
            _ if self.transcript.state.closed => preview.status = "Archived conversation",
            _ if self.transcript.state.aside_closing => preview.status = "Closing conversation",
            Connection::Ended(None) => preview.status = "Conversation ended",
            _ => {}
        }
    }
}

impl<'a> Preview<'a> {
    fn read_turn(&mut self, turn: &'a ev_protocol::Turn) {
        let Some(question) = turn
            .items
            .iter()
            .rposition(|item| matches!(item, Item::User { .. }))
        else {
            return;
        };
        if let Item::User { text, .. } = &turn.items[question] {
            self.question = text;
        }
        for item in &turn.items[question + 1..] {
            if let Item::Assistant { text, .. } = item {
                self.append(text);
            }
        }
        self.status = "Answered";
        if let Some((_, end)) = &turn.end {
            match end.status.as_str() {
                status if ev_protocol::turn_failed(status) => {
                    self.status = "Reply failed · Open to inspect";
                    self.warning = true;
                }
                "interrupted" => {
                    self.status = "Reply interrupted";
                    self.warning = true;
                }
                _ if self.answer.is_empty() => self.status = "No reply recorded",
                _ => {}
            }
        }
    }

    fn append(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if !self.answer.is_empty() && self.answer.len() + 2 < PREVIEW_BYTES {
            self.answer.push_str("\n\n");
        }
        let room = PREVIEW_BYTES.saturating_sub(self.answer.len());
        let mut end = text.len().min(room);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.answer.push_str(&text[..end]);
        self.truncated |= end < text.len();
    }
}

fn dock_header(owner: &Entity<SessionView>, status: &str, warning: bool) -> gpui::Div {
    let open = owner.clone();
    let hide = owner.clone();
    div()
        .flex()
        .items_center()
        .gap_2()
        .min_w_0()
        .child(icons::icon(Icon::MessageQuestion, 13., theme::accent()))
        .child(
            div()
                .text_xs()
                .text_color(theme::muted())
                .child("Fork conversation"),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(if warning {
                    theme::accent()
                } else {
                    theme::muted()
                })
                .child(status.to_string()),
        )
        .child(
            cards::clickable("context-dock-open")
                .debug_selector(|| "context-dock-open".into())
                .flex_none()
                .h(px(24.))
                .px_1()
                .gap_1()
                .text_xs()
                .text_color(theme::muted())
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .tooltip(|_, cx| {
                    cx.new(|_| cards::Tip("Open conversation to read or reply"))
                        .into()
                })
                .hover(|button| button.bg(theme::hover()))
                .child("Open in pane")
                .child(icons::icon(Icon::ArrowUpRight, 13., theme::muted()))
                .on_click(move |_, _, cx| open.update(cx, |_, cx| cx.emit(OpenContextDock))),
        )
        .child(
            cards::clickable("context-dock-hide")
                .debug_selector(|| "context-dock-hide".into())
                .flex_none()
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .tooltip(|_, cx| {
                    cx.new(|_| cards::Tip("Hide preview; keep the conversation"))
                        .into()
                })
                .hover(|button| button.bg(theme::hover()))
                .child(icons::icon(Icon::X, 13., theme::muted()))
                .on_click(move |_, window, cx| {
                    hide.update(cx, |view, cx| {
                        view.focus_box(window, cx);
                        cx.emit(HideContextDock);
                    });
                }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use serde_json::{Value, json};

    fn view(cx: &mut Context<SessionView>) -> SessionView {
        let (_, rx) = async_channel::unbounded();
        SessionView::with_feed(
            "m".into(),
            "s".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    }

    fn apply(view: &mut SessionView, mut value: Value, cx: &mut Context<SessionView>) {
        value["seq"] = (view.transcript.state.last_seq + 1).into();
        value["time"] = "2026-10-23T12:00:00Z".into();
        view.apply_workbench_event(serde_json::from_value(value).unwrap(), cx);
    }

    fn populate(view: &mut SessionView, cx: &mut Context<SessionView>) {
        for value in [
            json!({"type":"session","session":{"id":"s","cwd":"","fork":{"session":"0123456789abcdef0123456789abcdef","seq":5},"aside":{"policy":"v1","request_hash":"fixture","display_cwd":"/tmp"}}}),
            json!({"type":"turn.start","turn_start":{"id":"first"}}),
            json!({"type":"message","message":{"role":"user","text":"First question"}}),
            json!({"type":"message","message":{"role":"assistant","text":"First answer"}}),
            json!({"type":"turn.end","turn_end":{"id":"first","status":"done"}}),
        ] {
            apply(view, value, cx);
        }
        assert!(
            view.is_recorded_aside(),
            "fixture must include valid aside provenance"
        );
        view.replayed = true;
        view.connection = Connection::Live;
    }

    #[gpui::test]
    fn context_dock_pairs_answers_with_the_latest_question(cx: &mut TestAppContext) {
        let target = cx.new(view);
        target.update(cx, |view, cx| {
            populate(view, cx);
            assert_eq!(view.context_preview().answer, "First answer");
            apply(view, json!({"type":"input","input":{"id":"second","mode":"queue","text":"Second question"}}), cx);
            let preview = view.context_preview();
            assert_eq!(preview.question, "Second question");
            assert_eq!(preview.answer, "");
            assert_eq!(preview.status, "Question queued");
            apply(view, json!({"type":"turn.start","turn_start":{"id":"second"}}), cx);
            apply(view, json!({"type":"message","message":{"role":"user","text":"Second question","input":"second"}}), cx);
            assert_eq!(view.context_preview().answer, "");
            apply(view, json!({"type":"text","text":{"offset":0,"delta":"Streaming answer"}}), cx);
            assert_eq!(view.context_preview().answer, "Streaming answer");
            apply(view, json!({"type":"message","message":{"role":"assistant","text":"Recorded answer"}}), cx);
            apply(view, json!({"type":"message","message":{"role":"assistant","text":"Additional detail"}}), cx);
            apply(view, json!({"type":"turn.end","turn_end":{"id":"second","status":"error","error":"fixture failure"}}), cx);
            let preview = view.context_preview();
            assert_eq!(preview.answer, "Recorded answer\n\nAdditional detail");
            assert!(preview.warning);
            assert!(preview.status.contains("failed"));
            view.connection = Connection::Lost("fixture".into());
            assert_eq!(view.context_preview().status, "Disconnected");
        });
    }

    #[test]
    fn context_dock_bounds_utf8_without_rewriting_the_recorded_reply() {
        let text = "界".repeat(2000);
        let mut preview = Preview::default();
        preview.append(&text);
        preview.append("more");
        assert!(preview.truncated);
        assert!(preview.answer.len() <= PREVIEW_BYTES);
        assert!(text.starts_with(&preview.answer));
        assert_eq!(text.len(), 6000);
    }

    fn dock_fixture(
        cx: &mut TestAppContext,
    ) -> (
        Entity<SessionView>,
        Entity<SessionView>,
        &mut gpui::VisualTestContext,
    ) {
        let target = cx.new(view);
        target.update(cx, populate);
        let (owner, cx) = cx.add_window_view(|_, cx| {
            cx.set_global(crate::layout::Panes::default());
            view(cx)
        });
        cx.simulate_resize(gpui::size(px(650.), px(650.)));
        owner.update(cx, |view, cx| {
            view.prefill("Keep my draft\nand its second line", cx);
            view.set_context_dock(Some(target.clone()), cx);
        });
        target.update(cx, |view, cx| {
            apply(view, json!({"type":"turn.start","turn_start":{"id":"second"}}), cx);
            apply(view, json!({"type":"message","message":{"role":"user","text":"Second question"}}), cx);
            apply(view, json!({"type":"text","text":{"offset":0,"delta":"A recorded detail.\n\n".repeat(20)}}), cx);
        });
        draw(cx);
        (owner, target, cx)
    }

    fn draw(cx: &mut gpui::VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear();
        });
    }

    #[gpui::test]
    fn context_dock_streaming_redraws_only_the_owner_composer(cx: &mut TestAppContext) {
        let (owner, target, cx) = dock_fixture(cx);
        let before = owner.read_with(cx, |view, cx| view.panes.transcript_renders(cx));
        let composer_before = owner.read_with(cx, |view, cx| view.panes.composer_renders(cx));
        target.update(cx, |view, cx| {
            assert!(view.is_recorded_aside());
            apply(view, json!({"type":"text","text":{"offset":view.streamed.text.len(),"delta":"**Native capture**\n\n```sh\nscreencapture -x -l 123 screenshot.png\n```"}}), cx);
        });
        draw(cx);
        owner.read_with(cx, |view, cx| {
            assert_eq!(view.panes.transcript_renders(cx), before);
            assert_eq!(view.box_text(cx), "Keep my draft\nand its second line");
            assert!(
                view.panes.composer_renders(cx) > composer_before,
                "text-only frames invalidate the preview"
            );
            let parsed = view.context_dock.as_ref().unwrap().parsed.borrow();
            assert!(parsed.0.contains("screencapture"));
            assert!(
                parsed
                    .1
                    .iter()
                    .any(|block| matches!(block, markdown::Block::Code { .. }))
            );
        });
        let shell = cx.debug_bounds("context-dock-shell").unwrap();
        let send = cx.debug_bounds("composer-send-button").unwrap();
        let answer = cx.debug_bounds("context-dock-answer").unwrap();
        assert!(answer.size.height <= px(164.));
        assert!(send.bottom() <= shell.bottom());
        assert!(send.right() <= shell.right());
        assert!(shell.bottom() <= px(650.));
        assert!(cx.debug_bounds("context-dock-open").is_some());
        assert!(cx.debug_bounds("context-dock-hide").is_some());
    }

    #[gpui::test]
    fn ordinary_fork_streaming_updates_the_same_preview(cx: &mut TestAppContext) {
        let (owner, target, cx) = dock_fixture(cx);
        target.update(cx, |view, _| {
            view.transcript.state.session.aside = None;
        });
        let before = owner.read_with(cx, |view, cx| view.panes.composer_renders(cx));
        target.update(cx, |view, cx| {
            assert!(!view.is_recorded_aside());
            apply(view, json!({"type":"text","text":{"offset":view.streamed.text.len(),"delta":"An ordinary fork reply"}}), cx);
        });
        draw(cx);
        owner.read_with(cx, |view, cx| {
            assert!(view.panes.composer_renders(cx) > before);
            assert!(
                view.context_dock
                    .as_ref()
                    .unwrap()
                    .parsed
                    .borrow()
                    .0
                    .contains("ordinary fork reply")
            );
            assert_eq!(view.box_text(cx), "Keep my draft\nand its second line");
        });
    }

    #[gpui::test]
    fn context_dock_narrow_surface_bounds_long_reply_and_draft(cx: &mut TestAppContext) {
        let (owner, target, cx) = dock_fixture(cx);
        owner.update(cx, |view, cx| {
            view.prefill(&"a multiline draft\n".repeat(40), cx);
        });
        target.update(cx, |view, cx| apply(view, json!({"type":"text","text":{"offset":view.streamed.text.len(),"delta":"\n".repeat(400)}}), cx));
        cx.run_until_parked();
        cx.simulate_resize(gpui::size(px(460.), px(480.)));
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
        });
        let shell = cx.debug_bounds("context-dock-shell").unwrap();
        let send = cx.debug_bounds("composer-send-button").unwrap();
        let answer = cx.debug_bounds("context-dock-answer").unwrap();
        assert!(answer.size.height <= px(120.));
        assert!(send.bottom() <= px(480.));
        assert!(
            send.right() <= shell.right(),
            "send {send:?}, shell {shell:?}"
        );
        assert!(shell.top() >= px(0.));
    }

    #[gpui::test]
    fn context_dock_reset_then_lost_clears_answer_before_replay(cx: &mut TestAppContext) {
        let (owner, target, cx) = dock_fixture(cx);
        owner.read_with(cx, |view, _| {
            assert_ne!(view.context_dock.as_ref().unwrap().parsed.borrow().0, "");
        });
        target.update(cx, |view, cx| {
            view.apply(
                vec![crate::feed::Followed::Signal(ev_client::Signal::Reset)],
                cx,
            );
        });
        draw(cx);
        owner.read_with(cx, |view, _| {
            assert_eq!(view.context_dock.as_ref().unwrap().parsed.borrow().0, "");
        });
        let renders = owner.read_with(cx, |view, cx| view.panes.composer_renders(cx));
        target.update(cx, |view, cx| {
            view.apply(
                vec![crate::feed::Followed::Signal(ev_client::Signal::Lost(
                    "replay unavailable".into(),
                ))],
                cx,
            );
        });
        draw(cx);
        target.read_with(cx, |view, _| {
            assert!(!view.replayed);
            let preview = view.context_preview();
            assert_eq!(preview.status, "Disconnected");
            assert!(preview.warning);
            assert_eq!(preview.answer, "");
        });
        owner.read_with(cx, |view, cx| {
            assert_eq!(view.context_dock.as_ref().unwrap().parsed.borrow().0, "");
            assert!(
                view.panes.composer_renders(cx) > renders,
                "lost connection redraws the dock even without aside metadata"
            );
        });
    }

    #[gpui::test]
    fn context_dock_replacement_drops_old_subscriptions(cx: &mut TestAppContext) {
        let (owner, target, cx) = dock_fixture(cx);
        let replacement = cx.new(view);
        replacement.update(cx, populate);
        owner.update(cx, |view, cx| {
            view.set_context_dock(Some(replacement.clone()), cx);
        });
        draw(cx);
        let renders = owner.read_with(cx, |view, cx| view.panes.composer_renders(cx));
        target.update(cx, |_, cx| {
            cx.emit(Updated);
            cx.notify();
        });
        draw(cx);
        assert_eq!(
            owner.read_with(cx, |view, cx| view.panes.composer_renders(cx)),
            renders,
            "replacing the dock drops both old stream and state subscriptions"
        );
        replacement.update(cx, |_, cx| cx.notify());
        draw(cx);
        assert!(
            owner.read_with(cx, |view, cx| view.panes.composer_renders(cx)) > renders,
            "the replacement state observer stays active"
        );
    }
}
