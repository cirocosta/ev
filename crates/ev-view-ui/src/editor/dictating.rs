//! Reversible, generation-pinned draft edits, never session history.
use super::{Context, Editor, Range};

pub(super) struct Transaction {
    generation: u64,
    original: String,
    selected: Range<usize>,
    reversed: bool,
    provisional: Range<usize>,
    has_speech: bool,
}

impl Editor {
    pub fn begin_dictation(&mut self, generation: u64, cx: &mut Context<Self>) -> bool {
        if self.dictation.is_some()
            || self.marked.is_some()
            || matches!(self.editing, super::Editing::Disabled)
        {
            return false;
        }
        self.dictation = Some(Transaction {
            generation,
            original: self.text.clone(),
            selected: self.selected.clone(),
            reversed: self.reversed,
            provisional: self.selected.clone(),
            has_speech: false,
        });
        self.selecting = false;
        self.suggesting = false;
        cx.notify();
        true
    }

    pub fn dictation_is(&self, generation: u64) -> bool {
        self.dictation
            .as_ref()
            .is_some_and(|t| t.generation == generation)
    }

    /// Programmatic draft stacking must not preserve provisional words.
    pub fn draft_text(&self) -> &str {
        self.dictation.as_ref().map_or(&self.text, |t| &t.original)
    }

    pub fn preview_dictation(&mut self, generation: u64, text: &str, cx: &mut Context<Self>) {
        let Some(transaction) = self
            .dictation
            .as_mut()
            .filter(|t| t.generation == generation)
        else {
            return;
        };
        // words go in as words: a space joins them to a word before the
        // cursor and to one after it.
        let start = transaction.provisional.start;
        let before = self.text[..start].chars().next_back();
        let after = self.text[transaction.provisional.end..].chars().next();
        let lead = !text.is_empty()
            && before.is_some_and(|c| !c.is_whitespace())
            && !text.starts_with(char::is_whitespace);
        let trail = !text.is_empty()
            && after.is_some_and(char::is_alphanumeric)
            && !text.ends_with(char::is_whitespace);
        let words = format!(
            "{}{text}{}",
            if lead { " " } else { "" },
            if trail { " " } else { "" }
        );
        self.text
            .replace_range(transaction.provisional.clone(), &words);
        transaction.provisional.end = start + words.len();
        transaction.has_speech = !text.trim().is_empty();
        self.selected = transaction.provisional.end..transaction.provisional.end;
        self.reversed = false;
        self.revision += 1;
        cx.notify();
    }

    pub fn finish_dictation(&mut self, generation: u64, text: &str, cx: &mut Context<Self>) {
        if !self.dictation_is(generation) {
            return;
        }
        if text.is_empty() {
            self.cancel_dictation(cx);
            return;
        }
        self.preview_dictation(generation, text, cx);
        self.dictation = None;
        cx.notify();
    }

    /// Keeps captured speech editable after a failure, never as sent input.
    /// Without speech, restore the selection instead of deleting its text.
    pub fn recover_dictation(&mut self, generation: u64, cx: &mut Context<Self>) -> bool {
        let Some(transaction) = self
            .dictation
            .as_ref()
            .filter(|t| t.generation == generation)
        else {
            return false;
        };
        if !transaction.has_speech {
            self.cancel_dictation(cx);
            return false;
        }
        self.dictation = None;
        cx.notify();
        true
    }

    pub fn cancel_dictation(&mut self, cx: &mut Context<Self>) {
        let Some(transaction) = self.dictation.take() else {
            return;
        };
        self.text = transaction.original;
        self.selected = transaction.selected;
        self.reversed = transaction.reversed;
        self.revision += 1;
        cx.notify();
    }

    /// The uncommitted dictation or input-method text, if composition is active.
    pub fn provisional_range(&self) -> Option<&Range<usize>> {
        self.dictation
            .as_ref()
            .map(|t| &t.provisional)
            .or(self.marked.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_gui::AppContext;

    #[test]
    fn unicode_reversed_selection_rolls_back_exactly_and_stale_frames_do_nothing() {
        let mut cx = ev_gui::TestAppContext::single();
        cx.new(|cx| {
            let mut editor = Editor::new("", cx);
            editor.set_text("a\u{1f600} cafe\u{301}!", cx);
            editor.selected = 1..5;
            editor.reversed = true;
            assert!(editor.begin_dictation(1, cx));
            editor.preview_dictation(1, "世界", cx);
            assert_eq!(editor.text(), "a 世界 cafe\u{301}!");
            editor.preview_dictation(1, "bonjour", cx);
            assert_eq!(editor.text(), "a bonjour cafe\u{301}!");
            editor.move_to(0, cx);
            assert_eq!(editor.selected, 9..9);
            editor.cancel_dictation(cx);
            assert_eq!(editor.text(), "a\u{1f600} cafe\u{301}!");
            assert_eq!(editor.selected, 1..5);
            assert!(editor.reversed);
            assert!(editor.begin_dictation(2, cx));
            editor.finish_dictation(1, "late", cx);
            assert!(editor.dictation_is(2));
            editor.finish_dictation(2, "", cx);
            assert_eq!(editor.selected, 1..5);
            assert!(editor.reversed);
            editor
        });
    }

    #[test]
    fn failure_keeps_unicode_preview_editable_and_rejects_stale_updates() {
        let mut cx = ev_gui::TestAppContext::single();
        cx.new(|cx| {
            let mut editor = Editor::new("", cx);
            editor.set_text("a\u{1f600} cafe\u{301}!", cx);
            editor.selected = 1..5;
            editor.reversed = true;
            assert!(editor.begin_dictation(2, cx));
            editor.preview_dictation(2, "世界", cx);
            assert!(!editor.recover_dictation(1, cx));
            assert!(editor.dictation_is(2));
            assert!(editor.recover_dictation(2, cx));
            assert_eq!(editor.text(), "a 世界 cafe\u{301}!");
            assert_eq!(editor.draft_text(), editor.text());
            assert!(editor.provisional_range().is_none());
            assert_eq!(editor.selected, 8..8);
            editor.move_to(0, cx);
            assert_eq!(editor.selected, 0..0, "recovery unlocks editing");
            editor.preview_dictation(2, "late", cx);
            editor.finish_dictation(2, "late final", cx);
            assert_eq!(editor.text(), "a 世界 cafe\u{301}!");
            editor
        });
    }

    #[test]
    fn failure_without_current_speech_restores_original_selection() {
        let mut cx = ev_gui::TestAppContext::single();
        cx.new(|cx| {
            let mut editor = Editor::new("", cx);
            for preview in [None, Some(""), Some(" \n ")] {
                editor.set_text("a\u{1f600} cafe\u{301}!", cx);
                editor.selected = 1..5;
                editor.reversed = true;
                assert!(editor.begin_dictation(1, cx));
                if let Some(text) = preview {
                    // an empty revision can retract earlier recognized speech.
                    editor.preview_dictation(1, "earlier words", cx);
                    editor.preview_dictation(1, text, cx);
                }
                assert!(!editor.recover_dictation(1, cx));
                assert_eq!(editor.text(), "a\u{1f600} cafe\u{301}!");
                assert_eq!(editor.selected, 1..5);
                assert!(editor.reversed);
                assert!(editor.provisional_range().is_none());
            }
            editor
        });
    }

    #[test]
    fn spoken_words_are_spaced_from_the_words_around_them() {
        let mut cx = ev_gui::TestAppContext::single();
        cx.new(|cx| {
            let mut editor = Editor::new("", cx);
            editor.set_text("Keep thisand that", cx);
            editor.selected = 9..9;
            assert!(editor.begin_dictation(1, cx));
            editor.preview_dictation(1, "please", cx);
            assert_eq!(editor.text(), "Keep this please and that");
            editor.preview_dictation(1, "please add", cx);
            assert_eq!(editor.text(), "Keep this please add and that");
            editor.finish_dictation(1, "Please add.", cx);
            assert_eq!(editor.text(), "Keep this Please add. and that");
            editor.set_text("Ends with space ", cx);
            assert!(editor.begin_dictation(2, cx));
            editor.preview_dictation(2, "words", cx);
            assert_eq!(editor.text(), "Ends with space words");
            editor
        });
    }

    #[test]
    fn programmatic_replacement_invalidates_transaction_and_final_is_editable() {
        let mut cx = ev_gui::TestAppContext::single();
        cx.new(|cx| {
            let mut editor = Editor::new("", cx);
            editor.set_text("draft", cx);
            assert!(editor.begin_dictation(1, cx));
            editor.preview_dictation(1, "temporary", cx);
            assert_eq!(editor.draft_text(), "draft");
            editor.set_text("restored failed send\ndraft", cx);
            editor.finish_dictation(1, "late", cx);
            assert_eq!(editor.text(), "restored failed send\ndraft");
            assert!(editor.begin_dictation(2, cx));
            editor.finish_dictation(2, " final", cx);
            assert_eq!(editor.text(), "restored failed send\ndraft final");
            assert!(editor.provisional_range().is_none());
            editor.marked = Some(0..1);
            assert!(!editor.begin_dictation(3, cx));
            editor
        });
    }
}
