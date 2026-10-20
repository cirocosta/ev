//! One hold, one helper, one reversible composer transaction.
use super::SessionView;
use crate::{
    dictation,
    icons::{self, Icon},
    theme,
};
use gpui::{
    AnyElement, Context, Entity, Focusable, IntoElement, ParentElement, Styled, Subscription, Task,
    Window, div, prelude::*, px,
};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Starting,
    Recording,
    Finishing,
}

pub(super) struct Active {
    generation: u64,
    helper: dictation::Helper,
    phase: Phase,
    started: Instant,
    level: f32,
    _poll: Task<()>,
    _lifecycle: [Subscription; 2],
}

impl SessionView {
    // register at the pane's paint boundary without intermediate Div callbacks.
    // release listeners must exist before a hold starts, even before its next frame.
    pub(super) fn paint_dictation_keys(session: &gpui::WeakEntity<Self>, window: &mut Window) {
        let key_view = session.clone();
        window.on_key_event(move |event: &gpui::KeyDownEvent, phase, window, cx| {
            if phase == gpui::DispatchPhase::Capture {
                let _ = key_view.update(cx, |view, cx| view.dictation_key(event, window, cx));
            }
        });
        let release_view = session.clone();
        window.on_key_event(move |event: &gpui::KeyUpEvent, phase, _, cx| {
            if phase == gpui::DispatchPhase::Bubble && event.keystroke.key == "space" {
                let _ = release_view.update(cx, Self::release_dictation);
            }
        });
        let modifier_view = session.clone();
        window.on_modifiers_changed(move |event, _, cx| {
            if !event.modifiers.alt || !dictation::left_option() {
                let _ = modifier_view.update(cx, Self::release_dictation);
            }
        });
    }

    pub(crate) fn dictation_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dictation.is_some() {
            if event.keystroke.key == "escape" {
                self.cancel_dictation(cx);
            }
            // all editor actions, including send and slash commands, are frozen.
            cx.stop_propagation();
            window.prevent_default();
            return;
        }
        if !dictation::shortcut(
            &event.keystroke.key,
            event.is_held,
            event.keystroke.modifiers,
            dictation::left_option(),
        ) {
            return;
        }
        if !self.editor.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }
        cx.stop_propagation();
        window.prevent_default();
        self.start_dictation(window, cx);
    }

    fn start_dictation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_dictation_with(window, cx, dictation::Helper::start);
    }

    fn start_dictation_with(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        helper: impl FnOnce() -> dictation::Helper,
    ) {
        if self.dictation.is_some() {
            return;
        }
        if self.transcript.state.closed || self.files.visible {
            return;
        }
        if self.voice.as_ref().is_some_and(|(hub, _)| {
            let voice = hub.read(cx);
            voice.busy || voice.state.attached()
        }) {
            self.notice = Some("End /voice before dictating.".into());
            cx.notify();
            return;
        }
        self.dictation_generation = self.dictation_generation.wrapping_add(1);
        let generation = self.dictation_generation;
        if !self
            .editor
            .update(cx, |editor, cx| editor.begin_dictation(generation, cx))
        {
            return;
        }
        let focus = self.editor.read(cx).focus_handle(cx);
        let lifecycle = [
            cx.on_blur(&focus, window, |view, _, cx| view.cancel_dictation(cx)),
            cx.observe_window_activation(window, |view, window, cx| {
                if !window.is_window_active() {
                    view.cancel_dictation(cx);
                }
            }),
        ];
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(33))
                    .await;
                let keep = this
                    .update(cx, |view, cx| view.poll_dictation(generation, cx))
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        });
        self.dictation = Some(Active {
            generation,
            helper: helper(),
            phase: Phase::Starting,
            started: Instant::now(),
            level: 0.,
            _poll: poll,
            _lifecycle: lifecycle,
        });
        self.slash.items = None;
        self.notice = None;
        self.panes.box_changed();
        cx.notify();
    }

    pub(crate) fn release_dictation(&mut self, cx: &mut Context<Self>) {
        let Some(active) = self.dictation.as_ref() else {
            return;
        };
        match active.phase {
            Phase::Starting => self.cancel_dictation(cx),
            Phase::Recording => {
                let active = self.dictation.as_mut().unwrap();
                active.phase = Phase::Finishing;
                active.started = Instant::now();
                active.helper.finish();
                self.panes.box_changed();
                cx.notify();
            }
            Phase::Finishing => {}
        }
    }

    pub(crate) fn cancel_dictation(&mut self, cx: &mut Context<Self>) {
        if self.dictation.take().is_none() {
            return;
        }
        self.editor
            .update(cx, crate::editor::Editor::cancel_dictation);
        self.panes.box_changed();
        cx.notify();
    }

    fn poll_dictation(&mut self, generation: u64, cx: &mut Context<Self>) -> bool {
        let Some(active) = self
            .dictation
            .as_mut()
            .filter(|a| a.generation == generation)
        else {
            return false;
        };
        if !self.editor.read(cx).dictation_is(generation) || self.transcript.state.closed {
            self.cancel_dictation(cx);
            return false;
        }
        let updates = active.helper.take();
        let phase = active.phase;
        if updates.ready && active.phase == Phase::Starting {
            active.phase = Phase::Recording;
            active.started = Instant::now();
        }
        if updates.finishing && active.phase == Phase::Recording {
            active.phase = Phase::Finishing;
            active.started = Instant::now();
        }
        let changed = active.phase != phase || updates.preview.is_some() || updates.level.is_some();
        if let Some(text) = updates.preview {
            self.editor.update(cx, |editor, cx| {
                editor.preview_dictation(generation, &text, cx);
            });
        }
        if let Some(level) = updates.level {
            active.level = level;
        }
        if let Some(result) = updates.terminal {
            self.dictation_result(generation, result, cx);
            return false;
        }
        // keep watchdogs running even when the helper has no telemetry.
        self.dictation_timeout(cx);
        if changed {
            self.panes.box_changed();
            cx.notify();
        }
        self.dictation.is_some()
    }

    fn dictation_result(
        &mut self,
        generation: u64,
        result: Result<String, String>,
        cx: &mut Context<Self>,
    ) {
        let finishing = self
            .dictation
            .as_ref()
            .is_some_and(|a| a.phase == Phase::Finishing);
        match result {
            Ok(text) if finishing => {
                self.editor.update(cx, |editor, cx| {
                    editor.finish_dictation(generation, &text, cx);
                });
                self.dictation = None;
            }
            result => {
                self.cancel_dictation(cx);
                self.notice = Some(
                    result
                        .err()
                        .unwrap_or_else(|| "Dictation ended unexpectedly. Try again.".into()),
                );
            }
        }
        self.panes.box_changed();
        cx.notify();
    }

    fn dictation_timeout(&mut self, cx: &mut Context<Self>) {
        let Some(active) = &self.dictation else {
            return;
        };
        let elapsed = active.started.elapsed();
        match active.phase {
            Phase::Starting if elapsed > Duration::from_secs(10) => {
                self.cancel_dictation(cx);
                self.notice =
                    Some("Microphone did not start. Check microphone access and try again.".into());
            }
            Phase::Recording if elapsed > Duration::from_secs(60) => self.release_dictation(cx),
            Phase::Finishing if elapsed > Duration::from_secs(15) => {
                self.cancel_dictation(cx);
                self.notice = Some("Dictation could not finish in time. Try again.".into());
            }
            _ => {}
        }
    }

    pub(super) fn dictation_bar(&self, view: &Entity<Self>) -> Option<AnyElement> {
        if !cfg!(target_os = "macos") {
            return None;
        }
        let active = self.dictation.as_ref()?;
        let label = match active.phase {
            Phase::Starting => "Starting microphone...",
            Phase::Recording => "Listening - release to finish",
            Phase::Finishing => "Finishing dictation...",
        };
        let view = view.clone();
        Some(
            div()
                .id("dictation-status")
                .mb_1p5()
                .px_2()
                .py_1()
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(8.))
                .bg(theme::fade(theme::bubble(), 0.6))
                .text_xs()
                .child(icons::icon(Icon::Mic, 13., theme::text()))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .children((0_u8..8).map(|i| {
                            div()
                                .w(px(3.))
                                .h(px(5. + f32::from(i) * 1.4))
                                .rounded(px(2.))
                                .bg(if active.level * 8. > f32::from(i) {
                                    theme::text()
                                } else {
                                    theme::faint()
                                })
                        })),
                )
                .child(div().flex_1().text_color(theme::text()).child(label))
                .child(
                    div()
                        .id("dictation-cancel")
                        .cursor_pointer()
                        .text_color(theme::muted())
                        .child("Cancel (Esc)")
                        .on_click(move |_, _, cx| view.update(cx, Self::cancel_dictation)),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use std::sync::{Arc, Mutex};

    pub(super) fn session(
        cx: &mut TestAppContext,
    ) -> (Entity<SessionView>, &mut VisualTestContext) {
        cx.add_window_view(|_, cx| {
            let (_tx, rx) = async_channel::unbounded();
            SessionView::with_feed(
                "local".into(),
                "test".into(),
                ev_client::Client::new(
                    ev_client::Endpoint::Socket("/nonexistent/ev-view-test.sock".into()),
                    "test",
                ),
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        })
    }

    pub(super) fn begin(
        view: &Entity<SessionView>,
        cx: &mut VisualTestContext,
    ) -> Arc<Mutex<dictation::Updates>> {
        let (helper, output) = dictation::Helper::fixture();
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.editor
                    .update(cx, |editor, cx| editor.set_text("original", cx));
                window.activate_window();
                view.focus_box(window, cx);
                view.start_dictation_with(window, cx, || helper);
                assert!(view.dictation.is_some());
            });
        });
        output
    }

    #[gpui::test]
    fn active_poll_notification_measurement(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        let output = begin(&view, cx);
        view.update(cx, |view, cx| {
            output.lock().unwrap().ready = true;
            view.poll_dictation(view.dictation_generation, cx);
        });
        cx.run_until_parked();
        let notifications = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = notifications.clone();
        let _observe = cx.update(|_, cx| cx.observe(&view, move |_, _| count.set(count.get() + 1)));
        for mode in ["empty", "level", "preview"] {
            notifications.set(0);
            for i in 0..12 {
                {
                    let mut output = output.lock().unwrap();
                    match mode {
                        "level" => output.level = Some(if i % 2 == 0 { 0.2 } else { 0.8 }),
                        "preview" => output.preview = Some(format!(" words {i}")),
                        _ => {}
                    }
                }
                view.update(cx, |view, cx| {
                    assert!(view.poll_dictation(view.dictation_generation, cx));
                });
                cx.run_until_parked();
                cx.update(|window, cx| window.draw(cx).clear());
            }
            eprintln!(
                "active polls: {mode}: {} notifications / 12 polls",
                notifications.get()
            );
            assert_eq!(
                notifications.get(),
                if mode == "empty" { 0 } else { 12 },
                "{mode}"
            );
        }
    }

    #[gpui::test]
    fn silent_helper_watchdogs_still_notify(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        for phase in [Phase::Starting, Phase::Recording, Phase::Finishing] {
            begin(&view, cx);
            cx.run_until_parked();
            let notifications = std::rc::Rc::new(std::cell::Cell::new(0));
            let count = notifications.clone();
            let _observe =
                cx.update(|_, cx| cx.observe(&view, move |_, _| count.set(count.get() + 1)));
            view.update(cx, |view, cx| {
                let active = view.dictation.as_mut().unwrap();
                active.phase = phase;
                active.started = Instant::now().checked_sub(Duration::from_secs(61)).unwrap();
                assert_eq!(
                    view.poll_dictation(view.dictation_generation, cx),
                    phase == Phase::Recording
                );
                if phase == Phase::Recording {
                    assert!(
                        view.dictation
                            .as_ref()
                            .is_some_and(|a| a.phase == Phase::Finishing)
                    );
                } else {
                    assert!(view.notice.is_some());
                    assert_eq!(view.editor.read(cx).text(), "original");
                }
            });
            cx.run_until_parked();
            assert!(notifications.get() > 0, "silent watchdog did not notify");
            view.update(cx, SessionView::cancel_dictation);
        }
    }

    #[gpui::test]
    fn release_before_ready_cancels_and_late_ready_cannot_restart(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        let output = begin(&view, cx);
        view.update(cx, |view, cx| {
            let generation = view.dictation_generation;
            view.release_dictation(cx);
            output.lock().unwrap().ready = true;
            output.lock().unwrap().terminal = Some(Ok("late words".into()));
            assert!(!view.poll_dictation(generation, cx));
            assert!(view.dictation.is_none());
            assert_eq!(view.editor.read(cx).text(), "original");
        });
    }

    #[gpui::test]
    fn preview_freezes_send_queue_and_slash_then_release_commits_final(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        let output = begin(&view, cx);
        view.update(cx, |view, cx| {
            let generation = view.dictation_generation;
            {
                let mut output = output.lock().unwrap();
                output.ready = true;
                output.preview = Some(" spoken".into());
            }
            assert!(view.poll_dictation(generation, cx));
            assert_eq!(view.editor.read(cx).text(), "original spoken");
            view.send(false, true, cx);
            view.send(true, true, cx);
            view.command(crate::commands::Command::Stop, None, cx);
            view.toggle_voice(cx);
            assert_eq!(view.sending, [] as [ev_protocol::Input; 0]);
            assert_eq!(view.editor.read(cx).text(), "original spoken");
            view.release_dictation(cx);
            view.release_dictation(cx);
            assert!(
                view.dictation
                    .as_ref()
                    .is_some_and(|a| a.phase == Phase::Finishing)
            );
            output.lock().unwrap().terminal = Some(Ok(" final".into()));
            assert!(!view.poll_dictation(generation, cx));
            assert_eq!(view.editor.read(cx).text(), "original final");
            assert!(view.dictation.is_none());
        });
    }

    #[gpui::test]
    fn error_and_programmatic_replacement_rollback_without_late_overwrite(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        let output = begin(&view, cx);
        view.update(cx, |view, cx| {
            let generation = view.dictation_generation;
            output.lock().unwrap().preview = Some(" provisional".into());
            view.poll_dictation(generation, cx);
            output.lock().unwrap().terminal =
                Some(Err("Microphone disconnected. Try again.".into()));
            assert!(!view.poll_dictation(generation, cx));
            assert_eq!(view.editor.read(cx).text(), "original");
            assert!(
                view.notice
                    .as_ref()
                    .unwrap()
                    .contains("Microphone disconnected")
            );
        });
        let output = begin(&view, cx);
        view.update(cx, |view, cx| {
            let generation = view.dictation_generation;
            output.lock().unwrap().preview = Some(" provisional".into());
            view.poll_dictation(generation, cx);
            let input = ev_protocol::Input {
                id: "failed".into(),
                text: "failed send".into(),
                ..Default::default()
            };
            // use the same restoration boundary as a failed send.
            let restored = crate::composer::stack(&input.text, view.editor.read(cx).draft_text());
            view.set_box(&restored, cx);
            output.lock().unwrap().terminal = Some(Ok("late words".into()));
            assert!(!view.poll_dictation(generation, cx));
            assert_eq!(view.editor.read(cx).text(), "failed send\noriginal");
        });
    }

    #[gpui::test]
    fn escape_and_focus_blur_cancel_instead_of_interrupting(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        begin(&view, cx);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                let event = gpui::KeyDownEvent {
                    keystroke: gpui::Keystroke::parse("escape").unwrap(),
                    is_held: false,
                };
                view.dictation_key(&event, window, cx);
                assert!(view.dictation.is_none());
                assert_eq!(view.editor.read(cx).text(), "original");
            });
        });
        begin(&view, cx);
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.blur();
            window.draw(cx).clear();
        });
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert!(view.dictation.is_none());
            assert_eq!(view.editor.read(cx).text(), "original");
        });
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    use gpui::{AppContext, TestAppContext};

    #[gpui::test]
    fn a_release_before_the_active_frame_cancels_the_hold(cx: &mut TestAppContext) {
        let (view, cx) = super::tests::session(cx);
        for option_first in [false, true] {
            cx.update(|window, cx| {
                window.activate_window();
                view.update(cx, |view, cx| view.focus_box(window, cx));
                window.draw(cx).clear();
                let (helper, _) = dictation::Helper::fixture();
                view.update(cx, |view, cx| {
                    view.editor
                        .update(cx, |editor, cx| editor.set_text("original", cx));
                    view.start_dictation_with(window, cx, || helper);
                    assert!(view.dictation.is_some());
                });
            });
            // dispatch against the idle frame, without drawing the active state.
            if option_first {
                cx.simulate_modifiers_change(gpui::Modifiers::default());
            } else {
                cx.simulate_event(gpui::KeyUpEvent {
                    keystroke: gpui::Keystroke::parse("alt-space").unwrap(),
                });
            }
            view.read_with(cx, |view, cx| {
                assert!(view.dictation.is_none());
                assert_eq!(view.editor.read(cx).text(), "original");
            });
        }
    }

    #[gpui::test]
    fn native_event_releases_in_either_order_and_escape_binding_cancels(cx: &mut TestAppContext) {
        cx.update(|cx| cx.bind_keys(crate::editor::bindings()));
        let (view, cx) = super::tests::session(cx);
        for option_first in [false, true] {
            let output = super::tests::begin(&view, cx);
            view.update(cx, |view, cx| {
                output.lock().unwrap().ready = true;
                view.poll_dictation(view.dictation_generation, cx);
            });
            cx.update(|window, cx| window.draw(cx).clear());
            if option_first {
                cx.simulate_modifiers_change(gpui::Modifiers::default());
            } else {
                cx.simulate_event(gpui::KeyUpEvent {
                    keystroke: gpui::Keystroke::parse("alt-space").unwrap(),
                });
            }
            view.read_with(cx, |view, _| {
                assert!(
                    view.dictation
                        .as_ref()
                        .is_some_and(|a| a.phase == Phase::Finishing)
                );
            });
            cx.simulate_event(gpui::KeyUpEvent {
                keystroke: gpui::Keystroke::parse("space").unwrap(),
            });
            cx.simulate_modifiers_change(gpui::Modifiers::default());
            view.read_with(cx, |view, _| {
                assert!(
                    view.dictation
                        .as_ref()
                        .is_some_and(|a| a.phase == Phase::Finishing)
                );
            });
            cx.simulate_keystrokes("escape");
            view.read_with(cx, |view, cx| {
                assert!(view.dictation.is_none());
                assert_eq!(view.editor.read(cx).text(), "original");
                assert!(view.steering.stopping.is_none());
            });
        }
    }

    #[gpui::test]
    fn deactivation_closed_session_and_timeouts_cancel(cx: &mut TestAppContext) {
        let (view, cx) = super::tests::session(cx);
        super::tests::begin(&view, cx);
        cx.update(|window, cx| window.draw(cx).clear());
        cx.deactivate_window();
        cx.update(|window, cx| window.draw(cx).clear());
        view.read_with(cx, |view, _| assert!(view.dictation.is_none()));
        for phase in [Phase::Starting, Phase::Finishing] {
            super::tests::begin(&view, cx);
            view.update(cx, |view, cx| {
                let active = view.dictation.as_mut().unwrap();
                active.phase = phase;
                active.started = Instant::now().checked_sub(Duration::from_secs(20)).unwrap();
                assert!(!view.poll_dictation(view.dictation_generation, cx));
                assert!(
                    view.notice.as_ref().unwrap().contains("try again")
                        || view.notice.as_ref().unwrap().contains("Try again")
                );
                assert_eq!(view.editor.read(cx).text(), "original");
            });
        }
        super::tests::begin(&view, cx);
        view.update(cx, |view, cx| {
            view.transcript.state.closed = true;
            assert!(!view.poll_dictation(view.dictation_generation, cx));
            assert_eq!(view.editor.read(cx).text(), "original");
        });
    }

    #[gpui::test]
    fn helper_recording_cap_can_finalize_but_unconfirmed_final_rolls_back(cx: &mut TestAppContext) {
        let (view, cx) = super::tests::session(cx);
        let output = super::tests::begin(&view, cx);
        view.update(cx, |view, cx| {
            {
                let mut output = output.lock().unwrap();
                output.ready = true;
                output.finishing = true;
                output.terminal = Some(Ok(" at cap".into()));
            }
            assert!(!view.poll_dictation(view.dictation_generation, cx));
            assert_eq!(view.editor.read(cx).text(), "original at cap");
        });
        let output = super::tests::begin(&view, cx);
        view.update(cx, |view, cx| {
            {
                let mut output = output.lock().unwrap();
                output.ready = true;
                output.terminal = Some(Ok("unconfirmed".into()));
            }
            assert!(!view.poll_dictation(view.dictation_generation, cx));
            assert_eq!(view.editor.read(cx).text(), "original");
            assert!(view.notice.as_ref().unwrap().contains("unexpectedly"));
        });
    }

    #[gpui::test]
    fn attached_or_starting_voice_refuses_dictation_without_a_helper(cx: &mut TestAppContext) {
        let voice = cx.new(crate::voice::Voice::offline);
        cx.update(|cx| cx.set_global(crate::voice::VoiceHub(voice.clone())));
        let (view, cx) = super::tests::session(cx);
        for busy in [true, false] {
            voice.update(cx, |voice, _| {
                voice.busy = busy;
                if !busy {
                    voice.state.status = ev_client::VOICE_MUTED.into();
                }
            });
            cx.update(|window, cx| {
                view.update(cx, |view, cx| {
                    view.start_dictation_with(window, cx, || {
                        panic!("must not launch helper while voice owns microphone")
                    });
                    assert!(view.dictation.is_none());
                    assert!(view.notice.as_ref().unwrap().contains("End /voice"));
                });
            });
        }
    }
}
