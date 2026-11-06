//! Answering the question that waits: the draft the reader writes, its
//! keys, and sending it.

use ev_gui::{Context, Entity, KeyDownEvent, Subscription};

use super::{Key, SessionView};
use crate::editor::{Editor, EditorEvent};
use crate::question::{self, Draft};
impl SessionView {
    pub(super) fn answering(&self) -> bool {
        self.asking.active
            && self.asking.draft.as_ref().is_some_and(|draft| {
                self.transcript
                    .state
                    .question
                    .as_ref()
                    .is_some_and(|question| question.id == draft.id)
            })
            && !self.transcript.state.closed
            && self.fork_composer.is_none()
            && self.dictation.is_none()
            && self.reviewing.composing.is_none()
    }

    pub fn answer_mode(&mut self, active: bool, cx: &mut Context<Self>) {
        if active
            && (self.asking.draft.is_none()
                || self.fork_composer.is_some()
                || self.dictation.is_some()
                || (self.composer_hidden() && !self.answering()))
        {
            return;
        }
        self.asking.active = active;
        self.asking.take_focus = false;
        self.refocus = super::naming::Refocus::Box;
        cx.notify();
    }

    pub(super) fn question_composer(
        &self,
        view: &Entity<Self>,
        window: &ev_gui::Window,
        cx: &ev_gui::App,
    ) -> Option<ev_gui::AnyElement> {
        if !self.answering() {
            return None;
        }
        let question = self.transcript.state.question.as_ref()?;
        let form = self.question_form(Key::top(0, 0), question)?;
        let height = f32::from(
            self.surface_height
                .get()
                .unwrap_or(window.viewport_size().height),
        );
        Some(question::composer(
            question,
            &form,
            view,
            !self.editor.read(cx).text().is_empty() || !self.attaching.pending.is_empty(),
            height,
            window,
            cx,
        ))
    }

    pub(super) fn resume_question(&self, view: &Entity<Self>) -> Option<ev_gui::AnyElement> {
        use ev_gui::{IntoElement, ParentElement, Styled, prelude::*};
        self.question_form(Key::top(0, 0), self.transcript.state.question.as_ref()?)?;
        let view = view.clone();
        Some(
            crate::cards::clickable("resume-question")
                .mb_2()
                .text_sm()
                .text_color(crate::theme::link())
                .on_click(move |_, _, cx| {
                    view.update(cx, |view, cx| view.answer_mode(true, cx));
                })
                .child("Question waiting · Resume answering")
                .into_any_element(),
        )
    }

    /// Enter in the answer field goes on, and Esc leaves it for the
    /// options; what it holds belongs to the question on screen.
    pub(super) fn question_events(
        editor: &Entity<Editor>,
        cx: &mut Context<Self>,
    ) -> [Subscription; 2] {
        [
            cx.subscribe(editor, |view, _, e: &EditorEvent, cx| match e {
                _ if !view.answering() => {}
                EditorEvent::Send => view.question_step(1, cx),
                EditorEvent::Queue
                | EditorEvent::Complete
                | EditorEvent::Move(_)
                | EditorEvent::Pasted
                | EditorEvent::EditDraft => {}
                // Esc leaves the field for the options.
                EditorEvent::Interrupt => {
                    view.asking.take_focus = true;
                    cx.notify();
                }
            }),
            cx.observe(editor, |view, editor, cx| {
                let text = editor.read(cx).text().to_string();
                if let Some(draft) = view.asking.draft.as_mut()
                    && let Some(slot) = draft.texts.get_mut(draft.step)
                    && *slot != text
                {
                    *slot = text;
                    // the editor's change redraws this view, its ancestor, which
                    // measures the box again; the transcript stays as drawn.
                    view.panes.box_changed();
                }
            }),
        ]
    }

    /// Starts a draft when a question comes to wait, and drops it once
    /// none waits.
    pub(super) fn sync_question(&mut self, cx: &mut Context<Self>) {
        let waiting = self.transcript.state.question.as_ref();
        let draft = match (waiting, &self.asking.draft) {
            (Some(q), Some(d)) if d.id == q.id => return,
            (Some(q), _) => Some(Draft::new(q)),
            (None, None) => return,
            (None, Some(_)) => None,
        };
        let was_active = self.asking.active;
        self.asking.active = false;
        self.asking.active = draft.is_some()
            && !self.has_local_work(cx)
            && !self.composer_hidden()
            && self.dictation.is_none()
            && self.draft_count() == 0
            && self.submitting.is_none()
            && crate::composer::Mode::of(
                self.editor.read(cx).text(),
                self.transcript
                    .state
                    .planning
                    .as_ref()
                    .is_some_and(|plan| plan.enabled),
                // paused goals still allow automatic questions; presentation does not gate them.
                self.goal_status().filter(|stand| stand.active()),
            ) == crate::composer::Mode::Compose;
        self.asking.take_focus = false;
        if was_active || self.asking.active {
            self.refocus = super::naming::Refocus::Box;
        }
        self.asking.draft = draft;
        self.asking
            .editor
            .update(cx, |editor, cx| editor.set_text("", cx));
    }

    /// Picks an option of the question on screen.
    pub fn pick_option(&mut self, option: usize, cx: &mut Context<Self>) {
        if !self.answering() {
            return;
        }
        let Some(question) = &self.transcript.state.question else {
            return;
        };
        let Some(draft) = self.asking.draft.as_mut().filter(|d| !d.sending) else {
            return;
        };
        if let Some(query) = question.questions.get(draft.step) {
            draft.pick(query, option);
        }
        self.asking.take_focus = true;
        cx.notify();
    }

    /// Letters pick options and the left arrow goes back; submit uses composer actions.
    pub fn question_key(&mut self, e: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = &e.keystroke;
        if key.modifiers.modified() {
            return;
        }
        match key.key.as_str() {
            "left" => self.question_step(-1, cx),
            other => {
                // the typed character, so that letters follow the layout.
                let typed = key.key_char.as_deref().unwrap_or(other);
                if let Some(option) = question::letter_option(typed) {
                    self.pick_option(option, cx);
                }
            }
        }
    }

    /// Moves `delta` questions on; past the last one, sends the answer.
    pub fn question_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if !self.answering() {
            return;
        }
        let Some(question) = &self.transcript.state.question else {
            return;
        };
        let count = question.questions.len();
        let Some(draft) = self.asking.draft.as_mut().filter(|d| !d.sending) else {
            return;
        };
        self.asking
            .editor
            .read(cx)
            .text()
            .clone_into(&mut draft.texts[draft.step]);
        let Some(next) = draft.step.checked_add_signed(delta) else {
            return;
        };
        if next >= count {
            self.send_answer(cx);
            return;
        }
        draft.step = next;
        let text = draft.texts[next].clone();
        self.asking
            .editor
            .update(cx, |editor, cx| editor.set_text(&text, cx));
        self.refocus = super::naming::Refocus::Box;
        self.relayout(false);
        cx.notify();
    }

    /// Sends the draft, taking control first when another client has it;
    /// the form says so.
    fn send_answer(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.asking.draft.as_mut() else {
            return;
        };
        draft.sending = true;
        let answer = ev_protocol::Answer {
            question: draft.id.clone(),
            answers: draft.replies(),
            reason: String::new(),
        };
        self.notice = None;
        let question_id = draft.id.clone();
        let claim = self.takes().is_some();
        self.run(
            claim,
            move |client, session| client.answer(session, &answer),
            move |view, result, _| {
                if view
                    .asking
                    .draft
                    .as_ref()
                    .is_none_or(|draft| draft.id != question_id)
                {
                    return;
                }
                if let Err(err) = result {
                    if let Some(draft) = view.asking.draft.as_mut() {
                        draft.sending = false;
                    }
                    view.failed("send the answer", &err);
                    view.relayout(false);
                }
            },
        );
        self.relayout(false);
        cx.notify();
    }

    /// The form of a question this viewer can answer: one of this session
    /// that waits, in a session that is open.
    pub(super) fn question_form(
        &self,
        key: Key,
        question: &ev_protocol::Question,
    ) -> Option<question::Form<'_>> {
        let state = &self.transcript.state;
        let draft = self.asking.draft.as_ref().filter(|d| d.id == question.id)?;
        if key.call.is_some() || state.closed || state.question.as_ref() != Some(question) {
            return None;
        }
        Some(question::Form {
            draft,
            editor: &self.asking.editor,
            focus: &self.asking.focus,
            takes: self.takes(),
            notice: self.notice.as_deref(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_gui::{AppContext as _, TestAppContext};
    use serde_json::json;

    fn question() -> ev_protocol::Question {
        serde_json::from_value(json!({"id":"q1","call_id":"c1","questions":[
            {"question":"Where should saved text go?","options":[{"title":"Matching session"},{"title":"Scratch draft"}]},
            {"question":"What details should be shown?","multiple":true,"options":[{"title":"Preview"},{"title":"Session"}]}
        ]})).unwrap()
    }

    fn session(cx: &mut TestAppContext, text: &str) -> Entity<SessionView> {
        cx.new(|cx| {
            let mut view = crate::session::closed_view("test", "test", cx);
            view.editor
                .update(cx, |editor, cx| editor.set_text(text, cx));
            view.transcript.state.question = Some(question());
            view.sync_question(cx);
            view
        })
    }

    #[ev_gui::test]
    fn custom_answer_changes_redraw_the_box_not_the_transcript(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut view = crate::session::closed_view("test", "test", cx);
            view.transcript.state.question = Some(question());
            view.sync_question(cx);
            view
        });
        let draw = |cx: &mut ev_gui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
        };
        draw(cx);
        assert!(view.read_with(cx, |view, _| view.answering()));
        let editor = view.read_with(cx, |view, _| view.asking.editor.clone());
        let renders = |cx: &mut ev_gui::VisualTestContext| {
            view.read_with(cx, |view, cx| {
                (
                    view.panes.transcript_renders(cx),
                    view.panes.composer_renders(cx),
                    view.panes.box_height(),
                )
            })
        };
        let (transcript, mut composer, line) = renders(cx);
        for answer in ["w", "wr", "wrapped custom"] {
            editor.update(cx, |editor, cx| editor.set_text(answer, cx));
            draw(cx);
            let now = renders(cx);
            assert_eq!(now.0, transcript, "typing {answer:?} redrew the transcript");
            assert!(now.1 > composer, "typing {answer:?} left the box as drawn");
            composer = now.1;
        }
        // a wrapping answer takes a taller box, which the next frame measures.
        editor.update(cx, |editor, cx| {
            editor.set_text(&"wrapped custom answer ".repeat(30), cx);
        });
        draw(cx);
        let (_, after, height) = renders(cx);
        assert!(after > composer);
        assert!(height > line, "the box kept its one-line height");
        view.read_with(cx, |view, cx| {
            assert_eq!(
                view.asking.draft.as_ref().unwrap().texts[0],
                editor.read(cx).text()
            );
        });
    }

    #[ev_gui::test]
    fn question_mode_preserves_both_drafts_and_does_not_reactivate(cx: &mut TestAppContext) {
        let view = session(cx, "ordinary message");
        view.update(cx, |view, cx| {
            assert!(
                !view.answering(),
                "a question must not replace a message being written"
            );
            view.answer_mode(true, cx);
            assert!(view.answering());
            view.pick_option(0, cx);
            view.asking
                .editor
                .update(cx, |editor, cx| editor.set_text("answer detail", cx));
            view.answer_mode(false, cx);
            assert!(!view.asking.take_focus);
            view.sync_question(cx);
            assert!(!view.answering(), "repeated sync respects Message mode");
            assert_eq!(view.editor.read(cx).text(), "ordinary message");
            assert_eq!(view.asking.editor.read(cx).text(), "answer detail");
            view.answer_mode(true, cx);
            assert_eq!(view.asking.draft.as_ref().unwrap().picks[0], [0]);
            assert_eq!(view.asking.editor.read(cx).text(), "answer detail");
            assert_eq!(view.editor.read(cx).text(), "ordinary message");
        });
    }

    #[ev_gui::test]
    fn question_steps_keep_text_and_choices_until_final_submission(cx: &mut TestAppContext) {
        let view = session(cx, "");
        view.update(cx, |view, cx| {
            assert!(view.answering());
            view.pick_option(1, cx);
            view.asking
                .editor
                .update(cx, |editor, cx| editor.set_text("first answer", cx));
            view.question_step(1, cx);
            assert!(!view.asking.draft.as_ref().unwrap().sending);
            assert_eq!(view.asking.draft.as_ref().unwrap().step, 1);
            assert_eq!(view.asking.editor.read(cx).text(), "");
            view.pick_option(0, cx);
            view.pick_option(1, cx);
            view.asking
                .editor
                .update(cx, |editor, cx| editor.set_text("second answer", cx));
            view.question_step(-1, cx);
            assert_eq!(view.asking.editor.read(cx).text(), "first answer");
            view.question_step(1, cx);
            assert_eq!(view.asking.editor.read(cx).text(), "second answer");
            let replies = view.asking.draft.as_ref().unwrap().replies();
            assert_eq!(replies[0].options, [1]);
            assert_eq!(replies[1].options, [0, 1]);
            assert_eq!(replies[0].text, "first answer");
            assert_eq!(replies[1].text, "second answer");
            view.question_step(1, cx);
            assert!(view.asking.draft.as_ref().unwrap().sending);
            assert!(view.sending.is_empty(), "answers are not ordinary messages");
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(
                !view.asking.draft.as_ref().unwrap().sending,
                "failed send is retryable"
            );
            assert!(view.notice.is_some());
            assert_eq!(
                view.asking.draft.as_ref().unwrap().texts[1],
                "second answer"
            );
        });
    }

    #[ev_gui::test]
    fn removed_replaced_and_closed_questions_cannot_submit_old_answers(cx: &mut TestAppContext) {
        let view = session(cx, "");
        view.update(cx, |view, cx| {
            view.transcript.state.closed = true;
            assert!(!view.answering());
            view.question_step(1, cx);
            assert_eq!(view.asking.draft.as_ref().unwrap().step, 0);
            assert!(view.question_form(Key::top(0, 0), &question()).is_none());
            view.transcript.state.closed = false;
            view.transcript.state.question = None;
            view.sync_question(cx);
            assert!(!view.answering());
            assert!(view.asking.draft.is_none());
            let mut replacement = question();
            replacement.id = "q2".into();
            view.transcript.state.question = Some(replacement);
            view.sync_question(cx);
            assert_eq!(view.asking.draft.as_ref().unwrap().id, "q2");
            assert!(view.question_form(Key::top(0, 0), &question()).is_none());
        });
    }

    #[ev_gui::test]
    fn paused_goal_question_activates_and_closing_restores_goal_presentation(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) =
            cx.add_window_view(|_, cx| crate::session::closed_view("test", "test", cx));
        view.update(cx, |view, cx| {
            view.transcript.state.goal = Some(ev_protocol::Goal {
                status: "paused".into(),
                ..Default::default()
            });
            view.transcript.state.question = Some(question());
            view.sync_question(cx);
            assert!(view.answering());
        });
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("question-composer").is_some());
        view.update(cx, |view, cx| {
            view.transcript.state.question = None;
            view.sync_question(cx);
            view.panes.redraw_box(cx);
        });
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(
            cx.debug_bounds("composer-mode-indicator-GoalPaused")
                .is_some()
        );
    }

    #[ev_gui::test]
    fn question_does_not_interrupt_plan_or_attachment_work(cx: &mut TestAppContext) {
        let view = session(cx, "");
        view.update(cx, |view, cx| {
            view.transcript.state.question = None;
            view.sync_question(cx);
            view.transcript.state.planning = Some(ev_protocol::PlanningState {
                proposal: None,
                enabled: true,
                path: "plan.md".into(),
            });
            view.transcript.state.question = Some(question());
            view.sync_question(cx);
            assert!(!view.answering());
            view.transcript.state.question = None;
            view.sync_question(cx);
            view.transcript.state.planning = None;
            view.attaching.restore(&[ev_protocol::Attachment {
                name: "layout.png".into(),
                ..Default::default()
            }]);
            view.transcript.state.question = Some(question());
            view.sync_question(cx);
            assert!(!view.answering());
        });
    }

    struct Host(Entity<SessionView>);

    impl ev_gui::Render for Host {
        fn render(
            &mut self,
            _: &mut ev_gui::Window,
            cx: &mut Context<Self>,
        ) -> impl ev_gui::IntoElement {
            use ev_gui::{ParentElement, Styled, prelude::*};
            ev_gui::div()
                .on_action(
                    cx.listener(|host, action: &super::super::FindFeed, window, cx| {
                        host.0
                            .update(cx, |view, cx| view.find_feed(action, window, cx));
                    }),
                )
                .size_full()
                .child(self.0.clone())
        }
    }

    #[ev_gui::test]
    fn question_composer_fits_short_windows_and_routes_keyboard_to_visible_editor(
        cx: &mut TestAppContext,
    ) {
        use ev_gui::{Focusable as _, px, size};
        cx.update(|cx| {
            crate::shortcuts::init(cx);
            let mut panes = crate::layout::Panes::of(cx);
            panes.inspector_open = false;
            cx.set_global(panes);
        });
        let view = session(cx, "message to preserve");
        view.update(cx, |view, cx| {
            view.replayed = true;
            view.answer_mode(true, cx);
        });
        let (_, cx) = cx.add_window_view(|_, _| Host(view.clone()));
        for width in [360., 800.] {
            cx.simulate_resize(size(px(width), px(600.)));
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
            let shell = cx.debug_bounds("question-composer").unwrap();
            let context = cx.debug_bounds("question-context").unwrap();
            let actions = cx.debug_bounds("question-actions").unwrap();
            assert!(shell.top() >= px(0.), "{shell:?}");
            assert!(actions.bottom() < px(600.), "{actions:?}");
            assert!(context.bottom() <= actions.top());
            for selector in ["question-option-0", "question-option-1"] {
                let row = cx.debug_bounds(selector).unwrap();
                assert!(row.size.width > px(200.), "{row:?}");
                assert!(row.right() <= shell.right());
                assert!(row.size.height < px(90.), "{row:?}");
            }
        }
        cx.update(|window, cx| view.read_with(cx, |view, cx| view.focus_box(window, cx)));
        cx.simulate_keystrokes("a b left");
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert_eq!(view.asking.editor.read(cx).text(), "ab");
            assert_eq!(
                view.asking.draft.as_ref().unwrap().picks[0],
                [] as [usize; 0]
            );
            assert_eq!(view.asking.draft.as_ref().unwrap().step, 0);
            assert_eq!(view.editor.read(cx).text(), "message to preserve");
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        cx.simulate_keystrokes("b");
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.asking.draft.as_ref().unwrap().picks[0], [1]);
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.asking.draft.as_ref().unwrap().step, 1);
            assert!(!view.asking.draft.as_ref().unwrap().sending);
        });
        view.update(cx, |view, cx| view.answer_mode(false, cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear();
            view.read_with(cx, |view, cx| {
                assert!(view.editor.read(cx).focus_handle(cx).is_focused(window));
            });
        });
        view.read_with(cx, |view, _| assert!(!view.answering()));
        assert!(cx.debug_bounds("composer-field").is_some());
    }

    #[ev_gui::test]
    fn question_editor_respects_rebound_and_unbound_composer_keys(cx: &mut TestAppContext) {
        use ev_gui::KeyBinding;
        let view = session(cx, "");
        let (_, cx) = cx.add_window_view(|_, _| Host(view.clone()));
        cx.run_until_parked();
        cx.update(|window, cx| {
            cx.clear_key_bindings();
            cx.bind_keys(crate::editor::bindings());
            cx.bind_keys([
                KeyBinding::new(
                    "ctrl-enter",
                    crate::editor::Send,
                    Some("Editor && Composer"),
                ),
                KeyBinding::new("ctrl-j", crate::editor::Newline, Some("Editor && Composer")),
                KeyBinding::new(
                    "ctrl-k",
                    crate::editor::Interrupt,
                    Some("Editor && Composer"),
                ),
            ]);
            view.read_with(cx, |view, cx| view.focus_box(window, cx));
        });
        cx.simulate_keystrokes("a enter shift-enter");
        view.read_with(cx, |view, _| {
            assert_eq!(view.asking.draft.as_ref().unwrap().step, 0);
        });
        view.update(cx, |view, cx| {
            view.asking
                .editor
                .update(cx, |editor, cx| editor.set_text("a", cx));
        });
        cx.simulate_keystrokes("ctrl-j b");
        view.read_with(cx, |view, cx| {
            assert_eq!(view.asking.editor.read(cx).text(), "a\nb");
        });
        cx.simulate_keystrokes("ctrl-enter");
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        view.read_with(cx, |view, _| {
            assert_eq!(view.asking.draft.as_ref().unwrap().step, 1);
        });
        // unbinding submit must remove keyboard submission on the final step too.
        cx.update(|window, cx| {
            cx.clear_key_bindings();
            cx.bind_keys(crate::editor::bindings());
            cx.bind_keys([KeyBinding::new(
                "ctrl-k",
                crate::editor::Interrupt,
                Some("Editor && Composer"),
            )]);
            view.read_with(cx, |view, cx| view.focus_box(window, cx));
        });
        cx.simulate_keystrokes("enter ctrl-enter cmd-enter escape");
        view.read_with(cx, |view, _| {
            assert!(!view.asking.draft.as_ref().unwrap().sending);
            assert!(view.notice.is_none());
        });
        cx.simulate_keystrokes("ctrl-k");
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear();
            view.read_with(cx, |view, _| assert!(view.asking.focus.is_focused(window)));
        });
        cx.simulate_keystrokes("ctrl-k");
        cx.update(|window, cx| {
            use ev_gui::Focusable as _;
            view.read_with(cx, |view, cx| {
                assert!(
                    view.asking
                        .editor
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
                );
            });
        });
    }

    #[ev_gui::test]
    fn failed_answer_for_replaced_question_does_not_touch_new_draft(cx: &mut TestAppContext) {
        let view = session(cx, "");
        view.update(cx, |view, cx| {
            view.question_step(1, cx);
            view.question_step(1, cx);
            assert!(view.asking.draft.as_ref().unwrap().sending);
            let mut replacement = question();
            replacement.id = "q2".into();
            view.transcript.state.question = Some(replacement);
            view.sync_question(cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let draft = view.asking.draft.as_ref().unwrap();
            assert_eq!(draft.id, "q2");
            assert!(!draft.sending);
            assert!(view.notice.is_none());
            assert!(draft.texts.iter().all(String::is_empty));
        });
    }

    #[ev_gui::test]
    fn long_question_and_multiline_answer_keep_actions_visible(cx: &mut TestAppContext) {
        use ev_gui::{px, size};
        cx.update(|cx| {
            let mut panes = crate::layout::Panes::of(cx);
            panes.inspector_open = false;
            cx.set_global(panes);
        });
        let view = session(cx, "");
        view.update(cx, |view, cx| {
            view.replayed = true;
            let query = &mut view.transcript.state.question.as_mut().unwrap().questions[0];
            query.question = "A long question that must wrap without hiding the input or submit action. ".repeat(5);
            for option in &mut query.options {
                option.title = "A long option title with enough words to wrap across lines".into();
                option.description = "Supporting detail that should scroll with the question, not push the answer off screen. ".repeat(5);
            }
            view.asking.editor.update(cx, |editor, cx| editor.set_text(&"answer line\n".repeat(30), cx));
            view.notice = Some("Could not send the answer. Try again.".into());
        });
        let (_, cx) = cx.add_window_view(|_, _| Host(view.clone()));
        cx.simulate_resize(size(px(420.), px(480.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        let shell = cx.debug_bounds("question-composer").unwrap();
        let context = cx.debug_bounds("question-context").unwrap();
        let actions = cx.debug_bounds("question-actions").unwrap();
        assert!(shell.top() >= px(0.), "{shell:?}");
        assert!(context.size.height <= px(154.), "{context:?}");
        assert!(actions.bottom() < px(480.), "{actions:?}");
        assert!(actions.top() > context.bottom());
    }

    #[ev_gui::test]
    fn question_option_focus_respects_rebound_and_unbound_send(cx: &mut TestAppContext) {
        use ev_gui::KeyBinding;
        let view = session(cx, "");
        let (_, cx) = cx.add_window_view(|_, _| Host(view.clone()));
        cx.run_until_parked();
        cx.update(|_, cx| {
            cx.clear_key_bindings();
            cx.bind_keys(crate::editor::bindings());
            cx.bind_keys([KeyBinding::new(
                "ctrl-enter",
                crate::editor::Send,
                Some("Editor && Composer"),
            )]);
        });
        view.update(cx, |view, cx| view.pick_option(0, cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        cx.simulate_keystrokes("enter");
        view.read_with(cx, |view, _| {
            assert_eq!(view.asking.draft.as_ref().unwrap().step, 0);
        });
        cx.simulate_keystrokes("ctrl-enter");
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.asking.draft.as_ref().unwrap().step, 1);
        });
        cx.update(|_, cx| {
            cx.clear_key_bindings();
            cx.bind_keys(crate::editor::bindings());
        });
        view.update(cx, |view, cx| view.pick_option(0, cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        cx.simulate_keystrokes("enter ctrl-enter");
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(!view.asking.draft.as_ref().unwrap().sending);
            assert!(
                view.notice.is_none(),
                "unbound Send must not make an answer request"
            );
        });
    }

    #[ev_gui::test]
    fn question_find_works_from_answer_and_option_focus(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.bind_keys(crate::editor::bindings());
            cx.bind_keys(super::super::search_bindings());
        });
        let view = session(cx, "preserved message");
        view.update(cx, |view, cx| {
            view.replayed = true;
            view.answer_mode(true, cx);
            view.asking
                .editor
                .update(cx, |editor, cx| editor.set_text("preserved answer", cx));
        });
        let (_, cx) = cx.add_window_view(|_, _| Host(view.clone()));
        for options in [false, true] {
            cx.run_until_parked();
            cx.update(|window, cx| {
                view.read_with(cx, |view, cx| {
                    if options {
                        view.asking.focus.focus(window);
                    } else {
                        view.focus_box(window, cx);
                    }
                });
            });
            cx.simulate_keystrokes("cmd-f");
            cx.run_until_parked();
            view.read_with(cx, |view, cx| {
                assert!(
                    view.feed_search.is_some(),
                    "Find should work with options={options}"
                );
                assert_eq!(view.editor.read(cx).text(), "preserved message");
                assert_eq!(view.asking.editor.read(cx).text(), "preserved answer");
            });
            view.update(cx, SessionView::leave_feed_search);
        }
    }
}
