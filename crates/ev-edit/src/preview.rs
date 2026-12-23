//! The read-only view of source.
//!
//! [`Preview`] is an [`Editor`] that cannot change its text: the same
//! gutter, colors, wrapping, selection, copy and find (Cmd-F, `/`, `n`), and
//! the motions of NORMAL mode, with every command that edits ignored and a
//! footer that says `PREVIEW`. It shows the text it is given, so an editor
//! and its preview can show the same unsaved draft: give the preview
//! [`Editor::text`] when the draft changes.

use ev_ui::{Id, PaintCx, Ui};

use crate::editor::{EditEnv, Editor};

/// The message to show when `source` cannot be previewed as Markdown.
pub fn markdown_unavailable(reason: &str) -> String {
    format!("Preview unavailable: {reason}. Use Edit.")
}

/// A read-only, highlighted view of source with line numbers.
pub struct Preview {
    editor: Editor,
}

impl Preview {
    /// An empty preview; `id` names its text area.
    pub fn new(id: Id, env: EditEnv) -> Self {
        let mut editor = Editor::new(id, env);
        editor.set_read_only(true);
        Self { editor }
    }

    /// Shows `text` as the file at `path`, scrolled to the top.
    pub fn set_source(&mut self, path: &str, text: &str) {
        self.editor.open(path, text, None, 1);
    }

    /// Handles input and declares the preview; see [`Editor::show`].
    pub fn show(&mut self, ui: &mut Ui) {
        self.editor.show(ui);
    }

    /// Draws the preview; see [`Editor::paint`].
    pub fn paint(&mut self, cx: &mut PaintCx) {
        self.editor.paint(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_messages_are_the_products() {
        assert_eq!(
            markdown_unavailable("document exceeds 40000 lines"),
            "Preview unavailable: document exceeds 40000 lines. Use Edit."
        );
    }
}
