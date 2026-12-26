//! The document: the buffer, the cursor, the mode, and what keys and text
//! from the input method do to them. It knows nothing about drawing, so a
//! test types into it and reads the text back.
//!
//! # Modes
//!
//! The editor opens in NORMAL mode, where keys are Vim commands (see
//! [`crate::vim`]); `i`, `a`, `o` and their capitals enter INSERT mode,
//! where typing inserts and Esc returns. `v`, `V` and Ctrl-V enter the three
//! VISUAL modes. The arrow keys, Alt and Cmd combinations, Shift-selection
//! and the Cmd shortcuts work in every mode and make a *native* selection:
//! a range from an anchor to the cursor that typing replaces.
//!
//! # Keys and text
//!
//! The host sends typed text as [`TextEvent`]s only while an input method
//! is on, and as `Key` events with their character otherwise. The editor
//! turns the input method on in INSERT mode and with a native selection, so
//! dead keys and composition work where text is typed, and leaves it off in
//! NORMAL and VISUAL mode, where every character is a command.
//!
//! # Undo
//!
//! One Vim command is one undo step; so is everything typed from entering
//! INSERT mode to leaving it ([`crate::buffer`]). A composition lives in
//! the text, between the text before and after it, and is part of the open
//! step, so cancelling it removes exactly what it put there.
//!
//! The Vim grammar is in `vim.rs`.

use std::ops::Range;
use std::time::Duration;

use ev_host::{Key, KeyEvent, TextEvent, Time};

use crate::buffer::{Buffer, Eol, SaveToken};
use crate::find::Find;
use crate::grid::LineMap;

/// How long after a `k` a `j` still leaves INSERT mode.
pub const ESCAPE_WINDOW: Duration = Duration::from_millis(200);

/// The three VISUAL modes.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum VisualKind {
    /// `v`.
    Char,
    /// `V`.
    Line,
    /// Ctrl-V.
    Block,
}

/// The editor's mode.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Keys are commands.
    Normal,
    /// Typing inserts.
    Insert,
    /// Keys are commands on a selection.
    Visual(VisualKind),
}

impl Mode {
    /// The footer's name for the mode.
    pub fn label(self) -> &'static str {
        match self {
            Mode::Normal => "NORMAL",
            Mode::Insert => "INSERT",
            Mode::Visual(VisualKind::Char) => "VISUAL",
            Mode::Visual(VisualKind::Line) => "VISUAL LINE",
            Mode::Visual(VisualKind::Block) => "VISUAL BLOCK",
        }
    }
}

/// A VISUAL selection.
#[derive(Clone, Debug)]
pub(crate) struct Visual {
    pub kind: VisualKind,
    pub anchor: usize,
    /// The display columns the anchor covers: a tab covers several.
    pub cols: Range<usize>,
}

/// What a command yanked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Yank {
    pub text: String,
    pub linewise: bool,
}

/// An INSERT block that repeats on other rows when it ends: VISUAL BLOCK `c`.
#[derive(Clone, Debug)]
pub(crate) struct BlockInsert {
    pub at: usize,
    pub end: usize,
    /// (line, byte column) of every other row.
    pub targets: Vec<(usize, usize)>,
}

/// A `k` just typed in INSERT mode.
#[derive(Copy, Clone, Debug)]
struct KMark {
    /// The cursor after the `k`.
    cursor: usize,
    revision: u64,
    time: Time,
}

/// What a command asks the application to do.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DocEvent {
    /// `:w`, Cmd-S, or Enter in NORMAL mode.
    Save,
    /// `:q`.
    Quit,
    /// `:wq` or `:x`.
    SaveAndQuit,
    /// `:q!`.
    ForceQuit,
}

/// What the handlers of one frame need from outside.
#[derive(Copy, Clone, Debug, Default)]
pub struct Cx<'a> {
    /// The system clipboard's text, as the toolkit last read it.
    pub clipboard: Option<&'a str>,
    /// When the event happened.
    pub now: Time,
}

/// The editable document of one open file.
pub struct Document {
    pub(crate) buf: Buffer,
    pub(crate) cursor: usize,
    pub(crate) mode: Mode,
    pub(crate) visual: Option<Visual>,
    /// The native selection's anchor; the cursor is its head.
    pub(crate) sel: Option<usize>,
    /// Keys of a command not yet complete, or the `:` line.
    pub(crate) pending: String,
    pub(crate) char_find: Option<crate::vim::CharFind>,
    /// The display column `j` and `k` aim for.
    pub(crate) goal: Option<usize>,
    /// The column inside its row the arrow keys aim for.
    pub(crate) goal_row: Option<usize>,
    pub(crate) yank: Option<Yank>,
    /// The system clipboard's text, for `p`.
    pub(crate) clip: Option<String>,
    pub(crate) block_insert: Option<BlockInsert>,
    /// The marked text of an input method.
    pub(crate) comp: Option<Range<usize>>,
    k_mark: Option<KMark>,
    /// Wrap width in columns, set by the view each frame.
    pub(crate) wrap: Option<usize>,
    /// Rows of a page, set by the view.
    pub(crate) page_rows: usize,
    /// Text to put on the clipboard, taken by the editor.
    pub(crate) copy: Option<String>,
    pub(crate) events: Vec<DocEvent>,
    /// The cursor moved or the text changed: the view scrolls to show it.
    pub(crate) reveal: bool,
    pub(crate) find: Find,
    /// The text cannot change: a preview.
    pub(crate) read_only: bool,
    /// The newline that ended the file as read, kept out of the buffer so
    /// it is not shown as a last empty line, and written back by `text`.
    final_eol: &'static str,
}

impl Default for Document {
    fn default() -> Self {
        Self::new("")
    }
}

impl Document {
    /// A document holding `text`, in NORMAL mode, cursor at the start.
    pub fn new(text: &str) -> Self {
        let (body, final_eol) = match text {
            t if t.ends_with("\r\n") => (&t[..t.len() - 2], "\r\n"),
            t if t.ends_with('\n') => (&t[..t.len() - 1], "\n"),
            t => (t, ""),
        };
        Self {
            // the ending is the file's, read before its final newline goes
            buf: Buffer::with_eol(body, Eol::of(text)),
            final_eol,
            cursor: 0,
            mode: Mode::Normal,
            visual: None,
            sel: None,
            pending: String::new(),
            char_find: None,
            goal: None,
            goal_row: None,
            yank: None,
            clip: None,
            block_insert: None,
            comp: None,
            k_mark: None,
            wrap: None,
            page_rows: 20,
            copy: None,
            events: Vec::new(),
            reveal: true,
            find: Find::default(),
            read_only: false,
        }
    }

    // --- read ---

    /// The buffer.
    pub fn buffer(&self) -> &Buffer {
        &self.buf
    }

    /// The file's final newline, stored separately from the editable buffer.
    pub fn final_eol(&self) -> &'static str {
        self.final_eol
    }

    /// The text, copied, with the final newline the file had.
    pub fn text(&self) -> String {
        let mut text = self.buf.contents();
        text.push_str(self.final_eol);
        text
    }

    /// The cursor, as a byte offset.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// The mode.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// The kind of VISUAL selection, when there is one.
    pub fn visual_kind(&self) -> Option<VisualKind> {
        self.visual.as_ref().map(|v| v.kind)
    }

    /// What the user has typed of a command or the `:` line.
    pub fn pending(&self) -> &str {
        &self.pending
    }

    /// Whether the text differs from the saved file.
    pub fn dirty(&self) -> bool {
        self.buf.dirty()
    }

    /// The line the cursor is on, from 0.
    pub fn line(&self) -> usize {
        self.buf.line_of(self.cursor)
    }

    /// The cursor's column in characters, from 0.
    pub fn column(&self) -> usize {
        let start = self.buf.start_of_line(self.cursor);
        // keep grapheme columns for short prefixes and use the rope's indexed
        // scalar count for longer ones
        if self.cursor - start > 16 * 1024 {
            return self.buf.scalar_count(start..self.cursor);
        }
        let mut n = 0;
        let mut at = start;
        while at < self.cursor {
            at = self.buf.next_boundary(at);
            n += 1;
        }
        n
    }

    /// The footer's position: `Ln 12, Col 4`.
    pub fn position_label(&self) -> String {
        format!("Ln {}, Col {}", self.line() + 1, self.column() + 1)
    }

    /// The selected byte ranges: the native selection, or the VISUAL
    /// selection (several rows for a block). Empty when nothing is selected.
    pub fn selection_ranges(&self) -> Vec<Range<usize>> {
        if self.visual.is_some() {
            return self.visual_ranges();
        }
        match self.sel {
            Some(a) if a != self.cursor => vec![a.min(self.cursor)..a.max(self.cursor)],
            _ => Vec::new(),
        }
    }

    /// The native selection's anchor, if one is active.
    pub fn sel_anchor(&self) -> Option<usize> {
        self.sel
    }

    /// The word around `at`: the run of word characters, of punctuation or of
    /// spaces that contains it, as a double click selects.
    pub fn word_range(&self, at: usize) -> Range<usize> {
        let at = self.buf.floor_boundary(at);
        let class = self
            .buf
            .char_at(at)
            .or_else(|| self.buf.prev_char(at).map(|(_, c)| c))
            .map_or(0, char_class);
        let mut start = at;
        while let Some((s, c)) = self.buf.prev_char(start) {
            if c == '\n' || char_class(c) != class {
                break;
            }
            start = s;
        }
        let mut end = at;
        while let Some(c) = self.buf.char_at(end) {
            if c == '\n' || char_class(c) != class {
                break;
            }
            end += c.len_utf8();
        }
        start..end
    }

    /// Names the text for a save; see [`Buffer::save_token`].
    pub fn save_token(&self) -> SaveToken {
        self.buf.save_token()
    }

    /// Records that the file holds the text `token` named.
    pub fn mark_saved_token(&mut self, token: SaveToken) {
        self.buf.mark_saved_token(token);
    }

    /// Numbers that change whenever the footer's text would: the revision,
    /// the cursor, the mode, a pending command, the search.
    pub fn status_key(&self) -> [usize; 9] {
        let mode = match self.mode {
            Mode::Normal => 0,
            Mode::Insert => 1,
            Mode::Visual(VisualKind::Char) => 2,
            Mode::Visual(VisualKind::Line) => 3,
            Mode::Visual(VisualKind::Block) => 4,
        };
        [
            usize::try_from(self.buf.revision()).unwrap_or(usize::MAX),
            self.cursor,
            mode,
            usize::from(self.buf.dirty()),
            self.pending.len(),
            self.find.prompt_text().map_or(usize::MAX, str::len),
            self.find.query().len(),
            self.find.active().unwrap_or(usize::MAX),
            usize::from(self.find.visible)
                | usize::from(self.find.results_ready(self.buf.revision())) << 1,
        ]
    }

    /// Makes the document read-only: motions, selection, copy and find work;
    /// nothing changes the text and INSERT mode never starts.
    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    /// Whether the document is read-only.
    pub fn read_only(&self) -> bool {
        self.read_only
    }

    /// Whether the input method should be on: INSERT mode, or text is
    /// selected, so typing replaces it.
    pub fn wants_text(&self) -> bool {
        self.mode == Mode::Insert || self.sel.is_some_and(|a| a != self.cursor)
    }

    /// Whether a composition is open.
    pub fn composing(&self) -> bool {
        self.comp.is_some()
    }

    /// Moves the cursor to the start of line `line` (from 1), as opening
    /// a file at a line does.
    pub fn goto_line(&mut self, line: usize) {
        self.escape();
        let line = line.saturating_sub(1).min(self.buf.line_count() - 1);
        self.cursor = self.buf.line_start(line);
        self.goal = None;
        self.reveal = true;
    }

    /// Replaces the whole text (a load or a reload): no history, saved state,
    /// cursor at line `line` (from 1).
    pub fn load(&mut self, text: &str, line: usize) {
        let mut find = std::mem::take(&mut self.find);
        find.forget_matches();
        let read_only = self.read_only;
        *self = Document::new(text);
        self.find = find;
        self.read_only = read_only;
        self.goto_line(line);
        if let Some(prompt) = &mut self.find.prompt {
            prompt.origin = self.cursor;
        }
    }

    /// Records that the text is what the file holds now.
    pub fn mark_saved(&mut self) {
        self.buf.mark_saved();
    }

    /// Takes the text a copy, cut or yank put on the clipboard.
    pub fn take_copy(&mut self) -> Option<String> {
        self.copy.take()
    }

    /// Takes the requests the keys made of the application.
    pub fn take_events(&mut self) -> Vec<DocEvent> {
        std::mem::take(&mut self.events)
    }

    // --- cursor helpers ---

    pub(crate) fn last_line(&self) -> usize {
        self.buf.line_count() - 1
    }

    pub(crate) fn clamp(&mut self) {
        self.cursor = self.buf.floor_boundary(self.cursor.min(self.buf.len()));
    }

    /// In NORMAL and VISUAL mode the cursor sits on a character, so it is
    /// never at a line's end unless the line is empty.
    pub(crate) fn clamp_normal(&mut self) {
        self.clamp();
        if self.mode != Mode::Insert && self.sel.is_none() {
            let line = self.buf.line_of(self.cursor);
            let (start, end) = (self.buf.line_start(line), self.buf.line_end(line));
            if self.cursor >= end && end > start {
                self.cursor = self.buf.prev_boundary(end).max(start);
            }
        }
    }

    pub(crate) fn display_col(&self, offset: usize) -> usize {
        let line = self.buf.line_of(offset);
        LineMap::build(&self.buf, line).col_at_byte(&self.buf, offset)
    }

    /// The offset in `line` at display column `col`, on a cluster: the one
    /// that covers the column, or the next when the column is past a mark.
    pub(crate) fn offset_at_col(&self, line: usize, col: usize) -> usize {
        let map = LineMap::build(&self.buf, line);
        let at = map.byte_at_col(&self.buf, col).0;
        if self.buf.is_boundary(at) {
            return at;
        }
        let first = self.buf.floor_boundary(at);
        let next = self.buf.next_boundary(first).min(map.end);
        if map.col_at_byte(&self.buf, next) > col {
            first
        } else {
            next
        }
    }

    /// The offset of the `n`th cluster after `from`, not past the line.
    pub(crate) fn forward_chars(&self, from: usize, n: usize) -> usize {
        let end = self.buf.end_of_line(from);
        let mut at = from;
        for _ in 0..n {
            if at >= end {
                break;
            }
            at = self.buf.next_boundary(at).min(end);
        }
        at
    }

    /// The offset of the `n`th cluster before `from`, not before the line.
    pub(crate) fn backward_chars(&self, from: usize, n: usize) -> usize {
        let start = self.buf.start_of_line(from);
        let mut at = from;
        for _ in 0..n {
            if at <= start {
                break;
            }
            at = self.buf.prev_boundary(at).max(start);
        }
        at
    }

    // --- edits ---

    /// Replaces `range`, keeping the INSERT block's bookkeeping.
    pub(crate) fn splice(&mut self, range: Range<usize>, text: &str) -> bool {
        if self.read_only {
            return false;
        }
        if let Some(b) = &mut self.block_insert {
            if range.start < b.at || range.end > b.end || text.contains(['\r', '\n']) {
                self.block_insert = None;
            } else {
                b.end = b.end - range.len() + text.len();
            }
        }
        let changed = self.buf.replace(range, text);
        if changed {
            self.reveal = true;
        }
        changed
    }

    /// Runs `edit` as one undo step, unless INSERT mode already has one open.
    pub(crate) fn change(&mut self, edit: impl FnOnce(&mut Self)) {
        let own = !self.buf.step_open();
        if own {
            self.buf.open_step(self.cursor);
        }
        edit(self);
        if own {
            self.buf.close_step(self.cursor);
        }
    }

    pub(crate) fn enter_insert(&mut self) {
        if self.read_only {
            return;
        }
        self.visual = None;
        self.goal = None;
        if self.mode != Mode::Insert {
            self.buf.open_step(self.cursor);
            self.mode = Mode::Insert;
        }
    }

    /// Leaves INSERT and VISUAL mode and clears every pending state.
    pub fn escape(&mut self) {
        self.finish_composition();
        self.visual = None;
        self.sel = None;
        self.goal = None;
        self.pending.clear();
        self.k_mark = None;
        self.finish_block_insert();
        let was_insert = self.mode == Mode::Insert;
        self.mode = Mode::Normal;
        self.buf.close_step(self.cursor);
        if was_insert && self.cursor > self.buf.start_of_line(self.cursor) {
            self.cursor = self.buf.prev_boundary(self.cursor);
        }
        self.clamp_normal();
    }

    fn finish_block_insert(&mut self) {
        let Some(b) = self.block_insert.take() else {
            return;
        };
        let text = self.buf.slice(b.at..b.end).into_owned();
        if text.is_empty() {
            return;
        }
        for (line, col) in b.targets {
            if line < self.buf.line_count() {
                let at = (self.buf.line_start(line) + col).min(self.buf.line_end(line));
                self.buf.replace(at..at, &text);
            }
        }
    }

    pub(crate) fn newline(&self) -> &'static str {
        self.buf.eol().as_str()
    }

    /// Clipboard text in the file's own line ending.
    fn normalize_text(&self, text: &str) -> String {
        let text = text.replace("\r\n", "\n");
        match self.buf.eol() {
            Eol::Lf => text,
            Eol::CrLf => text.replace('\n', "\r\n"),
        }
    }

    // --- undo ---

    /// Undoes one step. In INSERT mode the block closes first.
    pub fn undo(&mut self) {
        if self.read_only {
            return;
        }
        self.finish_composition();
        self.finish_block_insert();
        self.visual = None;
        self.sel = None;
        self.mode = Mode::Normal;
        if let Some(c) = self.buf.undo(self.cursor) {
            self.cursor = c;
        }
        self.after_history();
    }

    /// Redoes one step.
    pub fn redo(&mut self) {
        if self.read_only {
            return;
        }
        self.finish_composition();
        self.finish_block_insert();
        self.visual = None;
        self.sel = None;
        self.mode = Mode::Normal;
        if let Some(c) = self.buf.redo(self.cursor) {
            self.cursor = c;
        }
        self.after_history();
    }

    fn after_history(&mut self) {
        self.goal = None;
        self.reveal = true;
        self.clamp_normal();
    }

    // --- native keys ---

    /// Whether this key belongs to the editor in a window of its kind.
    /// Returns true when the key was used.
    #[allow(clippy::too_many_lines)] // one match over every key
    pub fn key(&mut self, k: &KeyEvent, cx: &Cx) -> bool {
        let m = k.modifiers;
        // typing `kj` needs the keys between to break the pair
        let keep_mark = false;
        if !keep_mark {
            self.k_mark = None;
        }
        if self.find.prompt.is_some() {
            return self.prompt_key(k);
        }
        let letter = match k.key {
            Key::Char { base, .. } if base.is_ascii_alphabetic() => Some(base.to_ascii_lowercase()),
            _ => None,
        };
        if m.meta() && !m.ctrl() && !m.alt() {
            match (letter, k.key) {
                (Some('s'), _) => {
                    if !self.read_only {
                        self.events.push(DocEvent::Save);
                    }
                    return true;
                }
                (Some('z'), _) if m.shift() => {
                    self.redo();
                    return true;
                }
                (Some('z'), _) => {
                    self.undo();
                    return true;
                }
                (Some('a'), _) => {
                    self.select_all();
                    return true;
                }
                (Some('c'), _) => {
                    self.copy_selection();
                    return true;
                }
                (Some('x'), _) => {
                    self.cut_selection();
                    return true;
                }
                (Some('v'), _) => {
                    if let Some(text) = cx.clipboard {
                        let text = self.normalize_text(text);
                        self.paste_native(&text);
                    }
                    return true;
                }
                (_, Key::Backspace) => {
                    self.delete_native(NativeDelete::ToLineStart);
                    return true;
                }
                _ => {}
            }
        }
        match k.key {
            Key::Left | Key::Right => {
                let forward = k.key == Key::Right;
                let motion = if m.meta() {
                    Nav::Edge
                } else if m.alt() {
                    Nav::Word
                } else if m.ctrl() {
                    return false;
                } else {
                    Nav::Char
                };
                self.nav(motion, forward, m.shift());
                true
            }
            Key::Up | Key::Down if !m.ctrl() && !m.alt() => {
                let forward = k.key == Key::Down;
                if m.meta() {
                    if m.shift() {
                        return false;
                    }
                    self.nav(Nav::Doc, forward, false);
                } else {
                    self.nav(Nav::Row, forward, m.shift());
                }
                true
            }
            Key::Home | Key::End if !(m.meta() || m.alt() || m.ctrl()) => {
                self.nav(Nav::Edge, k.key == Key::End, m.shift());
                true
            }
            Key::PageUp | Key::PageDown if !(m.meta() || m.alt() || m.ctrl()) => {
                self.nav(Nav::Page, k.key == Key::PageDown, m.shift());
                true
            }
            Key::Escape if !(m.meta() || m.alt() || m.ctrl()) => {
                self.escape();
                true
            }
            Key::Backspace if !m.meta() && !m.ctrl() => {
                if self.mode == Mode::Insert || self.sel.is_some() {
                    self.delete_native(if m.alt() {
                        NativeDelete::WordBack
                    } else {
                        NativeDelete::Back
                    });
                    true
                } else {
                    false
                }
            }
            Key::Delete if !m.meta() && !m.ctrl() => {
                if self.mode == Mode::Insert || self.sel.is_some() {
                    self.delete_native(if m.alt() {
                        NativeDelete::WordForward
                    } else {
                        NativeDelete::Forward
                    });
                    true
                } else {
                    false
                }
            }
            Key::Enter if self.mode == Mode::Insert && !(m.meta() || m.ctrl()) => {
                let nl = self.newline();
                self.insert_native(nl);
                true
            }
            Key::Tab if self.mode == Mode::Insert && !(m.meta() || m.ctrl() || m.alt()) => {
                self.insert_native("\t");
                true
            }
            _ => self.vim_input(k, cx),
        }
    }

    /// Typed text from the input method.
    pub fn text_event(&mut self, event: &TextEvent, cx: &Cx) {
        match event {
            TextEvent::Commit(text) => self.commit(text, cx.now),
            TextEvent::CommitReplacing { text, .. } => {
                // the caller mapped the host's range to bytes before calling
                self.commit(text, cx.now);
            }
            TextEvent::Compose {
                text, selection, ..
            } => self.compose(text, *selection, None),
            TextEvent::CancelCompose => self.cancel_composition(),
        }
    }

    /// Like [`Document::text_event`], with the byte range the host named for
    /// `CommitReplacing` and `Compose`.
    pub fn text_event_in(&mut self, event: &TextEvent, range: Option<Range<usize>>, cx: &Cx) {
        match event {
            TextEvent::CommitReplacing { text, .. } => {
                if let Some(r) = range {
                    self.finish_composition();
                    self.begin_native_edit();
                    self.splice(r.clone(), text);
                    self.cursor = r.start + text.len();
                    self.clamp();
                } else {
                    self.commit(text, cx.now);
                }
            }
            TextEvent::Compose {
                text, selection, ..
            } => self.compose(text, *selection, range),
            other => self.text_event(other, cx),
        }
    }

    /// Enters INSERT mode for typed text, and drops a native selection that
    /// the text replaces.
    fn begin_native_edit(&mut self) {
        if self.read_only {
            return;
        }
        if self.mode != Mode::Insert {
            let sel = self.sel.take();
            self.enter_insert();
            if let Some(a) = sel
                && a != self.cursor
            {
                let r = a.min(self.cursor)..a.max(self.cursor);
                self.cursor = r.start;
                self.splice(r, "");
            }
        }
    }

    fn commit(&mut self, text: &str, now: Time) {
        if text.is_empty() || self.read_only {
            return;
        }
        let text = self.normalize_text(text);
        if let Some(range) = self.comp.take() {
            // the final text replaces the marked text
            self.splice(range.clone(), &text);
            self.cursor = range.start + text.len();
            self.clamp();
            return;
        }
        self.begin_native_edit();
        // `kj` within the window leaves INSERT mode, like Esc
        if text == "j"
            && let Some(mark) = self.k_mark.take()
            && mark.cursor == self.cursor
            && mark.revision == self.buf.revision()
            && now.since(mark.time) <= ESCAPE_WINDOW
            && self.sel.is_none()
            && self.cursor > 0
            && self.buf.byte(self.cursor - 1) == Some(b'k')
        {
            let at = self.cursor - 1;
            self.splice(at..self.cursor, "");
            self.cursor = at;
            self.escape();
            return;
        }
        self.k_mark = None;
        self.insert_at_cursor(&text);
        if text == "k" {
            self.k_mark = Some(KMark {
                cursor: self.cursor,
                revision: self.buf.revision(),
                time: now,
            });
        }
    }

    /// Inserts at the cursor, replacing the native selection.
    fn insert_at_cursor(&mut self, text: &str) {
        if let Some(a) = self.sel.take()
            && a != self.cursor
        {
            let r = a.min(self.cursor)..a.max(self.cursor);
            self.cursor = r.start;
            self.splice(r, "");
        }
        self.splice(self.cursor..self.cursor, text);
        self.cursor += text.len();
        self.goal = None;
        self.reveal = true;
    }

    /// Typed text outside the input method: Enter and Tab keys.
    fn insert_native(&mut self, text: &str) {
        self.finish_composition();
        self.begin_native_edit();
        self.insert_at_cursor(text);
    }

    fn compose(
        &mut self,
        text: &str,
        selection: (usize, usize),
        replacement: Option<Range<usize>>,
    ) {
        if text.is_empty() {
            self.cancel_composition();
            return;
        }
        self.begin_native_edit();
        let range = replacement
            .or_else(|| self.comp.clone())
            .unwrap_or(self.cursor..self.cursor);
        self.splice(range.clone(), text);
        let start = range.start;
        self.comp = Some(start..start + text.len());
        self.cursor = start + utf16_to_byte(text, selection.1);
        self.reveal = true;
    }

    fn cancel_composition(&mut self) {
        if let Some(range) = self.comp.take() {
            self.splice(range.clone(), "");
            self.cursor = range.start;
            self.clamp();
        }
    }

    /// The input method dropped its marked text without an event: it stays
    /// as typed.
    pub fn finish_composition(&mut self) {
        self.comp = None;
    }

    // --- native commands ---

    /// Selects the whole text (Cmd-A).
    pub fn select_all(&mut self) {
        self.finish_composition();
        if self.mode != Mode::Insert {
            self.visual = None;
            self.mode = Mode::Normal;
        }
        self.sel = Some(0);
        self.cursor = self.buf.len();
        self.reveal = true;
    }

    /// Selects `anchor..head`, as a drag or a double click does.
    pub fn select(&mut self, anchor: usize, head: usize) {
        self.finish_composition();
        if self.mode != Mode::Insert {
            self.visual = None;
            self.mode = Mode::Normal;
        }
        self.cursor = self.buf.floor_boundary(head);
        let anchor = self.buf.floor_boundary(anchor);
        self.sel = (anchor != self.cursor).then_some(anchor);
        self.goal = None;
        // no selection is a click: NORMAL mode keeps the cursor on a character
        self.clamp_normal();
    }

    /// Puts the cursor at `at`, as a click does.
    pub fn place_cursor(&mut self, at: usize) {
        self.finish_composition();
        self.sel = None;
        self.visual = None;
        self.pending.clear();
        self.k_mark = None;
        if self.mode != Mode::Insert {
            self.mode = Mode::Normal;
        }
        self.cursor = self.buf.floor_boundary(at);
        self.goal = None;
        self.clamp_normal();
    }

    /// The text a copy would take.
    pub fn selected_text(&self) -> Option<String> {
        let ranges = self.selection_ranges();
        match ranges.as_slice() {
            [] => None,
            [range] => Some(self.buf.slice(range.clone()).into_owned()),
            _ => {
                // block rows join with LF, with no padding and no trailing LF
                let bytes = ranges.iter().map(Range::len).sum::<usize>() + ranges.len() - 1;
                let mut text = String::with_capacity(bytes);
                for (row, range) in ranges.into_iter().enumerate() {
                    if row != 0 {
                        text.push('\n');
                    }
                    text.push_str(&self.buf.slice(range));
                }
                Some(text)
            }
        }
    }

    fn copy_selection(&mut self) {
        if let Some(text) = self.selected_text() {
            self.copy = Some(text);
        }
    }

    fn cut_selection(&mut self) {
        if self.visual.is_some() {
            self.vim("d");
        } else if self.sel.is_some() {
            self.copy_selection();
            self.delete_native(NativeDelete::Back);
        }
    }

    fn paste_native(&mut self, text: &str) {
        if self.read_only {
            return;
        }
        self.finish_composition();
        if self.visual.is_some() {
            self.vim("c");
        } else {
            self.begin_native_edit();
        }
        self.insert_at_cursor(text);
    }

    fn delete_native(&mut self, kind: NativeDelete) {
        self.finish_composition();
        if let Some(a) = self.sel.take()
            && a != self.cursor
        {
            let r = a.min(self.cursor)..a.max(self.cursor);
            self.cursor = r.start;
            self.change(|d| {
                d.splice(r, "");
            });
            self.clamp_normal();
            return;
        }
        if self.mode != Mode::Insert {
            return;
        }
        let at = self.cursor;
        let range = match kind {
            NativeDelete::Back => {
                if at == 0 {
                    return;
                }
                self.buf.prev_boundary(at)..at
            }
            NativeDelete::Forward => at..self.buf.next_boundary(at),
            NativeDelete::WordBack => self.word_left(at)..at,
            NativeDelete::WordForward => at..self.word_right(at),
            NativeDelete::ToLineStart => {
                let start = self.buf.start_of_line(at);
                if start == at && at > 0 {
                    self.buf.prev_boundary(at)..at
                } else {
                    start..at
                }
            }
        };
        self.cursor = range.start;
        self.splice(range, "");
        self.goal = None;
    }

    // --- native navigation ---

    fn nav(&mut self, nav: Nav, forward: bool, extend: bool) {
        self.finish_composition();
        let from = self.cursor;
        // without Shift a selection collapses to its edge on Left and Right
        if !extend
            && matches!(nav, Nav::Char)
            && let Some(a) = self.sel.take()
            && a != from
        {
            self.cursor = if forward { a.max(from) } else { a.min(from) };
            self.goal = None;
            self.reveal = true;
            return;
        }
        let vertical = matches!(nav, Nav::Row | Nav::Page);
        let to = match nav {
            Nav::Char => {
                if forward {
                    self.buf.next_boundary(from)
                } else {
                    self.buf.prev_boundary(from)
                }
            }
            Nav::Word => {
                if forward {
                    self.word_right(from)
                } else {
                    self.word_left(from)
                }
            }
            Nav::Edge => {
                if forward {
                    self.buf.end_of_line(from)
                } else {
                    self.buf.start_of_line(from)
                }
            }
            Nav::Doc => {
                if forward {
                    self.buf.len()
                } else {
                    0
                }
            }
            Nav::Row => self.visual_row(from, forward, 1),
            Nav::Page => self.visual_row(from, forward, self.page_rows.max(1)),
        };
        if extend {
            let anchor = *self.sel.get_or_insert(from);
            self.cursor = to;
            if anchor == to {
                self.sel = None;
            }
        } else {
            self.sel = None;
            self.cursor = to;
        }
        if !vertical {
            self.goal_row = None;
        }
        self.goal = None;
        if self.sel.is_none() {
            self.clamp_normal();
        }
        self.reveal = true;
    }

    /// The offset `n` screen rows up or down from `from`, at the goal
    /// column; wrapped lines count as several rows.
    pub(crate) fn visual_row(&mut self, from: usize, down: bool, n: usize) -> usize {
        let wrap = self.wrap;
        let mut line = self.buf.line_of(from);
        let mut map = LineMap::build(&self.buf, line);
        let col = map.col_at_byte(&self.buf, from);
        let (mut row, col_in_row) = map.row_col(col, wrap);
        let goal = *self.goal_row.get_or_insert(col_in_row);
        let mut rows = map.rows(wrap);
        for _ in 0..n {
            if down {
                if row + 1 < rows {
                    row += 1;
                } else if line < self.last_line() {
                    line += 1;
                    row = 0;
                    map = LineMap::build(&self.buf, line);
                    rows = map.rows(wrap);
                } else {
                    return self.buf.end_of_line(from).max(from);
                }
            } else if row > 0 {
                row -= 1;
            } else if line > 0 {
                line -= 1;
                map = LineMap::build(&self.buf, line);
                rows = map.rows(wrap);
                row = rows - 1;
            } else {
                return 0;
            }
        }
        let target = wrap.map_or(goal, |w| row * w + goal);
        map.byte_at_col(&self.buf, target).0
    }

    /// The end of the next word, as Alt-Right moves on macOS.
    pub(crate) fn word_right(&self, from: usize) -> usize {
        let len = self.buf.len();
        let mut at = from;
        while at < len {
            match self.buf.char_at(at) {
                Some(c) if char_class(c) == 0 => at += c.len_utf8(),
                _ => break,
            }
        }
        if let Some(c) = self.buf.char_at(at) {
            let k = char_class(c);
            while let Some(c) = self.buf.char_at(at) {
                if char_class(c) != k {
                    break;
                }
                at += c.len_utf8();
            }
        }
        at
    }

    pub(crate) fn word_left(&self, from: usize) -> usize {
        let mut at = from;
        while let Some((s, c)) = self.buf.prev_char(at) {
            if char_class(c) == 0 && c != '\n' {
                at = s;
            } else {
                break;
            }
        }
        if let Some((_, c)) = self.buf.prev_char(at) {
            let k = char_class(c);
            while let Some((s, c)) = self.buf.prev_char(at) {
                if char_class(c) != k {
                    break;
                }
                at = s;
            }
        }
        if at == from && at > 0 {
            at = self.buf.prev_boundary(at);
        }
        at
    }
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Nav {
    Char,
    Word,
    Edge,
    Row,
    Doc,
    Page,
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum NativeDelete {
    Back,
    Forward,
    WordBack,
    WordForward,
    ToLineStart,
}

/// 0 for whitespace, 1 for word characters, 2 for the rest.
pub(crate) fn char_class(c: char) -> u8 {
    if c.is_whitespace() {
        0
    } else if c.is_alphanumeric() || c == '_' {
        1
    } else {
        2
    }
}

/// The byte offset of UTF-16 offset `at` in `text`, rounded down to a
/// character start; the end of the text past it.
pub fn utf16_to_byte(text: &str, at: usize) -> usize {
    let mut units = 0;
    for (i, c) in text.char_indices() {
        if units + c.len_utf16() > at {
            return i;
        }
        units += c.len_utf16();
    }
    text.len()
}

/// The UTF-16 offset of byte offset `at` in `text`.
pub fn byte_to_utf16(text: &str, at: usize) -> usize {
    text[..at.min(text.len())].encode_utf16().count()
}
