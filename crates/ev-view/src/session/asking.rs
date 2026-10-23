//! Answering the question that waits: the draft the reader writes, its
//! keys, and sending it.

use ev_protocol::{Entry, Item};
use gpui::{Context, Entity, KeyDownEvent, Subscription};

use super::rows::Row;
use super::{Key, SessionView};
use crate::editor::{Editor, EditorEvent};
use crate::question::{self, Draft};
impl SessionView {
    /// Enter in the answer field goes on, and Esc leaves it for the
    /// options; what it holds belongs to the question on screen.
    pub(super) fn question_events(
        editor: &Entity<Editor>,
        cx: &mut Context<Self>,
    ) -> [Subscription; 2] {
        [
            cx.subscribe(editor, |view, _, e: &EditorEvent, cx| match e {
                EditorEvent::Send | EditorEvent::Queue => view.question_step(1, cx),
                EditorEvent::Complete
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
                    view.relayout(false);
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
        self.asking.take_focus = draft.is_some() && self.presentation.focused;
        self.asking.draft = draft;
        self.asking
            .editor
            .update(cx, |editor, cx| editor.set_text("", cx));
    }

    /// Picks an option of the question on screen.
    pub fn pick_option(&mut self, option: usize, cx: &mut Context<Self>) {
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

    /// Letters pick options, Enter goes to the next question or sends,
    /// and the left arrow goes back.
    pub fn question_key(&mut self, e: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = &e.keystroke;
        if key.modifiers.modified() {
            return;
        }
        match key.key.as_str() {
            "enter" => self.question_step(1, cx),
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
        let Some(question) = &self.transcript.state.question else {
            return;
        };
        let count = question.questions.len();
        let Some(draft) = self.asking.draft.as_mut().filter(|d| !d.sending) else {
            return;
        };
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
        self.asking.take_focus = true;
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
        let claim = self.takes().is_some();
        self.run(
            claim,
            move |client, session| client.answer(session, &answer),
            |view, result, _| {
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
        })
    }

    /// What the reader did in the form of a waiting question that changes
    /// its height; zero for other rows.
    pub(super) fn draft_shape(&self, row: Row) -> u64 {
        let (Row::Item(entry, item), Some(draft)) = (row, &self.asking.draft) else {
            return 0;
        };
        match self.transcript.entries.get(entry) {
            Some(Entry::Turn(turn)) => match turn.items.get(item) {
                Some(Item::Question {
                    question,
                    answer: None,
                    ..
                }) if question.id == draft.id => draft.shape() << 2,
                _ => 0,
            },
            _ => 0,
        }
    }
}
