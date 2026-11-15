//! The file preview: what a file is, and the read-only view of source.
//!
//! # What the application routes
//!
//! [`classify`] decides, from a file's name and bytes, what shows it:
//!
//! | [`PreviewKind`] | Shown by |
//! | --- | --- |
//! | `Source` | [`Preview`]: highlighted source with line numbers |
//! | `Markdown` | the application: the feed's block model draws it ([`markdown_preflight`] gives the product's limits) |
//! | `Image` | the application: PNG, JPEG, GIF and WebP |
//! | `Binary`, `TooLarge` | nothing: [`unavailable`] says why |
//!
//! The editor accepts UTF-8 text of at most 1 MiB ([`MAX_TEXT_BYTES`]); a
//! larger or binary file does not open in either view, and the message is the
//! server's: `file must be UTF-8 text of at most 1 MB`. A Markdown file
//! has its own limits, from the product: 256 KiB, 4000 lines, and nesting of
//! 32 levels ([`markdown_preflight`]); over them the preview says
//! `Preview unavailable: <reason>. Use Edit.`
//!
//! # The widget
//!
//! [`Preview`] is an [`Editor`] that cannot change its text: the same
//! gutter, colors, wrapping, selection, copy and find (Cmd-F, `/`, `n`), and
//! the motions of NORMAL mode, with every command that edits ignored and a
//! footer that says `PREVIEW`. It shows the text it is given, so an editor
//! and its preview can show the same unsaved draft: give the preview
//! [`Editor::text`] when the draft changes.

use ev_ui::{Id, PaintCx, Ui};

use crate::editor::{EditEnv, Editor, EditorResponse};

/// The most text, in bytes, that the editor and the source preview accept.
pub const MAX_TEXT_BYTES: usize = 1 << 20;
/// The most a Markdown document may weigh for the rendered preview.
pub const MARKDOWN_MAX_BYTES: usize = 256 * 1024;
/// The most lines a Markdown document may have for the rendered preview.
pub const MARKDOWN_MAX_LINES: usize = 4000;
/// The deepest nesting (quotes, or indentation in half levels) the rendered
/// preview draws.
pub const MARKDOWN_MAX_DEPTH: usize = 32;

/// What shows a file.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PreviewKind {
    /// Text: [`Preview`] shows it.
    Source,
    /// A `.md` or `.markdown` file: the application renders it.
    Markdown,
    /// PNG, JPEG, GIF or WebP: the application shows the picture.
    Image,
    /// Not UTF-8 text.
    Binary,
    /// Text over [`MAX_TEXT_BYTES`].
    TooLarge,
}

/// What shows the file named `path` with contents `bytes`.
pub fn classify(path: &str, bytes: &[u8]) -> PreviewKind {
    let extension = path
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" => return PreviewKind::Image,
        "md" | "markdown" => return PreviewKind::Markdown,
        _ => {}
    }
    if bytes.len() > MAX_TEXT_BYTES {
        return PreviewKind::TooLarge;
    }
    if bytes.contains(&0) || std::str::from_utf8(bytes).is_err() {
        return PreviewKind::Binary;
    }
    PreviewKind::Source
}

/// Why a kind has no preview, in the product's words; `None` for kinds
/// that have one.
pub fn unavailable(kind: PreviewKind) -> Option<&'static str> {
    match kind {
        PreviewKind::Binary | PreviewKind::TooLarge => {
            Some("Preview unavailable: file must be UTF-8 text of at most 1 MB.")
        }
        _ => None,
    }
}

/// The product's limits on a Markdown document before it is parsed:
/// `Err` holds the reason, to show as `Preview unavailable: <reason>. Use
/// Edit.`.
pub fn markdown_preflight(source: &str) -> Result<(), String> {
    if source.len() > MARKDOWN_MAX_BYTES {
        return Err("document exceeds 256 KiB".into());
    }
    if source.lines().count() > MARKDOWN_MAX_LINES {
        return Err("document exceeds 4000 lines".into());
    }
    // front matter is metadata, not nesting
    let body = source
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .map_or(source, |(_, body)| body);
    for line in body.lines() {
        let mut indent = 0;
        let mut quotes = 0;
        for c in line.chars().take_while(|c| c.is_whitespace() || *c == '>') {
            if c == '>' {
                quotes += 1;
            } else {
                indent += if c == '\t' { 4 } else { 1 };
            }
        }
        if quotes > MARKDOWN_MAX_DEPTH || indent > MARKDOWN_MAX_DEPTH * 2 {
            return Err("nesting exceeds preview limits".into());
        }
    }
    Ok(())
}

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

    /// The underlying editor, for scripts and tests.
    pub fn editor(&self) -> &Editor {
        &self.editor
    }

    /// The underlying editor, mutably.
    pub fn editor_mut(&mut self) -> &mut Editor {
        &mut self.editor
    }

    /// Handles input and declares the preview; see [`Editor::show`].
    pub fn show(&mut self, ui: &mut Ui) -> EditorResponse {
        self.editor.show(ui)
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
    fn files_are_classified_by_name_and_bytes() {
        assert_eq!(classify("a.rs", b"fn main() {}"), PreviewKind::Source);
        assert_eq!(classify("README.md", b"# hi"), PreviewKind::Markdown);
        assert_eq!(classify("x.MARKDOWN", b""), PreviewKind::Markdown);
        for name in ["a.png", "a.JPG", "a.jpeg", "a.gif", "a.webp"] {
            assert_eq!(classify(name, &[0, 1, 2]), PreviewKind::Image, "{name}");
        }
        assert_eq!(classify("a.bin", &[0, 1, 2]), PreviewKind::Binary);
        assert_eq!(classify("a.txt", &[0xff, 0xfe, b'a']), PreviewKind::Binary);
        let big = vec![b'a'; MAX_TEXT_BYTES + 1];
        assert_eq!(classify("a.txt", &big), PreviewKind::TooLarge);
        assert_eq!(
            classify("a.txt", &big[..MAX_TEXT_BYTES]),
            PreviewKind::Source
        );
        assert_eq!(classify("noextension", b"text"), PreviewKind::Source);
    }

    #[test]
    fn the_messages_are_the_products() {
        assert_eq!(
            unavailable(PreviewKind::Binary),
            Some("Preview unavailable: file must be UTF-8 text of at most 1 MB.")
        );
        assert_eq!(
            unavailable(PreviewKind::TooLarge),
            unavailable(PreviewKind::Binary)
        );
        assert_eq!(unavailable(PreviewKind::Source), None);
        assert_eq!(
            markdown_unavailable("document exceeds 4000 lines"),
            "Preview unavailable: document exceeds 4000 lines. Use Edit."
        );
    }

    #[test]
    fn markdown_limits() {
        assert_eq!(markdown_preflight("# fine\n\ntext\n"), Ok(()));
        let big = "a".repeat(MARKDOWN_MAX_BYTES + 1);
        assert_eq!(
            markdown_preflight(&big),
            Err("document exceeds 256 KiB".into())
        );
        let tall = "a\n".repeat(MARKDOWN_MAX_LINES + 1);
        assert_eq!(
            markdown_preflight(&tall),
            Err("document exceeds 4000 lines".into())
        );
        let deep = format!("{}x\n", ">".repeat(MARKDOWN_MAX_DEPTH + 1));
        assert_eq!(
            markdown_preflight(&deep),
            Err("nesting exceeds preview limits".into())
        );
        let ok = format!("{}x\n", ">".repeat(MARKDOWN_MAX_DEPTH));
        assert_eq!(markdown_preflight(&ok), Ok(()));
        let indented = format!("{}x\n", " ".repeat(MARKDOWN_MAX_DEPTH * 2 + 1));
        assert!(markdown_preflight(&indented).is_err());
        // front matter is not nesting
        assert_eq!(markdown_preflight("---\ntitle: a\n---\n# x\n"), Ok(()));
    }
}
