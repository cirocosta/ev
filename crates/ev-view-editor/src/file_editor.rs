//! native file text viewport with a deliberately small vim command set.
#[path = "file_editor/buffer.rs"]
mod buffer;
#[cfg(test)]
#[path = "file_editor/cache_tests.rs"]
mod cache_tests;
#[path = "file_editor/changes.rs"]
mod changes;
#[path = "file_editor/colors.rs"]
pub mod colors;
#[path = "file_editor/footer.rs"]
mod footer;
mod graphemes;
#[path = "file_editor/highlighting.rs"]
mod highlighting;
#[path = "file_editor/insert_escape.rs"]
mod insert_escape;
#[cfg(test)]
#[path = "file_editor/mapping_tests.rs"]
mod mapping_tests;
#[cfg(test)]
#[path = "file_editor/native_regressions.rs"]
mod native_regressions;
#[cfg(feature = "perf")]
#[path = "file_editor/perf.rs"]
pub mod perf;
#[cfg(test)]
#[path = "file_editor/polish_tests.rs"]
mod polish_tests;
#[path = "file_editor/rows.rs"]
mod rows;
#[cfg(test)]
#[path = "file_editor/search_tests.rs"]
mod search_tests;
#[path = "file_editor/syntax.rs"]
pub mod syntax;
#[cfg(test)]
#[path = "file_editor/visual_tests.rs"]
mod visual_tests;

#[path = "file_editor/search.rs"]
mod search;

use buffer::{Buffer, Command, VisualMode};
use std::{cell::Cell, ops::Range};

use ev_gui::{
    App, AvailableSpace, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    GlobalElementId, KeyBinding, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PaintQuad, Pixels, Point, Style, TextAlign, TextRun, UTF16Selection, Window,
    WrappedLine, actions, div, fill, point, prelude::*, px, relative, size,
};
use ev_view_ui::editor::{next_word, previous_word, utf16_to_byte};
#[cfg(test)]
use unicode_segmentation::UnicodeSegmentation;

use crate::theme;

actions!(
    file_editor,
    [
        Backspace,
        Delete,
        DeleteWordLeft,
        DeleteToLineStart,
        Left,
        Right,
        Up,
        Down,
        WordLeft,
        WordRight,
        LineStart,
        LineEnd,
        TextStart,
        TextEnd,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectWordLeft,
        SelectWordRight,
        SelectLineStart,
        SelectLineEnd,
        SelectAll,
        Newline,
        Tab,
        Paste,
        Cut,
        Copy,
        Save,
        Escape,
        Undo,
        Redo,
        VisualBlock,
        ScrollDown,
    ]
);

const CONTEXT: &str = "FileEditor";

/// bindings apply only while the file viewport owns focus.
pub fn bindings() -> Vec<KeyBinding> {
    let c = Some(CONTEXT);
    vec![
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("shift-backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("alt-backspace", DeleteWordLeft, c),
        KeyBinding::new("cmd-backspace", DeleteToLineStart, c),
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("alt-left", WordLeft, c),
        KeyBinding::new("alt-right", WordRight, c),
        KeyBinding::new("cmd-left", LineStart, c),
        KeyBinding::new("cmd-right", LineEnd, c),
        KeyBinding::new("home", LineStart, c),
        KeyBinding::new("end", LineEnd, c),
        KeyBinding::new("cmd-up", TextStart, c),
        KeyBinding::new("cmd-down", TextEnd, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new("shift-alt-left", SelectWordLeft, c),
        KeyBinding::new("shift-alt-right", SelectWordRight, c),
        KeyBinding::new("shift-cmd-left", SelectLineStart, c),
        KeyBinding::new("shift-cmd-right", SelectLineEnd, c),
        KeyBinding::new("cmd-a", SelectAll, c),
        KeyBinding::new("shift-enter", Newline, c),
        KeyBinding::new("enter", Newline, c),
        KeyBinding::new("tab", Tab, c),
        KeyBinding::new("escape", Escape, c),
        KeyBinding::new("cmd-s", Save, c),
        KeyBinding::new("cmd-z", Undo, c),
        KeyBinding::new("ctrl-r", Redo, c),
        KeyBinding::new("ctrl-v", VisualBlock, c),
        KeyBinding::new("ctrl-e", ScrollDown, c),
        KeyBinding::new("cmd-v", Paste, c),
        KeyBinding::new("cmd-x", Cut, c),
        KeyBinding::new("cmd-c", Copy, c),
    ]
}

/// what the reader asked of the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileEditorEvent {
    Save,
    Quit,
    SaveAndQuit,
    ForceQuit,
    Changed,
}

pub struct FileEditor {
    search: search::Search,
    baseline: String,
    /// the last `dirty` answer and the revision it holds for: the footer
    /// asks on each paint, and an unedited file compares its whole length.
    dirty: Cell<Option<(u64, bool)>>,
    changes: changes::Changes,
    insert_key: Option<&'static str>,
    insert_escape: Option<insert_escape::Candidate>,
    buffer: Buffer,
    first_line: usize,
    /// how far the view sits below the top of the first line, in pixels:
    /// wheel scrolling moves by pixels, not whole rows.
    offset: Pixels,
    horizontal: usize,
    horizontal_limit: usize,
    /// wheel movement not yet worth a whole column.
    horizontal_rest: Pixels,
    /// the size of a row and of a column as last drawn.
    line_height: Pixels,
    column_width: Pixels,
    visible_rows: usize,
    viewport_height: Pixels,
    focus: FocusHandle,
    selected: Range<usize>,
    reversed: bool,
    /// text an input method is composing.
    marked: Option<Range<usize>>,
    shaped: Option<Shaped>,
    rows: rows::Rows,
    origin_rows: rows::Rows,
    highlighting: highlighting::Highlighting,
    /// where the status bar was painted last; presses there select nothing.
    footer: Bounds<Pixels>,
    selecting: bool,
    /// where a run of up and down moves aims, so it keeps its column.
    goal: Option<Pixels>,
    goal_column: Option<usize>,
    reveal_pending: bool,
    text_width: Pixels,
}

impl EventEmitter<FileEditorEvent> for FileEditor {}

impl Focusable for FileEditor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.search
            .prompt
            .as_ref()
            .map_or_else(|| self.focus.clone(), |input| input.focus_handle(cx))
    }
}

/// Lines longer than this, in bytes, count characters for the status.
const LONG_LINE: usize = 16 * 1024;

/// The width of the line numbers left of the text.
const GUTTER: Pixels = px(64.);

impl FileEditor {
    pub fn new(content: String, line: usize, cx: &mut Context<Self>) -> Self {
        let mut editor = Self {
            search: search::Search::default(),
            baseline: String::new(),
            dirty: Cell::new(None),
            changes: changes::Changes::default(),
            insert_key: None,
            insert_escape: None,
            buffer: Buffer::default(),
            first_line: 0,
            offset: px(0.),
            horizontal: 0,
            horizontal_limit: 0,
            horizontal_rest: px(0.),
            line_height: px(20.),
            column_width: px(8.),
            visible_rows: 25,
            viewport_height: px(500.),
            focus: cx.focus_handle(),
            selected: 0..0,
            reversed: false,
            marked: None,
            shaped: None,
            rows: rows::Rows::default(),
            origin_rows: rows::Rows::default(),
            highlighting: highlighting::Highlighting::default(),
            footer: Bounds::default(),
            selecting: false,
            goal: None,
            goal_column: None,
            reveal_pending: true,
            text_width: px(0.),
        };
        editor.replace(content, line, cx);
        editor
    }

    fn position_label(&self) -> String {
        let cursor = self.cursor();
        let before = &self.text()[self.buffer.line_start(cursor)..cursor];
        // a long line (minified JSON) counts characters, a fast scan, not
        // graphemes, on each frame.
        let column = if before.len() > LONG_LINE {
            before.chars().count()
        } else {
            graphemes::graphemes(before).count()
        };
        format!("Ln {}, Col {}", self.buffer.row(cursor) + 1, column + 1)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn cursor_line(&self) -> usize {
        self.buffer.row(self.cursor()) + 1
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn footer_bounds(&self) -> Bounds<Pixels> {
        self.footer
    }

    fn mode(&self) -> &'static str {
        match self.buffer.visual_mode() {
            Some(VisualMode::Character) => "VISUAL",
            Some(VisualMode::Line) => "VISUAL LINE",
            Some(VisualMode::Block) => "VISUAL BLOCK",
            None if self.buffer.insert => "INSERT",
            None => "NORMAL",
        }
    }

    pub fn dirty(&self) -> bool {
        let revision = self.buffer.revision();
        if let Some((at, dirty)) = self.dirty.get()
            && at == revision
        {
            return dirty;
        }
        let dirty = self.text() != self.baseline;
        self.dirty.set(Some((revision, dirty)));
        dirty
    }
    pub fn composing(&self) -> bool {
        self.marked.is_some()
    }
    pub fn saved(&mut self, content: String, cx: &mut Context<Self>) {
        self.baseline = content;
        self.dirty.set(None);
        self.request_changes(cx);
        cx.notify();
    }
    pub fn focus(&self, window: &mut Window, cx: &App) {
        window.focus(&self.focus_handle(cx));
    }
    pub fn replace(&mut self, content: String, line: usize, cx: &mut Context<Self>) {
        self.reset_insert_escape();
        if self.text() != content {
            cx.emit(FileEditorEvent::Changed);
        }
        self.search_reset();
        self.baseline.clone_from(&content);
        self.highlighting.reset();
        self.set_git_head(None, cx);
        self.buffer = Buffer::new(content);
        self.buffer.goto(line);
        self.selected = self.buffer.cursor..self.buffer.cursor;
        self.first_line = self.buffer.row(self.buffer.cursor);
        self.offset = px(0.);
        self.marked = None;
        self.goal = None;
        self.goal_column = None;
        self.selecting = false;
        // a new buffer counts its revisions from zero again.
        self.shaped = None;
        self.dirty.set(None);
        self.reversed = false;
        self.horizontal = 0;
        self.reveal();
        self.search_document_changed(cx);
        self.request_highlighting(cx);
        cx.notify();
    }
    pub fn navigate(&mut self, line: usize, cx: &mut Context<Self>) {
        self.reset_insert_escape();
        self.buffer.escape();
        self.buffer.goto(line);
        self.selected = self.buffer.cursor..self.buffer.cursor;
        self.reversed = false;
        self.marked = None;
        self.selecting = false;
        self.goal = None;
        self.goal_column = None;
        self.reveal();
        cx.notify();
    }
    pub fn text(&self) -> &str {
        self.buffer.text()
    }
    fn sync_command(&mut self, key: &str, cx: &mut Context<Self>) {
        self.reset_insert_escape();
        if self.search_command(key, cx) {
            return;
        }
        let revision = self.buffer.revision();
        self.buffer.cursor = self.cursor();
        if matches!(key, "u" | "ctrl-r") && self.buffer.insert {
            self.buffer.escape();
        }
        let command = if matches!(key, "p" | "P")
            && !self.buffer.insert
            && self.buffer.visual_mode().is_none()
            && self.buffer.status().is_empty()
        {
            if let Some(text) = self.clipboard_text(cx).filter(|text| !text.is_empty()) {
                let at = if key == "p" {
                    self.buffer
                        .next_at(self.buffer.cursor)
                        .min(self.buffer.end())
                } else {
                    self.buffer.cursor
                };
                self.buffer.enter();
                self.buffer.splice(at..at, &text);
                self.buffer.cursor = at + text.len();
                self.buffer.escape();
            }
            None
        } else {
            self.buffer.command(key)
        };
        if let Some(text) = self.buffer.take_yank() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        self.goal = None;
        self.goal_column = None;
        self.selected = self.buffer.cursor..self.buffer.cursor;
        self.reversed = false;
        self.marked = None;
        if let Some(command) = command {
            cx.emit(match command {
                Command::Save => FileEditorEvent::Save,
                Command::Quit => FileEditorEvent::Quit,
                Command::SaveAndQuit => FileEditorEvent::SaveAndQuit,
                Command::ForceQuit => FileEditorEvent::ForceQuit,
            });
        }
        if self.buffer.revision() != revision {
            cx.emit(FileEditorEvent::Changed);
        }
        self.reveal();
        self.search_document_changed(cx);
        self.request_highlighting(cx);
        cx.notify();
    }
    fn reveal(&mut self) {
        self.reveal_pending = true;
        let row = self.buffer.row(self.cursor());
        if row < self.first_line || (row == self.first_line && self.offset > px(0.)) {
            self.first_line = row;
            self.offset = px(0.);
        } else {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let visible = (((self.viewport_height + self.offset) / self.line_height).floor()
                as usize)
                .clamp(1, self.visible_rows);
            if row >= self.first_line + visible {
                // painted rows include a partial last row; reveal needs a complete line.
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let rows = ((self.viewport_height / self.line_height).floor() as usize)
                    .clamp(1, self.visible_rows);
                self.first_line = row.saturating_sub(rows - 1);
                self.offset = px(0.);
            }
        }
    }
    /// measure fresh text, including input that has not been painted yet.
    fn reveal_horizontal(&mut self, window: &mut Window, style: &ev_gui::TextStyle) {
        if !self.reveal_pending {
            return;
        }
        self.reveal_pending = false;
        let cursor = self.cursor();
        let start = self.buffer.line_start(cursor);
        let column = graphemes::graphemes(&self.text()[start..cursor]).count();
        self.horizontal = self.horizontal.min(column).max(column.saturating_sub(255));
        let original = &self.text()[start..self.buffer.line_end(cursor)];
        let (display, map) = display_segment(original, self.horizontal);
        let Some(line) = shape(window, style, display, style.color) else {
            return;
        };
        let local = cursor - start;
        let index = map
            .iter()
            .find(|(original, _)| *original == local)
            .map_or(0, |(_, i)| *i);
        let excess =
            line.unwrapped_layout.x_for_index(index) - (self.text_width - self.caret()).max(px(0.));
        if excess > px(0.) {
            let advance = map
                .iter()
                .take_while(|(original, _)| *original <= local)
                .position(|(_, i)| line.unwrapped_layout.x_for_index(*i) >= excess)
                .unwrap_or(column - self.horizontal);
            self.horizontal += advance;
        }
    }

    /// the width of the cursor: a bar while inserting, else a block.
    fn caret(&self) -> Pixels {
        if self.buffer.insert { px(1.5) } else { px(8.) }
    }

    /// moves the viewport by a scroll wheel's movement, pixel for pixel.
    fn scroll(&mut self, delta: ev_gui::ScrollDelta, cx: &mut Context<Self>) {
        self.reset_insert_escape();
        let movement = delta.pixel_delta(self.line_height);
        (self.first_line, self.offset) = scrolled(
            (self.first_line, self.offset),
            movement.y,
            self.line_height,
            self.buffer.rows() - 1,
        );
        (self.horizontal, self.horizontal_rest) = scrolled(
            (self.horizontal, self.horizontal_rest),
            movement.x,
            self.column_width,
            self.horizontal_limit,
        );
        cx.notify();
    }

    /// ctrl-v outside insert mode; inside, the key goes on as text input.
    fn visual_block(&mut self, _: &VisualBlock, _: &mut Window, cx: &mut Context<Self>) {
        self.reset_insert_escape();
        if self.buffer.insert {
            cx.propagate();
        } else {
            self.sync_command("ctrl-v", cx);
        }
    }

    /// scroll one row, moving the cursor only when the top edge passes it.
    fn scroll_down(&mut self, _: &ScrollDown, _: &mut Window, cx: &mut Context<Self>) {
        self.reset_insert_escape();
        if self.buffer.insert {
            cx.propagate();
            return;
        }
        // whole rows, as vim scrolls: drop what the wheel left of a row.
        self.first_line = (self.first_line + 1).min(self.buffer.rows() - 1);
        self.offset = px(0.);
        let cursor = self.cursor();
        if self.buffer.row(cursor) < self.first_line {
            self.buffer.cursor = cursor;
            self.buffer.move_to_row(self.first_line);
            self.selected = self.buffer.cursor..self.buffer.cursor;
            self.reversed = false;
            self.reveal_pending = true;
        }
        cx.notify();
    }

    fn escape_mode(&mut self, _: &Escape, _: &mut Window, cx: &mut Context<Self>) {
        self.sync_command("escape", cx);
    }

    /// the layout of the text as it is now; none before the text is drawn
    /// again after a change.
    fn shaped(&self) -> Option<&Shaped> {
        self.shaped
            .as_ref()
            .filter(|s| s.revision == self.buffer.revision())
    }

    fn cursor(&self) -> usize {
        if self.reversed {
            self.selected.start
        } else {
            self.selected.end
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.reset_insert_escape();
        self.marked = None;
        self.selected = offset..offset;
        self.buffer.set_cursor(offset);
        self.reversed = false;
        self.goal = None;
        self.goal_column = None;
        self.reveal();
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.reset_insert_escape();
        self.marked = None;
        self.buffer.clear_visual();
        if self.reversed {
            self.selected.start = offset;
        } else {
            self.selected.end = offset;
        }
        if self.selected.end < self.selected.start {
            self.reversed = !self.reversed;
            self.selected = self.selected.end..self.selected.start;
        }
        self.goal = None;
        self.goal_column = None;
        self.reveal();
        cx.notify();
    }

    /// moves the cursor, or with `select` extends the selection, to `to`.
    fn go(&mut self, to: usize, select: bool, cx: &mut Context<Self>) {
        if select {
            self.select_to(to, cx);
        } else {
            self.move_to(to, cx);
        }
    }

    fn previous_boundary(&self) -> usize {
        self.buffer.previous_at(self.cursor())
    }

    fn next_boundary(&self) -> usize {
        self.buffer.next_at(self.cursor())
    }

    /// the offset one row above or below the cursor, in the column the
    /// moves started in.
    fn vertical(&mut self, down: bool) -> usize {
        let cursor = self.cursor();
        let start = self.buffer.line_start(cursor);
        let column = graphemes::graphemes(&self.text()[start..cursor]).count();
        let preferred = *self.goal_column.get_or_insert(column);
        let Some(target) = self.buffer.adjacent(cursor, down) else {
            return cursor;
        };
        if column == preferred {
            self.capture_vertical_goal(start, cursor);
        }
        if let Some(shaped) = self.shaped()
            && let Some(line) = shaped.lines.iter().find(|l| l.start == target)
            && let Some(x) = self.goal
        {
            return self.buffer.clamp_offset(shaped.index(point(x, line.top)));
        }
        self.buffer.column_offset(target, preferred)
    }

    fn capture_vertical_goal(&mut self, start: usize, cursor: usize) {
        if let Some(shaped) = self.shaped()
            && shaped.lines.iter().any(|l| l.start == start)
        {
            let x = shaped.position(cursor).x;
            self.goal.get_or_insert(x);
        }
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        let to = if self.selected.is_empty() {
            self.previous_boundary()
        } else {
            self.selected.start
        };
        self.move_to(to, cx);
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        let to = if self.selected.is_empty() {
            self.next_boundary()
        } else {
            self.selected.end
        };
        self.move_to(to, cx);
    }

    /// moves or selects one row up or down, keeping the column a run of
    /// such moves started in.
    fn step_row(&mut self, down: bool, select: bool, cx: &mut Context<Self>) {
        let to = self.vertical(down);
        let goal = self.goal;
        let column = self.goal_column;
        self.go(to, select, cx);
        self.goal = goal;
        self.goal_column = column;
    }

    fn word_left(&mut self, select: bool, cx: &mut Context<Self>) {
        self.go(previous_word(self.text(), self.cursor()), select, cx);
    }

    fn word_right(&mut self, select: bool, cx: &mut Context<Self>) {
        self.go(next_word(self.text(), self.cursor()), select, cx);
    }

    fn line_start(&mut self, select: bool, cx: &mut Context<Self>) {
        self.go(self.buffer.line_start(self.cursor()), select, cx);
    }

    fn line_end(&mut self, select: bool, cx: &mut Context<Self>) {
        self.go(self.buffer.line_end(self.cursor()), select, cx);
    }

    /// selects all the text, so that typing replaces it.
    pub fn select_everything(&mut self, cx: &mut Context<Self>) {
        self.reset_insert_escape();
        self.buffer.clear_visual();
        self.marked = None;
        self.selected = 0..self.text().len();
        self.reversed = false;
        cx.notify();
    }

    /// deletes the selection, or else the text from the cursor to `to`.
    fn delete_to(&mut self, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_insert_escape();
        if self.selected.is_empty() {
            self.select_to(to, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if !self.buffer.insert
            && (self.selected.is_empty() || self.buffer.status().starts_with(':'))
        {
            let key = if self.buffer.status().starts_with(':') {
                "backspace"
            } else {
                "h"
            };
            self.sync_command(key, cx);
            return;
        }
        self.delete_to(self.previous_boundary(), window, cx);
    }

    fn delete_to_line_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let start = self.buffer.line_start(self.cursor());
        // at the start of a line, join it to the one above.
        let start = if start == self.cursor() {
            self.previous_boundary()
        } else {
            start
        };
        self.delete_to(start, window, cx);
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.insert {
            self.replace_text_in_range(None, self.buffer.newline(), window, cx);
        } else {
            self.sync_command("enter", cx);
        }
    }

    /// replaces the selection with `text`, entering insert mode first.
    fn insert_from_clipboard(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_insert_escape();
        self.marked = None;
        if self.buffer.visual_mode().is_some() {
            self.sync_command("c", cx);
        } else if !self.buffer.insert {
            self.buffer.cursor = self.cursor();
            self.buffer.enter();
        }
        self.replace_text_in_range(None, text, window, cx);
    }

    fn clipboard_text(&self, cx: &mut App) -> Option<String> {
        let text = cx.read_from_clipboard()?.text()?.replace("\r\n", "\n");
        Some(if self.buffer.newline() == "\n" {
            text
        } else {
            text.replace('\n', "\r\n")
        })
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_insert_escape();
        if let Some(text) = self.clipboard_text(cx) {
            self.insert_from_clipboard(&text, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        self.reset_insert_escape();
        let text = self.buffer.visual_text().or_else(|| {
            (!self.selected.is_empty()).then(|| self.text()[self.selected.clone()].to_string())
        });
        if let Some(text) = text {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_insert_escape();
        if self.buffer.visual_mode().is_some() {
            self.sync_command("d", cx);
        } else if !self.selected.is_empty() {
            self.copy(&Copy, window, cx);
            self.insert_from_clipboard("", window, cx);
        }
    }

    fn mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_insert_escape();
        if let Some(input) = &self.search.prompt {
            window.focus(&input.focus_handle(cx));
            return;
        }
        window.focus(&self.focus);
        if self.footer.contains(&e.position) {
            return;
        }
        let Some(offset) = self.offset_at(e.position) else {
            return;
        };
        self.selecting = true;
        self.buffer.clear_visual();
        self.go(offset, e.modifiers.shift, cx);
    }

    fn mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.selecting = false;
    }

    fn mouse_move(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.selecting
            && let Some(offset) = self.offset_at(e.position)
        {
            self.select_to(offset, cx);
        }
    }

    /// the offset nearest a point in the window.
    fn offset_at(&self, at: Point<Pixels>) -> Option<usize> {
        if self.text().is_empty() {
            return Some(0);
        }
        let shaped = self.shaped()?;
        let local = at - shaped.bounds.origin;
        if local.y < px(0.) {
            return Some(shaped.lines.first().map_or(0, |l| l.start));
        }
        Some(self.buffer.clamp_offset(shaped.index(local)))
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        self.text()[..offset.min(self.text().len())]
            .chars()
            .map(char::len_utf16)
            .sum()
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        utf16_to_byte(self.text(), range.start)..utf16_to_byte(self.text(), range.end)
    }

    /// replaces what an input method names (else the marked text, else the
    /// selection) with `text`, and returns where `text` now is, for the
    /// caller to place the cursor and reveal it. in normal mode the text
    /// runs as commands instead unless native input names a replacement.
    fn input(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        let native = range.is_some() || self.marked.is_some() || !self.selected.is_empty();
        if !self.buffer.insert && !native {
            for key in text.chars() {
                self.sync_command(key.encode_utf8(&mut [0; 4]), cx);
            }
            return None;
        }
        let finish = !self.buffer.insert && text.is_empty();
        self.buffer.cursor = self.cursor();
        self.buffer.enter();
        let range = range
            .map(|range| self.range_from_utf16(&range))
            .or(self.marked.clone())
            .unwrap_or(self.selected.clone());
        if self.buffer.splice(range.clone(), text) {
            cx.emit(FileEditorEvent::Changed);
        }
        if finish {
            self.buffer.cursor = range.start;
            self.buffer.escape();
        }
        self.reversed = false;
        self.search_document_changed(cx);
        self.request_highlighting(cx);
        cx.notify();
        Some(range.start..range.start + text.len())
    }
}

impl EntityInputHandler for FileEditor {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range);
        actual.replace(self.range_to_utf16(&range));
        Some(self.text()[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected),
            reversed: self.reversed,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.reset_insert_escape();
        self.marked = None;
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typed = self.insert_key.take().filter(|key| {
            range.is_none()
                && self.buffer.insert
                && self.selected.is_empty()
                && self.marked.is_none()
                && text == *key
        });
        if typed == Some("j") && self.finish_insert_escape(cx) {
            return;
        }
        self.insert_escape = None;
        if let Some(inserted) = self.input(range, text, cx) {
            self.selected = inserted.end..inserted.end;
            self.marked = None;
            self.goal = None;
            self.goal_column = None;
            self.reveal();
            if typed == Some("k") {
                self.remember_insert_k(window, cx);
            }
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reset_insert_escape();
        if let Some(inserted) = self.input(range, text, cx) {
            let at = inserted.start;
            // the input method places the selection within the marked text.
            self.selected = selected.map_or(inserted.end..inserted.end, |s| {
                at + utf16_to_byte(text, s.start)..at + utf16_to_byte(text, s.end)
            });
            self.marked = (!text.is_empty()).then_some(inserted);
            self.reveal();
        }
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let shaped = self.shaped()?;
        let range = self.range_from_utf16(&range);
        let start = shaped.position(range.start);
        let end = shaped.position(range.end);
        // the input method needs only the first row of the range.
        let right = if end.y > start.y {
            shaped.bounds.size.width
        } else {
            end.x
        };
        Some(Bounds::from_corners(
            shaped.bounds.origin + start,
            shaped.bounds.origin + point(right, start.y + shaped.line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        at: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let offset = self.offset_at(at)?;
        Some(self.offset_to_utf16(offset))
    }
}

/// a line of text as last drawn.
struct Line {
    /// the offset of its first byte in the text.
    start: usize,
    next: usize,
    top: Pixels,
    layout: WrappedLine,
    /// (offset in the line, index in the layout) at each grapheme, then
    /// at the end of what shows.
    map: std::rc::Rc<Vec<(usize, usize)>>,
}

/// the text as last drawn: the lines in view.
struct Shaped {
    revision: u64,
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    lines: Vec<Line>,
}

impl Shaped {
    /// where an offset sits, from the top left of the text. an offset at
    /// a wrap starts the next row.
    fn position(&self, offset: usize) -> Point<Pixels> {
        let Some(line) = self.lines.iter().rev().find(|l| l.start <= offset) else {
            return point(px(0.), px(0.));
        };
        let local = line
            .map
            .iter()
            .rev()
            .find(|(original, _)| *original <= offset - line.start)
            .map_or(0, |(_, display)| *display)
            .min(line.layout.len());
        point(line.layout.unwrapped_layout.x_for_index(local), line.top)
    }

    /// the offset nearest a point, from the top left of the text.
    fn index(&self, at: Point<Pixels>) -> usize {
        let Some(line) = self
            .lines
            .iter()
            .rev()
            .find(|l| l.top <= at.y)
            .or(self.lines.first())
        else {
            return 0;
        };
        let index = line
            .layout
            .unwrapped_layout
            .closest_index_for_x(at.x)
            .min(line.layout.len());
        line.start
            + line
                .map
                .iter()
                .rev()
                .find(|(_, display)| *display <= index)
                .map_or(0, |(original, _)| *original)
    }

    /// the rectangles that cover a range, one per row it spans.
    fn cover(&self, range: &Range<usize>) -> Vec<Bounds<Pixels>> {
        let width = self.bounds.size.width;
        let lh = self.line_height;
        self.lines
            .iter()
            .filter_map(|line| {
                let next = line.next;
                if range.end <= line.start || range.start >= next {
                    return None;
                }
                let left = if range.start <= line.start {
                    px(0.)
                } else {
                    self.position(range.start).x
                };
                let right = if range.end >= next {
                    width
                } else {
                    self.position(range.end).x
                };
                Some(Bounds::from_corners(
                    point(left, line.top),
                    point(right, line.top + lh),
                ))
            })
            .collect()
    }
}

/// lays out one line of text in the style's font, unwrapped.
fn shape(
    window: &mut Window,
    style: &ev_gui::TextStyle,
    text: String,
    color: ev_gui::Hsla,
) -> Option<WrappedLine> {
    let run = TextRun {
        len: text.len(),
        font: style.font(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let size = style.font_size.to_pixels(window.rem_size());
    window
        .text_system()
        .shape_text(text.into(), size, &[run], None, None)
        .ok()?
        .into_iter()
        .next()
}

/// a scroll position, as a whole step and the pixels past it, moved by a
/// wheel's pixels; a positive delta scrolls back. the step stays within
/// `0..=last`. f64, since f32 pixels lose whole pixels deep in a long file.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn scrolled(
    (step, rest): (usize, Pixels),
    delta: Pixels,
    unit: Pixels,
    last: usize,
) -> (usize, Pixels) {
    let unit = f64::from(f32::from(unit)).max(1.);
    let at = step as f64 * unit + f64::from(f32::from(rest)) - f64::from(f32::from(delta));
    let at = at.clamp(0., last as f64 * unit);
    let step = (at / unit).floor() as usize;
    (step, px((at - step as f64 * unit) as f32))
}
/// the text with tabs expanded to four-column stops, from grapheme `skip`
/// for at most 256 graphemes, and the map from offsets in `text` to
/// offsets in what shows, which keeps hit testing on the original bytes.
fn display_segment(text: &str, skip: usize) -> (String, Vec<(usize, usize)>) {
    let mut display = String::with_capacity(text.len().min(1024));
    let mut map = Vec::with_capacity(text.len().min(256) + 1);
    let mut graphemes = graphemes::graphemes(text);
    let mut column = 0;
    for (_, grapheme) in graphemes.by_ref().take(skip) {
        column += Buffer::column_width(grapheme, column);
    }
    let mut end = text.len();
    for (offset, grapheme) in graphemes.take(256) {
        map.push((offset, display.len()));
        let width = Buffer::column_width(grapheme, column);
        if grapheme == "\t" {
            display.extend(std::iter::repeat_n(' ', width));
        } else {
            display.push_str(grapheme);
        }
        column += width;
        end = offset + grapheme.len();
    }
    map.push((end, display.len()));
    (display, map)
}

struct FileEditorElement {
    editor: Entity<FileEditor>,
}

struct Painted {
    shaped: Option<Shaped>,
    cursor: Option<PaintQuad>,
    row: Option<PaintQuad>,
    selection: Vec<PaintQuad>,
    matches: Vec<PaintQuad>,
}

impl Painted {
    fn underlays(&mut self) -> impl Iterator<Item = PaintQuad> + '_ {
        // selection and IME underlines must stay above the current-row fill.
        self.row
            .take()
            .into_iter()
            .chain(self.matches.drain(..))
            .chain(self.selection.drain(..))
    }
}

impl IntoElement for FileEditorElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl FileEditorElement {
    fn overlays(&self, shaped: Shaped, cx: &App) -> Painted {
        let editor = self.editor.read(cx);
        let origin = shaped.bounds.origin;
        let ranges = if editor.buffer.visual_mode().is_some() {
            editor
                .buffer
                .visual_ranges_for_rows(editor.first_line..editor.first_line + shaped.lines.len())
        } else if editor.selected.is_empty() {
            Vec::new()
        } else {
            vec![editor.selected.clone()]
        };
        let cursor_row = editor.buffer.row(editor.cursor());
        let visible =
            (editor.first_line..editor.first_line + shaped.lines.len()).contains(&cursor_row);
        let row = visible.then(|| {
            let at = point(px(0.), shaped.position(editor.cursor()).y);
            fill(
                Bounds::new(
                    origin + at,
                    size(shaped.bounds.size.width, shaped.line_height),
                ),
                ev_gui::Hsla::from(theme::hover()).opacity(0.45),
            )
        });
        let cursor = ((editor.selected.is_empty() || editor.buffer.visual_mode().is_some())
            && visible)
            .then(|| {
                let at = shaped.position(editor.cursor());
                let caret = Bounds::new(origin + at, size(editor.caret(), shaped.line_height));
                let opacity = if editor.buffer.insert { 1. } else { 0.4 };
                let color = ev_gui::Hsla::from(theme::accent()).opacity(opacity);
                fill(caret, color)
            });
        let color = ev_gui::Hsla::from(theme::link()).opacity(0.25);
        let mut selection: Vec<_> = ranges
            .iter()
            .flat_map(|range| shaped.cover(range))
            .map(|r| fill(Bounds::new(origin + r.origin, r.size), color))
            .collect();
        if let Some(marked) = editor.marked.as_ref() {
            selection.extend(shaped.cover(marked).into_iter().map(|rect| {
                let under = point(px(0.), rect.size.height - px(1.));
                let line = Bounds::new(origin + rect.origin + under, size(rect.size.width, px(1.)));
                fill(line, theme::accent())
            }));
        }
        let matches = editor.search_quads(&shaped);
        Painted {
            matches,
            shaped: Some(shaped),
            cursor,
            row,
            selection,
        }
    }
}

impl Element for FileEditorElement {
    type RequestLayoutState = ();
    type PrepaintState = Painted;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.flex_grow = 1.;
        style.flex_shrink = 1.;
        style.flex_basis = relative(0.).into();
        style.min_size.height = px(0.).into();
        let id = window.request_measured_layout(style, |known, available, _, _| {
            let definite = |space, fallback| match space {
                AvailableSpace::Definite(length) => length,
                _ => px(fallback),
            };
            size(
                known
                    .width
                    .unwrap_or_else(|| definite(available.width, 600.)),
                known
                    .height
                    .unwrap_or_else(|| definite(available.height, 550.)),
            )
        });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let style = window.text_style();
        let line_height = window.line_height();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let rows = ((bounds.size.height / line_height).ceil() as usize).clamp(1, 256);
        let width = (bounds.size.width - GUTTER).max(px(0.));
        let column_width = window
            .text_system()
            .em_advance(
                window.text_system().resolve_font(&style.font()),
                style.font_size.to_pixels(window.rem_size()),
            )
            .unwrap_or(px(8.));
        self.editor.update(cx, |editor, cx| {
            let height_changed =
                editor.viewport_height != bounds.size.height || editor.line_height != line_height;
            editor.line_height = line_height;
            editor.column_width = column_width;
            editor.viewport_height = bounds.size.height;
            if editor.visible_rows != rows || height_changed {
                editor.visible_rows = rows;
                editor.reveal();
            }
            editor.reveal_pending |= editor.text_width != width;
            editor.text_width = width;
            editor.reveal_horizontal(window, &style);
            editor.request_highlighting(cx);
        });
        let shaped = self.editor.update(cx, |editor, _| {
            editor.shape_viewport(bounds, &style, window)
        });
        self.overlays(shaped, cx)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        painted: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        // a row scrolled partly out of view must not draw past the edges.
        window.with_content_mask(Some(ev_gui::ContentMask { bounds }), |window| {
            self.paint_clipped(bounds, painted, window, cx);
        });
    }
}

impl FileEditorElement {
    fn paint_clipped(
        &mut self,
        bounds: Bounds<Pixels>,
        painted: &mut Painted,
        window: &mut Window,
        cx: &mut App,
    ) {
        let editor = self.editor.read(cx);
        let focus = editor.focus.clone();
        let first = editor.first_line;
        let current_row = editor.buffer.row(editor.cursor());
        let markers: Vec<_> = (first..=first + editor.visible_rows)
            .map(|row| editor.changes.marker(row, editor.buffer.revision()))
            .collect();
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.editor.clone()),
            cx,
        );
        for quad in painted.underlays() {
            window.paint_quad(quad);
        }
        let Some(shaped) = painted.shaped.take() else {
            return;
        };
        let style = window.text_style();
        let mut number_style = style.clone();
        number_style.font_size = px(11.).into();
        let height = shaped.line_height;
        for (row, line) in shaped.lines.iter().enumerate() {
            let origin = shaped.bounds.origin + point(px(0.), line.top);
            let active = first + row == current_row;
            let number = (first + row + 1).to_string();
            let marker = markers.get(row).copied().unwrap_or_default();
            let color = match marker.kind {
                changes::Kind::Added => theme::added(),
                changes::Kind::Modified => theme::accent(),
                changes::Kind::Unchanged if active => theme::muted(),
                changes::Kind::Unchanged => theme::faint(),
            };
            if marker.deleted {
                let at = bounds.origin + point(px(6.), line.top + height / 2.);
                window.paint_quad(fill(
                    Bounds::new(at, size(px(6.), px(2.))),
                    theme::removed(),
                ));
            }
            if let Some(gutter) = shape(window, &number_style, number, color.into()) {
                let width = gutter.unwrapped_layout.width;
                let at = bounds.origin + point(GUTTER - px(16.) - width, line.top);
                let _ = gutter.paint(at, height, TextAlign::Left, Some(bounds), window, cx);
            }
            let _ = line
                .layout
                .paint(origin, height, TextAlign::Left, Some(bounds), window, cx);
        }
        if focus.is_focused(window)
            && let Some(cursor) = painted.cursor.take()
        {
            window.paint_quad(cursor);
        }
        self.editor
            .update(cx, |editor, _| editor.shaped = Some(shaped));
    }
}

impl FileEditor {
    fn key_down(
        &mut self,
        event: &ev_gui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_key_down(event);
        if !self.buffer.insert
            && self.selected.is_empty()
            && self.marked.is_none()
            && !event.keystroke.modifiers.platform
            && !event.keystroke.modifiers.control
            && let Some(key) = event.keystroke.key_char.as_ref()
        {
            self.sync_command(key, cx);
            window.prevent_default();
            cx.stop_propagation();
        }
    }

    fn document(&self, cx: &mut Context<Self>) -> ev_gui::Div {
        div()
            .flex()
            .flex_col()
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .font_family("Menlo")
            .text_size(px(13.))
            .line_height(px(20.))
            .text_color(theme::code())
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .when(self.search.prompt.is_none(), |document| {
                document
                    .key_context(CONTEXT)
                    .on_action(cx.listener(Self::backspace))
                    .on_action(cx.listener(|e, _: &Delete, window, cx| {
                        if e.buffer.visual_mode().is_some() {
                            e.sync_command("d", cx);
                        } else {
                            e.delete_to(e.next_boundary(), window, cx);
                        }
                    }))
                    .on_action(cx.listener(|e, _: &DeleteWordLeft, window, cx| {
                        e.delete_to(previous_word(e.text(), e.cursor()), window, cx);
                    }))
                    .on_action(cx.listener(|e, _: &DeleteToLineStart, window, cx| {
                        e.delete_to_line_start(window, cx);
                    }))
                    .on_action(cx.listener(Self::left))
                    .on_action(cx.listener(Self::right))
                    .on_action(cx.listener(|e, _: &Up, _, cx| e.step_row(false, false, cx)))
                    .on_action(cx.listener(|e, _: &Down, _, cx| e.step_row(true, false, cx)))
                    .on_action(cx.listener(|e, _: &WordLeft, _, cx| e.word_left(false, cx)))
                    .on_action(cx.listener(|e, _: &WordRight, _, cx| e.word_right(false, cx)))
                    .on_action(cx.listener(|e, _: &LineStart, _, cx| e.line_start(false, cx)))
                    .on_action(cx.listener(|e, _: &LineEnd, _, cx| e.line_end(false, cx)))
                    .on_action(cx.listener(|e, _: &TextStart, _, cx| e.move_to(0, cx)))
                    .on_action(cx.listener(|e, _: &TextEnd, _, cx| e.move_to(e.text().len(), cx)))
                    .on_action(cx.listener(|e, _: &SelectLeft, _, cx| {
                        e.select_to(e.previous_boundary(), cx);
                    }))
                    .on_action(cx.listener(|e, _: &SelectRight, _, cx| {
                        e.select_to(e.next_boundary(), cx);
                    }))
                    .on_action(cx.listener(|e, _: &SelectUp, _, cx| e.step_row(false, true, cx)))
                    .on_action(cx.listener(|e, _: &SelectDown, _, cx| e.step_row(true, true, cx)))
                    .on_action(cx.listener(|e, _: &SelectWordLeft, _, cx| e.word_left(true, cx)))
                    .on_action(cx.listener(|e, _: &SelectWordRight, _, cx| e.word_right(true, cx)))
                    .on_action(cx.listener(|e, _: &SelectLineStart, _, cx| e.line_start(true, cx)))
                    .on_action(cx.listener(|e, _: &SelectLineEnd, _, cx| e.line_end(true, cx)))
                    .on_action(cx.listener(|e, _: &SelectAll, _, cx| e.select_everything(cx)))
                    .on_action(cx.listener(Self::newline))
                    .on_action(cx.listener(|e, _: &Tab, window, cx| {
                        if e.buffer.insert {
                            e.replace_text_in_range(None, "\t", window, cx);
                        }
                    }))
                    .on_action(cx.listener(|e, _: &Save, _, cx| {
                        e.reset_insert_escape();
                        cx.emit(FileEditorEvent::Save);
                    }))
                    .on_action(cx.listener(Self::escape_mode))
                    .on_action(cx.listener(|e, _: &Undo, _, cx| e.sync_command("u", cx)))
                    .on_action(cx.listener(|e, _: &Redo, _, cx| e.sync_command("ctrl-r", cx)))
                    .on_key_down(cx.listener(Self::key_down))
                    .on_scroll_wheel(cx.listener(|editor, e: &ev_gui::ScrollWheelEvent, _, cx| {
                        editor.scroll(e.delta, cx);
                        cx.stop_propagation();
                    }))
                    .on_action(cx.listener(Self::visual_block))
                    .on_action(cx.listener(Self::scroll_down))
                    .on_action(cx.listener(Self::paste))
                    .on_action(cx.listener(Self::cut))
                    .on_action(cx.listener(Self::copy))
            })
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .child(FileEditorElement {
                editor: cx.entity(),
            })
    }
}

impl Render for FileEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.focus_search(window, cx);
        let document = self.document(cx);
        let controls = if let Some(input) = self.search.prompt.clone() {
            let me = cx.weak_entity();
            crate::find::row(
                input,
                "SOURCE",
                self.search.count(),
                std::rc::Rc::new(move |event, _, cx| {
                    let _ = me.update(cx, |editor, cx| match event {
                        crate::find::Event::Close | crate::find::Event::Document => {
                            editor.finish_search(true, cx);
                        }
                        crate::find::Event::Commit => editor.finish_search(false, cx),
                        crate::find::Event::Next | crate::find::Event::Previous => {
                            editor
                                .navigate_prompt(matches!(event, crate::find::Event::Previous), cx);
                        }
                        crate::find::Event::Query(_) => {}
                    });
                }),
            )
            .into_any_element()
        } else if self.search.bar_open {
            let bar = self.search.bar.clone().unwrap();
            bar.update(cx, |bar, cx| bar.set_count(self.search.count(), cx));
            bar.into_any_element()
        } else {
            let me = cx.weak_entity();
            div()
                .debug_selector(|| "footer-wrapper".into())
                .relative()
                .flex()
                .flex_col()
                .h(footer::HEIGHT)
                .flex_shrink_0()
                .child(footer::Footer {
                    editor: cx.entity(),
                })
                .child(
                    div()
                        .absolute()
                        .right_0()
                        .top_0()
                        .child(crate::find::launcher(move |window, cx| {
                            let _ = me.update(cx, |editor, cx| editor.open_find(window, cx));
                        })),
                )
                .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .child(document)
            .child(controls)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_gui::ScrollDelta;

    #[test]
    fn wheel_pixels_move_the_view_pixel_for_pixel() {
        let lh = px(20.);
        // slow trackpad movement adds up instead of jumping whole rows.
        let mut at = (0, px(0.));
        for _ in 0..3 {
            at = scrolled(at, px(-5.), lh, 100);
        }
        assert_eq!(at, (0, px(15.)));
        assert_eq!(scrolled(at, px(-5.), lh, 100), (1, px(0.)));
        // a fast flick moves as far as it says, no more.
        assert_eq!(scrolled((1, px(0.)), px(-45.), lh, 100), (3, px(5.)));
        // a positive delta scrolls back across a row edge.
        assert_eq!(scrolled((3, px(5.)), px(10.), lh, 100), (2, px(15.)));
        // the view stops at the first and the last row.
        assert_eq!(scrolled((1, px(4.)), px(100.), lh, 100), (0, px(0.)));
        assert_eq!(scrolled((99, px(0.)), px(-100.), lh, 100), (100, px(0.)));
        // deep in a long file, whole pixels still count.
        assert_eq!(
            scrolled((900_000, px(0.)), px(-1.), lh, 1_000_000),
            (900_000, px(1.))
        );
    }

    #[ev_gui::test]
    fn wheel_lines_scroll_by_the_row_height(cx: &mut ev_gui::TestAppContext) {
        let text = "x\n".repeat(50);
        let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new(text, 1, cx));
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| {
                editor.line_height = px(20.);
                for _ in 0..3 {
                    editor.sync_command("j", cx);
                }
                editor.scroll(ScrollDelta::Lines(point(0., -3.)), cx);
                assert_eq!((editor.first_line, editor.offset), (3, px(0.)));
                editor.scroll(ScrollDelta::Pixels(point(px(0.), px(-8.))), cx);
                assert_eq!((editor.first_line, editor.offset), (3, px(8.)));
                // a command on the partly hidden top row shows it whole.
                editor.sync_command("0", cx);
                assert_eq!((editor.first_line, editor.offset), (3, px(0.)));
                // ctrl-e scrolls to the next whole row.
                editor.scroll(ScrollDelta::Pixels(point(px(0.), px(-8.))), cx);
                editor.scroll_down(&ScrollDown, window, cx);
                assert_eq!((editor.first_line, editor.offset), (4, px(0.)));
            });
        });
    }

    #[test]
    fn local_grapheme_boundaries_match_a_whole_text_scan() {
        let text = "ab\u{301}c \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} d\r\ne\u{301}\u{301}f";
        let all: Vec<usize> = text.grapheme_indices(true).map(|(i, _)| i).collect();
        let buffer = Buffer::new(text.into());
        for offset in all.iter().copied().chain([text.len()]) {
            let before = all
                .iter()
                .rev()
                .find(|i| **i < offset)
                .copied()
                .unwrap_or(0);
            let after = all
                .iter()
                .find(|i| **i > offset)
                .copied()
                .unwrap_or(text.len());
            assert_eq!(buffer.previous_at(offset), before, "before {offset}");
            assert_eq!(buffer.next_at(offset), after, "after {offset}");
        }
    }
}

#[cfg(test)]
mod native_tests {
    use super::*;
    use ev_gui::TestAppContext;

    #[ev_gui::test]
    fn reference_navigation_preserves_text_baseline_and_undo(cx: &mut TestAppContext) {
        cx.update(|cx| cx.bind_keys(bindings()));
        let (editor, cx) =
            cx.add_window_view(|_, cx| FileEditor::new("one\ntwo\nthree".into(), 1, cx));
        cx.update(|window, cx| window.focus(&editor.read(cx).focus));
        cx.simulate_keystrokes("i");
        cx.simulate_input("new ");
        cx.simulate_keystrokes("escape");
        editor.update(cx, |editor, cx| {
            editor.navigate(2, cx);
            assert_eq!(editor.buffer.row(editor.cursor()), 1);
            editor.navigate(3, cx);
            assert_eq!(editor.buffer.row(editor.cursor()), 2);
            assert_eq!(editor.text(), "new one\ntwo\nthree");
            assert!(editor.dirty());
        });
        cx.simulate_keystrokes("u");
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.text(), "one\ntwo\nthree");
            assert!(!editor.dirty());
        });
    }

    #[ev_gui::test]
    fn dirty_follows_a_new_baseline_at_the_same_revision(cx: &mut TestAppContext) {
        let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("old".into(), 1, cx));
        editor.update(cx, |editor, cx| {
            assert!(!editor.dirty());
            editor.saved("other".into(), cx);
            assert!(editor.dirty());
            // a new buffer starts at the revision the last answer holds for.
            editor.replace("new".into(), 1, cx);
            assert!(!editor.dirty());
        });
    }

    #[ev_gui::test]
    fn focused_native_input_groups_history_and_preserves_newer_typing(cx: &mut TestAppContext) {
        cx.update(|cx| cx.bind_keys(bindings()));
        let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("old".into(), 1, cx));
        cx.update(|window, cx| window.focus(&editor.read(cx).focus));
        cx.simulate_keystrokes("i");
        cx.simulate_input("new");
        cx.simulate_keystrokes("escape");
        editor.read_with(cx, |editor, _| assert_eq!(editor.text(), "newold"));
        cx.simulate_keystrokes("u");
        editor.read_with(cx, |editor, _| assert_eq!(editor.text(), "old"));
        cx.simulate_keystrokes("ctrl-r");
        editor.update(cx, |editor, cx| {
            editor.saved("old".into(), cx);
            assert_eq!(editor.text(), "newold");
            assert!(editor.dirty());
        });
    }

    #[test]
    fn tabs_preserve_original_byte_offsets() {
        let (text, map) = display_segment("a\t😀", 0);
        assert_eq!(text, "a   😀");
        assert_eq!(map, vec![(0, 0), (1, 1), (2, 4), (6, 8)]);
        assert_eq!(display_segment("short", 100).1, vec![(5, 0)]);
    }
}

#[cfg(test)]
mod boundary_tests {
    use super::*;
    use ev_gui::TestAppContext;
    use std::{cell::RefCell, rc::Rc};

    #[ev_gui::test]
    fn save_commands_and_noop_input_emit_only_their_events(cx: &mut TestAppContext) {
        cx.update(|cx| cx.bind_keys(bindings()));
        let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("same".into(), 1, cx));
        let events = Rc::new(RefCell::new(Vec::new()));
        let observed = events.clone();
        cx.update(|window, cx| {
            window.focus(&editor.read(cx).focus);
            cx.subscribe(&editor, move |_, event: &FileEditorEvent, _| {
                observed.borrow_mut().push(*event);
            })
            .detach();
        });
        cx.simulate_keystrokes("cmd-s");
        cx.simulate_input(":w");
        cx.simulate_keystrokes("enter");
        assert_eq!(
            *events.borrow(),
            vec![FileEditorEvent::Save, FileEditorEvent::Save]
        );
        cx.simulate_keystrokes("i");
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| {
                editor.replace_text_in_range(Some(0..4), "same", window, cx);
            });
        });
        assert_eq!(events.borrow().len(), 2);
        cx.simulate_input("!");
        assert_eq!(events.borrow().last(), Some(&FileEditorEvent::Changed));
    }

    #[ev_gui::test]
    fn quit_commands_emit_intent_without_changing_text(cx: &mut TestAppContext) {
        cx.update(|cx| cx.bind_keys(bindings()));
        let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("draft".into(), 1, cx));
        let events = Rc::new(RefCell::new(Vec::new()));
        let observed = events.clone();
        cx.update(|window, cx| {
            window.focus(&editor.read(cx).focus);
            cx.subscribe(&editor, move |_, event: &FileEditorEvent, _| {
                observed.borrow_mut().push(*event);
            })
            .detach();
        });
        for command in [":q", ":wq", ":q!"] {
            cx.simulate_input(command);
            cx.simulate_keystrokes("enter");
        }
        assert_eq!(
            *events.borrow(),
            vec![
                FileEditorEvent::Quit,
                FileEditorEvent::SaveAndQuit,
                FileEditorEvent::ForceQuit
            ]
        );
        editor.read_with(cx, |editor, _| assert_eq!(editor.text(), "draft"));
    }

    #[ev_gui::test]
    fn native_composition_uses_utf16_and_undoes_as_one_block(cx: &mut TestAppContext) {
        let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("😀".into(), 1, cx));
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| {
                editor.sync_command("a", cx);
                editor.replace_and_mark_text_in_range(None, "に", Some(1..1), window, cx);
                assert_eq!(editor.marked_text_range(window, cx), Some(2..3));
                editor.replace_text_in_range(None, "日本", window, cx);
                assert_eq!(editor.text(), "😀日本");
                assert_eq!(editor.marked_text_range(window, cx), None);
                editor.escape_mode(&Escape, window, cx);
                editor.sync_command("u", cx);
                assert_eq!(editor.text(), "😀");
            });
        });
    }

    #[ev_gui::test]
    fn viewport_and_footer_fill_the_editor_after_resize(cx: &mut TestAppContext) {
        let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("row\n".repeat(200), 1, cx));
        for height in [900., 400., 1200.] {
            cx.simulate_resize(size(px(800.), px(height)));
            cx.update(|window, cx| window.draw(cx).clear());
            editor.read_with(cx, |editor, _| {
                let footer = editor.footer;
                let shaped = editor.shaped.as_ref().expect("viewport painted");
                assert_eq!(shaped.bounds.origin.y, px(0.));
                assert_eq!(shaped.bounds.bottom(), footer.top());
                assert_eq!(footer.bottom(), px(height));
                assert_eq!(editor.line_height, px(20.));
                assert_eq!(shaped.lines.len(), editor.visible_rows);
            });
        }
    }

    #[ev_gui::test]
    fn one_mebibyte_shapes_only_a_viewport(cx: &mut TestAppContext) {
        let row = "a\t😀\n";
        let mut content = row.repeat(1024 * 1024 / row.len());
        content.push_str(&"x".repeat(1024 * 1024 - content.len()));
        assert_eq!(content.len(), 1024 * 1024);
        let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new(content, 1, cx));
        cx.update(|window, cx| window.focus(&editor.read(cx).focus));
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            let shaped = editor.shaped.as_ref().expect("viewport painted");
            assert!(shaped.lines.len() <= editor.visible_rows);
            assert!(shaped.lines.len() < 256);
            assert!(shaped.lines.iter().all(|l| l.map.len() <= 257));
        });
    }
}

#[cfg(test)]
mod hit_tests {
    use super::*;

    #[ev_gui::test]
    fn clicking_after_a_tab_positions_at_the_original_unicode_byte(
        gcx: &mut ev_gui::TestAppContext,
    ) {
        let (editor, cx) = gcx.add_window_view(|_, cx| FileEditor::new("a\t😀z".into(), 1, cx));
        cx.update(|window, cx| window.focus(&editor.read(cx).focus));
        cx.run_until_parked();
        let at = editor.read_with(cx, |editor, _| {
            let shaped = editor.shaped.as_ref().unwrap();
            shaped.bounds.origin + shaped.position(2) + point(px(0.), shaped.line_height * 0.5)
        });
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| {
                editor.mouse_down(
                    &MouseDownEvent {
                        position: at,
                        button: MouseButton::Left,
                        ..Default::default()
                    },
                    window,
                    cx,
                );
                assert_eq!(editor.cursor(), 2);
            });
        });
    }

    #[ev_gui::test]
    fn a_single_mebibyte_line_does_not_shape_a_mebibyte(gcx: &mut ev_gui::TestAppContext) {
        let (editor, cx) =
            gcx.add_window_view(|_, cx| FileEditor::new("x".repeat(1024 * 1024), 1, cx));
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            let shaped = editor.shaped.as_ref().unwrap();
            assert_eq!(shaped.lines.len(), 1);
            assert!(shaped.lines[0].layout.len() <= 256);
        });
    }
}

#[cfg(test)]
mod scope_tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};

    actions!(file_editor_scope_tests, [PromptEnter, PromptEscape]);

    struct Prompt {
        focus: FocusHandle,
        events: Rc<Cell<usize>>,
    }

    impl Render for Prompt {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .key_context("Editor")
                .track_focus(&self.focus)
                .on_action(cx.listener(|prompt, _: &PromptEnter, _, _| {
                    prompt.events.set(prompt.events.get() + 1);
                }))
                .on_action(cx.listener(|prompt, _: &PromptEscape, _, _| {
                    prompt.events.set(prompt.events.get() + 1);
                }))
                .child("prompt")
        }
    }

    #[ev_gui::test]
    fn file_bindings_leave_prompt_enter_and_escape_unchanged(cx: &mut ev_gui::TestAppContext) {
        cx.update(|cx| {
            cx.bind_keys(bindings());
            cx.bind_keys([
                KeyBinding::new("enter", PromptEnter, Some("Editor")),
                KeyBinding::new("escape", PromptEscape, Some("Editor")),
            ]);
        });
        let count = Rc::new(Cell::new(0));
        let observed = count.clone();
        let (prompt, cx) = cx.add_window_view(|_, cx| Prompt {
            focus: cx.focus_handle(),
            events: observed,
        });
        cx.update(|window, cx| window.focus(&prompt.read(cx).focus));
        cx.simulate_keystrokes("enter escape");
        assert_eq!(count.get(), 2);
    }
}

#[cfg(test)]
mod review_regressions {
    use super::*;

    #[ev_gui::test]
    fn narrow_viewport_reveals_new_tabs_and_wide_text(cx: &mut ev_gui::TestAppContext) {
        let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new(String::new(), 1, cx));
        cx.update(|window, cx| {
            for text in [
                "abcdefghijklmnopqrstuvwxyz",
                "\t\t\t\t\t",
                "界😀界😀界😀界😀",
            ] {
                editor.update(cx, |editor, cx| {
                    editor.buffer.insert = true;
                    editor.selected = 0..editor.text().len();
                    editor.replace_text_in_range(None, text, window, cx);
                });
                let mut element = FileEditorElement {
                    editor: editor.clone(),
                };
                let painted = element.prepaint(
                    None,
                    Bounds::new(point(px(0.), px(0.)), size(px(90.), px(100.))),
                    &mut (),
                    window,
                    cx,
                );
                let shaped = painted.shaped.unwrap();
                let cursor = editor.read(cx).cursor();
                assert!(
                    shaped.position(cursor).x + px(1.5) <= shaped.bounds.size.width,
                    "cursor must fit after shaping {text:?}"
                );
                assert!(shaped.lines.iter().all(|l| l.map.len() <= 257));
            }
        });
    }

    #[ev_gui::test]
    fn up_at_first_visible_row_is_not_beginning_of_file(cx: &mut ev_gui::TestAppContext) {
        let (editor, cx) =
            cx.add_window_view(|_, cx| FileEditor::new("abcdef\nabcdef\nabcdef".into(), 2, cx));
        cx.run_until_parked();
        editor.update(cx, |editor, cx| {
            editor.buffer.insert = true;
            editor.move_to(11, cx);
            editor.step_row(false, true, cx);
            assert_eq!(editor.cursor(), 4);
            assert_eq!(editor.selected, 4..11);
        });
    }

    #[ev_gui::test]
    fn input_before_repaint_moves_to_adjacent_line(cx: &mut ev_gui::TestAppContext) {
        let (editor, cx) =
            cx.add_window_view(|_, cx| FileEditor::new("abcdef\nabcdef\nabcdef".into(), 1, cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| {
                editor.buffer.insert = true;
                editor.move_to(2, cx);
                editor.replace_text_in_range(None, "界", window, cx);
                assert!(editor.shaped().is_none());
                editor.step_row(true, false, cx);
                assert_eq!(editor.cursor(), 13);
                editor.step_row(false, true, cx);
                assert_eq!(editor.cursor(), 5);
            });
        });
    }

    #[ev_gui::test]
    fn viewport_edges_and_stale_shapes_keep_adjacent_lines(cx: &mut ev_gui::TestAppContext) {
        let (editor, cx) =
            cx.add_window_view(|_, cx| FileEditor::new("abcdef\nxy\nabcdef\nabcdef".into(), 1, cx));
        cx.run_until_parked();
        editor.update(cx, |editor, cx| {
            editor.buffer.insert = true;
            editor.selected = 4..4;
            editor.shaped.as_mut().unwrap().lines.truncate(1);
            editor.step_row(true, true, cx);
            assert_eq!(editor.cursor(), 9);
            assert_eq!(editor.selected, 4..9);
            editor.shaped.as_mut().unwrap().revision = u64::MAX;
            editor.step_row(true, false, cx);
            assert_eq!(editor.cursor(), 14);
            editor.step_row(false, true, cx);
            assert_eq!(editor.cursor(), 9);
            editor.step_row(false, false, cx);
            assert_eq!(editor.cursor(), 4);
        });
    }

    #[ev_gui::test]
    fn crlf_lines_draw_without_the_return_and_enter_keeps_it(cx: &mut ev_gui::TestAppContext) {
        cx.update(|cx| cx.bind_keys(bindings()));
        let (editor, cx) =
            cx.add_window_view(|_, cx| FileEditor::new("ab\r\ncd\r\n".into(), 1, cx));
        cx.update(|window, cx| window.focus(&editor.read(cx).focus));
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            let shaped = editor.shaped.as_ref().unwrap();
            assert!(shaped.lines.iter().all(|l| l.map.last().unwrap().0 <= 2));
        });
        cx.simulate_keystrokes("$ a enter");
        cx.simulate_input("x");
        cx.simulate_keystrokes("escape");
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.text(), "ab\r\nx\r\ncd\r\n");
        });
        cx.write_to_clipboard(ClipboardItem::new_string("1\n2".into()));
        cx.simulate_keystrokes("cmd-v escape");
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.text(), "ab\r\n1\r\n2x\r\ncd\r\n");
        });
    }

    #[ev_gui::test]
    fn enter_on_the_last_visible_row_scrolls_to_the_new_line(cx: &mut ev_gui::TestAppContext) {
        let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("a\nb\nc".into(), 3, cx));
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| {
                editor.visible_rows = 3;
                editor.viewport_height = editor.line_height * 3.;
                editor.first_line = 0;
                editor.sync_command("i", cx);
                editor.replace_text_in_range(None, "\n", window, cx);
                assert_eq!(editor.first_line, 1);
            });
        });
    }
}
