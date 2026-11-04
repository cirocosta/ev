//! correlate physical typing with native commits, never clipboard or IME input.
use super::FileEditor;
use ev_gui::{Context, KeyDownEvent, Subscription, Window};
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_millis(200);

pub(super) struct Candidate {
    cursor: usize,
    revision: u64,
    time: Instant,
    _blur: Subscription,
    _activation: Subscription,
    _keys: Subscription,
}

impl FileEditor {
    pub(super) fn reset_insert_escape(&mut self) {
        self.insert_key = None;
        self.insert_escape = None;
    }

    pub(super) fn insert_key_down(&mut self, event: &KeyDownEvent) {
        self.insert_key = None;
        let modifiers = event.keystroke.modifiers;
        let plain = !event.is_held && modifiers == ev_gui::Modifiers::default();
        let key = event.keystroke.key_char.as_deref();
        if self.buffer.insert && self.selected.is_empty() && self.marked.is_none() && plain {
            self.insert_key = match key {
                Some("k") => Some("k"),
                Some("j") => Some("j"),
                _ => None,
            };
        }
        if self.insert_key != Some("j") {
            self.insert_escape = None;
        }
    }

    pub(super) fn finish_insert_escape(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(candidate) = self.insert_escape.take() else {
            return false;
        };
        if candidate.cursor != self.cursor()
            || candidate.revision != self.buffer.revision()
            || cx
                .background_executor()
                .now()
                .duration_since(candidate.time)
                > WINDOW
        {
            return false;
        }
        // remove exactly the typed ASCII k, not the preceding grapheme.
        let at = candidate.cursor - 1;
        self.buffer.splice(at..candidate.cursor, "");
        self.selected = at..at;
        cx.emit(super::FileEditorEvent::Changed);
        self.sync_command("escape", cx);
        true
    }

    pub(super) fn remember_insert_k(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = cx.weak_entity();
        // bound actions can bypass the document's key listener entirely.
        let keys = cx.intercept_keystrokes(move |event, _, cx| {
            if event.keystroke.key_char.as_deref() != Some("j")
                || event.keystroke.modifiers != ev_gui::Modifiers::default()
            {
                let _ = editor.update(cx, |editor, _| editor.reset_insert_escape());
            }
        });
        self.insert_escape = Some(Candidate {
            _keys: keys,
            cursor: self.cursor(),
            revision: self.buffer.revision(),
            time: cx.background_executor().now(),
            _blur: cx.on_blur(&self.focus, window, |editor, _, _| {
                editor.reset_insert_escape();
            }),
            _activation: cx.observe_window_activation(window, |editor, _, _| {
                editor.reset_insert_escape();
            }),
        });
    }
}
