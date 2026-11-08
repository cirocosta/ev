//! One capture, one helper, one reversible composer transaction.
use super::SessionView;
use crate::{
    dictation,
    icons::{self, Icon},
    theme,
};
use ev_gui::{
    AnyElement, Context, Entity, Focusable, IntoElement, ParentElement, Styled, Subscription, Task,
    Window, div, prelude::*, px,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Starting,
    Recording,
    Finishing,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Trigger {
    Hold,
    Toggle,
}

pub(super) struct Active {
    generation: u64,
    helper: dictation::Helper,
    phase: Phase,
    trigger: Trigger,
    _woken: Task<()>,
    _lifecycle: [Subscription; 2],
}

impl SessionView {
    // register at the pane's paint boundary without intermediate Div callbacks.
    // release listeners must exist before a hold starts, even before its next frame.
    pub(super) fn paint_dictation_keys(session: &ev_gui::WeakEntity<Self>, window: &mut Window) {
        let key_view = session.clone();
        window.on_key_event(move |event: &ev_gui::KeyDownEvent, phase, window, cx| {
            if phase == ev_gui::DispatchPhase::Capture {
                let _ = key_view.update(cx, |view, cx| view.dictation_key(event, window, cx));
            }
        });
        let release_view = session.clone();
        window.on_key_event(move |event: &ev_gui::KeyUpEvent, phase, _, cx| {
            if phase == ev_gui::DispatchPhase::Bubble && event.keystroke.key == "space" {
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
        event: &ev_gui::KeyDownEvent,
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
            dictation::left_option,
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
        let cues = crate::sound::Dictation::new(cx);
        self.start_dictation_with(window, cx, || dictation::Helper::start(cues));
    }

    pub(crate) fn toggle_dictation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cues = crate::sound::Dictation::new(cx);
        self.toggle_dictation_with(window, cx, || dictation::Helper::start(cues));
    }

    fn toggle_dictation_with(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        helper: impl FnOnce() -> (dictation::Helper, async_channel::Receiver<()>),
    ) {
        if self.dictation.is_some() {
            self.finish_dictation(cx);
        } else {
            self.start_dictation_with_trigger(window, cx, Trigger::Toggle, helper);
        }
    }

    pub(super) fn start_dictation_with(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        helper: impl FnOnce() -> (dictation::Helper, async_channel::Receiver<()>),
    ) {
        self.start_dictation_with_trigger(window, cx, Trigger::Hold, helper);
    }

    fn start_dictation_with_trigger(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        trigger: Trigger,
        helper: impl FnOnce() -> (dictation::Helper, async_channel::Receiver<()>),
    ) {
        if self.showcase.offline() || self.dictation.is_some() {
            return;
        }
        if self.initial.is_some() || self.transcript.state.closed || self.composer_hidden() {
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
        focus.focus(window);
        let lifecycle = [
            cx.on_blur(&focus, window, |view, _, cx| view.cancel_dictation(cx)),
            cx.observe_window_activation(window, |view, window, cx| {
                if !window.is_window_active() {
                    view.cancel_dictation(cx);
                }
            }),
        ];
        // the helper's threads wake this view when frames arrive; the
        // helper itself bounds each phase, so nothing here polls.
        let (helper, woken) = helper();
        let woken = crate::feed::deliver(woken, cx, move |view, (), cx| {
            view.dictation_woke(generation, cx);
        });
        self.dictation = Some(Active {
            generation,
            helper,
            phase: Phase::Starting,
            trigger,
            _woken: woken,
            _lifecycle: lifecycle,
        });
        self.slash.items = None;
        self.notice = None;
        self.panes.box_changed();
        cx.notify();
    }

    pub(crate) fn release_dictation(&mut self, cx: &mut Context<Self>) {
        if self
            .dictation
            .as_ref()
            .is_some_and(|active| active.trigger == Trigger::Hold)
        {
            self.finish_dictation(cx);
        }
    }

    fn finish_dictation(&mut self, cx: &mut Context<Self>) {
        let Some(active) = self.dictation.as_ref() else {
            return;
        };
        match active.phase {
            Phase::Starting => self.cancel_dictation(cx),
            Phase::Recording => {
                let active = self.dictation.as_mut().unwrap();
                active.phase = Phase::Finishing;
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

    /// Takes what the helper sent since the last wake; false once this
    /// dictation is over.
    fn dictation_woke(&mut self, generation: u64, cx: &mut Context<Self>) -> bool {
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
        }
        if updates.finishing && active.phase == Phase::Recording {
            active.phase = Phase::Finishing;
        }
        if let Some(text) = updates.preview {
            self.editor.update(cx, |editor, cx| {
                editor.preview_dictation(generation, &text, cx);
            });
        }
        // the level moves the voice's meter, which draws over the window,
        // so it redraws neither this view nor the box.
        if let Some(level) = updates.level
            && let Some(hub) = self.hub().cloned()
        {
            hub.update(cx, |voice, cx| voice.dictation_level(level, cx));
        }
        if let Some(result) = updates.terminal {
            self.dictation_result(generation, result, cx);
            return false;
        }
        // a preview notifies the editor, which redraws the box; a phase
        // shows in the box's bar. neither redraws the other panes.
        if self.dictation.as_ref().is_some_and(|a| a.phase != phase) {
            self.panes.redraw_box(cx);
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
                let kept = self
                    .editor
                    .update(cx, |editor, cx| editor.recover_dictation(generation, cx));
                self.dictation = None;
                let error = result.err().map_or_else(
                    || "Dictation ended unexpectedly. Try again.".into(),
                    |error| crate::cards::capitalize(error.trim()),
                );
                self.notice = Some(if kept {
                    format!("{error} Captured text kept in the composer; it may be incomplete.")
                } else {
                    error
                });
            }
        }
        self.panes.box_changed();
        cx.notify();
    }

    pub(crate) fn dictating(&self) -> bool {
        self.dictation.is_some()
    }

    /// The bar in place of the voice's while dictating, drawn like it:
    /// the microphone's level on the voice's meter, what happens, Cancel.
    pub(super) fn dictation_bar(
        &self,
        view: &Entity<Self>,
        cx: &ev_gui::App,
    ) -> Option<AnyElement> {
        if !cfg!(target_os = "macos") {
            return None;
        }
        let active = self.dictation.as_ref()?;
        let (word, hint) = match active.phase {
            Phase::Starting => ("Starting microphone", None),
            Phase::Recording => (
                "Listening",
                Some(match active.trigger {
                    Trigger::Hold => "release to finish",
                    Trigger::Toggle => "click the microphone to finish",
                }),
            ),
            Phase::Finishing => ("Finishing", None),
        };
        let meter = self.hub().map(|hub| {
            div()
                .ml_2()
                .child(crate::voice::mic_slot(&hub.read(cx).meter.read(cx).slot))
        });
        let cancel = {
            let view = view.clone();
            crate::voice::quiet_button("dictation-cancel", "Cancel", theme::text())
                .on_click(move |_, _, cx| view.update(cx, Self::cancel_dictation))
        };
        Some(
            div()
                .id("dictation-status")
                .h(px(30.))
                .mb_1p5()
                .px_2()
                .flex()
                .items_center()
                .rounded(px(8.))
                .bg(theme::fade(theme::bubble(), 0.6))
                .text_size(px(12.5))
                .child(icons::icon(Icon::Mic, 13., theme::muted()))
                .children(meter)
                .child(
                    div()
                        .ml_2()
                        .flex()
                        .items_center()
                        .min_w_0()
                        .child(
                            div()
                                .flex_none()
                                .text_color(theme::text())
                                .font_weight(ev_gui::FontWeight::MEDIUM)
                                .child(word),
                        )
                        .children(hint.map(|hint| {
                            div()
                                .ml_1p5()
                                .min_w_0()
                                .truncate()
                                .text_color(theme::faint())
                                .child(hint)
                        })),
                )
                .child(div().flex_1())
                .child(cancel)
                .into_any_element(),
        )
    }
}

#[cfg(feature = "perf")]
impl SessionView {
    /// Starts a dictation on a helper without a process, for perf cases:
    /// the returned updates stand for the helper's frames.
    pub(super) fn bench_dictation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> std::sync::Arc<std::sync::Mutex<dictation::Updates>> {
        let (helper, output) = dictation::Helper::fixture();
        self.focus_box(window, cx);
        self.start_dictation_with(window, cx, || (helper, async_channel::bounded(1).1));
        output.lock().unwrap().ready = true;
        self.dictation_woke(self.dictation_generation, cx);
        output
    }

    pub(super) fn bench_dictation_woke(&mut self, cx: &mut Context<Self>) {
        self.dictation_woke(self.dictation_generation, cx);
    }
}

#[cfg(test)]
impl SessionView {
    pub(crate) fn test_start_dictation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> std::sync::Arc<std::sync::Mutex<dictation::Updates>> {
        let (helper, output) = dictation::Helper::fixture();
        self.editor
            .update(cx, |editor, cx| editor.set_text("original", cx));
        self.focus_box(window, cx);
        self.start_dictation_with(window, cx, || (helper, async_channel::bounded(1).1));
        assert!(self.dictating());
        output
    }

    pub(crate) fn test_dictation_woke(&mut self, cx: &mut Context<Self>) -> bool {
        self.dictation_woke(self.dictation_generation, cx)
    }

    pub(crate) fn test_dictation_text<'a>(&'a self, cx: &'a ev_gui::App) -> &'a str {
        self.editor.read(cx).text()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_gui::{TestAppContext, VisualTestContext};
    use std::sync::{Arc, Mutex};

    pub(super) fn session(
        cx: &mut TestAppContext,
    ) -> (Entity<SessionView>, &mut VisualTestContext) {
        cx.add_window_view(|_, cx| crate::session::closed_view("local", "test", cx))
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
                view.start_dictation_with(window, cx, || (helper, async_channel::bounded(1).1));
                assert!(view.dictation.is_some());
            });
        });
        output
    }

    #[ev_gui::test]
    #[cfg_attr(
        not(target_os = "macos"),
        ignore = "the microphone button is macOS-only"
    )]
    fn recording_keeps_microphone_button_available_to_stop(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        let output = begin(&view, cx);
        view.update(cx, |view, cx| {
            output.lock().unwrap().ready = true;
            view.dictation_woke(view.dictation_generation, cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        let button = cx
            .debug_bounds("composer-dictation-hint")
            .expect("recording must keep its stop button");
        cx.simulate_click(button.center(), ev_gui::Modifiers::default());
        view.read_with(cx, |view, _| {
            assert!(
                view.dictation
                    .as_ref()
                    .is_some_and(|active| active.phase == Phase::Finishing)
            );
        });
    }

    #[ev_gui::test]
    fn toggle_ignores_key_releases_and_finishes_once_without_sending(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        let (helper, output) = dictation::Helper::fixture();
        cx.update(|window, cx| {
            window.activate_window();
            window.draw(cx).clear();
            window.blur();
            view.update(cx, |view, cx| {
                view.editor
                    .update(cx, |editor, cx| editor.set_text("draft", cx));
                view.toggle_dictation_with(window, cx, || (helper, async_channel::bounded(1).1));
                assert!(view.editor.read(cx).focus_handle(cx).is_focused(window));
            });
        });
        for ready in [false, true] {
            view.update(cx, |view, cx| {
                output.lock().unwrap().ready = ready;
                view.dictation_woke(view.dictation_generation, cx);
            });
            cx.simulate_event(ev_gui::KeyUpEvent {
                keystroke: ev_gui::Keystroke::parse("space").unwrap(),
            });
            cx.simulate_modifiers_change(ev_gui::Modifiers::default());
            view.read_with(cx, |view, _| {
                let active = view
                    .dictation
                    .as_ref()
                    .expect("key release must not stop a toggle");
                assert!(active.trigger == Trigger::Toggle);
                assert!(
                    active.phase
                        == if ready {
                            Phase::Recording
                        } else {
                            Phase::Starting
                        }
                );
            });
        }
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                output.lock().unwrap().preview = Some(" spoken".into());
                view.dictation_woke(view.dictation_generation, cx);
                view.send(false, true, cx);
                view.send(true, true, cx);
                for _ in 0..3 {
                    view.toggle_dictation_with(window, cx, || {
                        panic!("stop must not create a helper")
                    });
                    assert!(view.dictation.as_ref().unwrap().phase == Phase::Finishing);
                }
                output.lock().unwrap().terminal = Some(Ok(" final".into()));
                assert!(!view.dictation_woke(view.dictation_generation, cx));
                assert_eq!(view.editor.read(cx).text(), "draft final");
                assert_eq!(view.sending, [] as [ev_protocol::Input; 0]);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        // the microphone button is macOS-only.
        assert_eq!(
            cx.debug_bounds("composer-dictation-hint").is_some(),
            cfg!(target_os = "macos"),
            "a nonempty draft must still support dictation"
        );
    }

    #[ev_gui::test]
    fn second_click_before_ready_cancels_and_rejects_late_updates(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        let (helper, output) = dictation::Helper::fixture();
        cx.update(|window, cx| {
            window.activate_window();
            view.update(cx, |view, cx| {
                view.editor
                    .update(cx, |editor, cx| editor.set_text("draft", cx));
                view.toggle_dictation_with(window, cx, || (helper, async_channel::bounded(1).1));
                let generation = view.dictation_generation;
                view.toggle_dictation_with(window, cx, || {
                    panic!("cancel must not create a helper")
                });
                output.lock().unwrap().ready = true;
                output.lock().unwrap().terminal = Some(Ok("late".into()));
                assert!(!view.dictation_woke(generation, cx));
                assert!(view.dictation.is_none());
                assert_eq!(view.editor.read(cx).text(), "draft");
            });
        });
    }

    #[ev_gui::test]
    fn wakes_redraw_the_box_and_never_the_session(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        let output = begin(&view, cx);
        view.update(cx, |view, cx| {
            output.lock().unwrap().ready = true;
            view.dictation_woke(view.dictation_generation, cx);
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
                    assert!(view.dictation_woke(view.dictation_generation, cx));
                });
                cx.run_until_parked();
                cx.update(|window, cx| window.draw(cx).clear());
            }
            assert_eq!(
                notifications.get(),
                // the editor and the meter redraw what changed instead.
                0,
                "{mode}"
            );
        }
    }

    #[ev_gui::test]
    fn a_wake_delivers_helper_updates_without_polling(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        let (helper, output) = dictation::Helper::fixture();
        let (wake, woken) = async_channel::bounded(1);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.editor
                    .update(cx, |editor, cx| editor.set_text("original", cx));
                window.activate_window();
                view.focus_box(window, cx);
                view.start_dictation_with(window, cx, || (helper, woken));
            });
        });
        {
            let mut output = output.lock().unwrap();
            output.ready = true;
            output.preview = Some(" spoken".into());
        }
        wake.try_send(()).unwrap();
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert!(
                view.dictation
                    .as_ref()
                    .is_some_and(|a| a.phase == Phase::Recording)
            );
            assert_eq!(view.editor.read(cx).text(), "original spoken");
        });
    }

    #[ev_gui::test]
    fn offline_showcase_never_starts_a_dictation_helper(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.showcase = super::super::showcase::Mode::Showcase { semantic: false };
                view.start_dictation_with(window, cx, || {
                    panic!("offline dictation invoked a helper")
                });
                assert!(view.dictation.is_none());
            });
        });
    }

    #[ev_gui::test]
    fn release_before_ready_cancels_and_late_ready_cannot_restart(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        let output = begin(&view, cx);
        view.update(cx, |view, cx| {
            let generation = view.dictation_generation;
            view.release_dictation(cx);
            output.lock().unwrap().ready = true;
            output.lock().unwrap().terminal = Some(Ok("late words".into()));
            assert!(!view.dictation_woke(generation, cx));
            assert!(view.dictation.is_none());
            assert_eq!(view.editor.read(cx).text(), "original");
        });
    }

    #[ev_gui::test]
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
            assert!(view.dictation_woke(generation, cx));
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
            assert!(!view.dictation_woke(generation, cx));
            assert_eq!(view.editor.read(cx).text(), "original final");
            assert!(view.dictation.is_none());
        });
    }

    #[ev_gui::test]
    fn error_keeps_preview_and_programmatic_replacement_rejects_late_overwrite(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = session(cx);
        let output = begin(&view, cx);
        view.update(cx, |view, cx| {
            let generation = view.dictation_generation;
            output.lock().unwrap().preview = Some(" provisional".into());
            view.dictation_woke(generation, cx);
            output.lock().unwrap().terminal =
                Some(Err("Microphone disconnected. Try again.".into()));
            assert!(!view.dictation_woke(generation, cx));
            assert_eq!(view.editor.read(cx).text(), "original provisional");
            assert_eq!(view.editor.read(cx).draft_text(), "original provisional");
            assert!(!view.editor.read(cx).dictation_is(generation));
            assert!(view.dictation.is_none());
            let notice = view.notice.as_ref().unwrap();
            assert!(notice.contains("Microphone disconnected"));
            assert!(notice.contains("Captured text kept"));
            output.lock().unwrap().terminal = Some(Ok("late words".into()));
            assert!(!view.dictation_woke(generation, cx));
            assert_eq!(view.editor.read(cx).text(), "original provisional");
        });
        let output = begin(&view, cx);
        view.update(cx, |view, cx| {
            let generation = view.dictation_generation;
            output.lock().unwrap().preview = Some(" provisional".into());
            view.dictation_woke(generation, cx);
            let input = ev_protocol::Input {
                id: "failed".into(),
                text: "failed send".into(),
                ..Default::default()
            };
            // use the same restoration boundary as a failed send.
            let restored = crate::composer::stack(&input.text, view.editor.read(cx).draft_text());
            view.set_box(&restored, cx);
            output.lock().unwrap().terminal = Some(Ok("late words".into()));
            assert!(!view.dictation_woke(generation, cx));
            assert_eq!(view.editor.read(cx).text(), "failed send\noriginal");
        });
    }

    #[ev_gui::test]
    fn failed_recording_keeps_coalesced_preview_in_every_phase(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        for phase in [Phase::Starting, Phase::Recording, Phase::Finishing] {
            let output = begin(&view, cx);
            view.update(cx, |view, cx| {
                view.dictation.as_mut().unwrap().phase = phase;
                {
                    let mut output = output.lock().unwrap();
                    output.preview = Some(" 世界, keep these words".into());
                    output.terminal = Some(Err(
                        "dictation ended before confirmed finalization; try again".into(),
                    ));
                }
                assert!(!view.dictation_woke(view.dictation_generation, cx));
                assert_eq!(
                    view.editor.read(cx).text(),
                    "original 世界, keep these words"
                );
                assert_eq!(
                    view.editor.read(cx).draft_text(),
                    "original 世界, keep these words"
                );
                assert!(view.dictation.is_none());
            });
        }
    }

    #[ev_gui::test]
    fn escape_and_focus_blur_cancel_instead_of_interrupting(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        begin(&view, cx);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                let event = ev_gui::KeyDownEvent {
                    keystroke: ev_gui::Keystroke::parse("escape").unwrap(),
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
    use ev_gui::{AppContext, TestAppContext};

    #[ev_gui::test]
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
                    view.start_dictation_with(window, cx, || (helper, async_channel::bounded(1).1));
                    assert!(view.dictation.is_some());
                });
            });
            // dispatch against the idle frame, without drawing the active state.
            if option_first {
                cx.simulate_modifiers_change(ev_gui::Modifiers::default());
            } else {
                cx.simulate_event(ev_gui::KeyUpEvent {
                    keystroke: ev_gui::Keystroke::parse("alt-space").unwrap(),
                });
            }
            view.read_with(cx, |view, cx| {
                assert!(view.dictation.is_none());
                assert_eq!(view.editor.read(cx).text(), "original");
            });
        }
    }

    #[ev_gui::test]
    fn native_event_releases_in_either_order_and_escape_binding_cancels(cx: &mut TestAppContext) {
        cx.update(|cx| cx.bind_keys(crate::editor::bindings()));
        let (view, cx) = super::tests::session(cx);
        for option_first in [false, true] {
            let output = super::tests::begin(&view, cx);
            view.update(cx, |view, cx| {
                output.lock().unwrap().ready = true;
                view.dictation_woke(view.dictation_generation, cx);
            });
            cx.update(|window, cx| window.draw(cx).clear());
            if option_first {
                cx.simulate_modifiers_change(ev_gui::Modifiers::default());
            } else {
                cx.simulate_event(ev_gui::KeyUpEvent {
                    keystroke: ev_gui::Keystroke::parse("alt-space").unwrap(),
                });
            }
            view.read_with(cx, |view, _| {
                assert!(
                    view.dictation
                        .as_ref()
                        .is_some_and(|a| a.phase == Phase::Finishing)
                );
            });
            cx.simulate_event(ev_gui::KeyUpEvent {
                keystroke: ev_gui::Keystroke::parse("space").unwrap(),
            });
            cx.simulate_modifiers_change(ev_gui::Modifiers::default());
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

    #[ev_gui::test]
    fn deactivation_closed_session_and_timeouts_cancel(cx: &mut TestAppContext) {
        let (view, cx) = super::tests::session(cx);
        super::tests::begin(&view, cx);
        cx.update(|window, cx| window.draw(cx).clear());
        cx.deactivate_window();
        cx.update(|window, cx| window.draw(cx).clear());
        view.read_with(cx, |view, _| assert!(view.dictation.is_none()));
        for phase in [Phase::Starting, Phase::Finishing] {
            let output = super::tests::begin(&view, cx);
            view.update(cx, |view, cx| {
                view.dictation.as_mut().unwrap().phase = phase;
                // the helper's supervisor reports a phase that outlived its
                // backstop as an error.
                output.lock().unwrap().terminal = Some(Err(
                    "Dictation timed out. Check microphone access and try again.".into(),
                ));
                assert!(!view.dictation_woke(view.dictation_generation, cx));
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
            assert!(!view.dictation_woke(view.dictation_generation, cx));
            assert_eq!(view.editor.read(cx).text(), "original");
        });
    }

    #[ev_gui::test]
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
            assert!(!view.dictation_woke(view.dictation_generation, cx));
            assert_eq!(view.editor.read(cx).text(), "original at cap");
        });
        let output = super::tests::begin(&view, cx);
        view.update(cx, |view, cx| {
            {
                let mut output = output.lock().unwrap();
                output.ready = true;
                output.terminal = Some(Ok("unconfirmed".into()));
            }
            assert!(!view.dictation_woke(view.dictation_generation, cx));
            assert_eq!(view.editor.read(cx).text(), "original");
            assert!(view.notice.as_ref().unwrap().contains("unexpectedly"));
        });
    }

    #[ev_gui::test]
    fn the_level_moves_the_voice_meter_alone(cx: &mut TestAppContext) {
        let voice = cx.new(crate::voice::Voice::offline);
        cx.update(|cx| cx.set_global(crate::voice::VoiceHub(voice.clone())));
        let (view, cx) = super::tests::session(cx);
        let output = super::tests::begin(&view, cx);
        view.update(cx, |view, cx| {
            output.lock().unwrap().level = Some(0.1);
            view.dictation_woke(view.dictation_generation, cx);
        });
        voice.read_with(cx, |voice, _| {
            assert!(
                voice.levels.get().mic > 0.,
                "speech-level RMS shows on the meter"
            );
            assert_eq!(voice.levels.get().out, 0.);
        });
    }

    #[ev_gui::test]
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
