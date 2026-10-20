//! Reversible, generation-pinned draft edits, never session history.
use super::{Context, Editor, Range};

pub(super) struct Transaction {
    generation: u64,
    original: String,
    selected: Range<usize>,
    reversed: bool,
    provisional: Range<usize>,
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
        self.text
            .replace_range(transaction.provisional.clone(), text);
        transaction.provisional.end = transaction.provisional.start + text.len();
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

    pub(super) fn provisional_range(&self) -> Option<&Range<usize>> {
        self.dictation
            .as_ref()
            .map(|t| &t.provisional)
            .or(self.marked.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AppContext;

    #[test]
    fn unicode_reversed_selection_rolls_back_exactly_and_stale_frames_do_nothing() {
        let mut cx = gpui::TestAppContext::single();
        cx.new(|cx| {
            let mut editor = Editor::new("", cx);
            editor.set_text("a\u{1f600} cafe\u{301}!", cx);
            editor.selected = 1..5;
            editor.reversed = true;
            assert!(editor.begin_dictation(1, cx));
            editor.preview_dictation(1, "世界", cx);
            assert_eq!(editor.text(), "a世界 cafe\u{301}!");
            editor.preview_dictation(1, "bonjour", cx);
            assert_eq!(editor.text(), "abonjour cafe\u{301}!");
            editor.move_to(0, cx);
            assert_eq!(editor.selected, 8..8);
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
    fn programmatic_replacement_invalidates_transaction_and_final_is_editable() {
        let mut cx = gpui::TestAppContext::single();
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
