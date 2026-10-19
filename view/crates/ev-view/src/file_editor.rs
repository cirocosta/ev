//! native file text viewport with a deliberately small vim command set.
#[path = "file_editor/buffer.rs"]
mod buffer;
#[cfg(feature = "perf")]
#[path = "file_editor/perf.rs"]
pub mod perf;
use buffer::Buffer;
use std::ops::Range;

use gpui::{
    App, AvailableSpace, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    GlobalElementId, KeyBinding, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PaintQuad, Pixels, Point, SharedString, Style, TextAlign, TextRun,
    UTF16Selection, Window, WrappedLine, actions, div, fill, point, prelude::*, px, relative, size,
};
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
        KeyBinding::new("cmd-v", Paste, c),
        KeyBinding::new("cmd-x", Cut, c),
        KeyBinding::new("cmd-c", Copy, c),
    ]
}

/// what the reader asked of the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileEditorEvent {
    Save,
    Changed,
}

pub struct FileEditor {
    baseline: String,
    buffer: Buffer,
    first_line: usize,
    horizontal: usize,
    visible_rows: usize,
    focus: FocusHandle,
    _path: SharedString,
    selected: Range<usize>,
    reversed: bool,
    /// text an input method is composing.
    marked: Option<Range<usize>>,
    shaped: Option<Shaped>,
    /// counts changes to the text, so a layout of older text is not used.
    revision: u64,
    selecting: bool,
    /// where a run of up and down moves aims, so it keeps its column.
    goal: Option<Pixels>,
    goal_column: Option<usize>,
    reveal_pending: bool,
    text_width: Pixels,
}

impl EventEmitter<FileEditorEvent> for FileEditor {}

impl Focusable for FileEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The grapheme boundary before `offset`.
fn previous_grapheme(text: &str, offset: usize) -> usize {
    text[..offset]
        .grapheme_indices(true)
        .next_back()
        .map_or(0, |(i, _)| i)
}

/// The grapheme boundary after `offset`.
fn next_grapheme(text: &str, offset: usize) -> usize {
    text[offset..]
        .grapheme_indices(true)
        .nth(1)
        .map_or(text.len(), |(i, _)| offset + i)
}

/// Lines longer than this, in bytes, count characters for the status.
const LONG_LINE: usize = 16 * 1024;

impl FileEditor {
    fn status(&self) -> String {
        let cursor = self.cursor();
        let row = self.buffer.text[..cursor]
            .bytes()
            .filter(|b| *b == b'\n')
            .count()
            + 1;
        let before = &self.buffer.text[line_start(&self.buffer.text, cursor)..cursor];
        // a long line (minified JSON) counts characters, a fast scan, not
        // graphemes, on each frame.
        let column = if before.len() > LONG_LINE {
            before.chars().count()
        } else {
            before.graphemes(true).count()
        } + 1;
        format!(
            "{} {}  {}  {}:{}",
            self.buffer.status(),
            if self.buffer.insert {
                "INSERT"
            } else {
                "NORMAL"
            },
            if self.dirty() { "[+]" } else { "" },
            row,
            column
        )
    }

    pub fn new(
        path: impl Into<SharedString>,
        content: String,
        line: usize,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut editor = Self::empty(path, cx);
        editor.replace(content, line, cx);
        editor
    }
    pub fn dirty(&self) -> bool {
        self.buffer.text != self.baseline
    }
    pub fn saved(&mut self, content: String, cx: &mut Context<Self>) {
        self.baseline = content;
        cx.notify();
    }
    pub fn focus(&self, window: &mut Window, _: &App) {
        window.focus(&self.focus);
    }
    pub fn replace(&mut self, content: String, line: usize, cx: &mut Context<Self>) {
        if self.buffer.text != content {
            cx.emit(FileEditorEvent::Changed);
        }
        self.baseline.clone_from(&content);
        self.buffer = Buffer::new(content);
        self.buffer.goto(line);
        self.selected = self.buffer.cursor..self.buffer.cursor;
        self.first_line = self.buffer.text[..self.buffer.cursor]
            .bytes()
            .filter(|b| *b == b'\n')
            .count();
        self.marked = None;
        self.goal = None;
        self.goal_column = None;
        self.selecting = false;
        self.shaped = None;
        self.reversed = false;
        self.horizontal = 0;
        self.reveal();
        self.revision += 1;
        cx.notify();
    }
    fn sync_command(&mut self, key: &str, cx: &mut Context<Self>) {
        let before =
            matches!(key, "x" | "d" | "o" | "O" | "u" | "ctrl-r").then(|| self.buffer.text.clone());
        self.buffer.cursor = self.cursor();
        if matches!(key, "u" | "ctrl-r") && self.buffer.insert {
            self.buffer.escape();
        }
        let save = self.buffer.command(key);
        self.selected = self.buffer.cursor..self.buffer.cursor;
        self.marked = None;
        if save {
            cx.emit(FileEditorEvent::Save);
        }
        if before.is_some_and(|text| text != self.buffer.text) {
            self.revision += 1;
            cx.emit(FileEditorEvent::Changed);
        }
        self.reveal();
        cx.notify();
    }
    fn reveal(&mut self) {
        self.reveal_pending = true;
        let row = self.buffer.text[..self.cursor()]
            .bytes()
            .filter(|b| *b == b'\n')
            .count();
        if row < self.first_line {
            self.first_line = row;
        } else if row >= self.first_line + self.visible_rows {
            self.first_line = row.saturating_sub(self.visible_rows.saturating_sub(1));
        }
    }
    /// measure fresh text, including input that has not been painted yet.
    fn reveal_horizontal(
        &mut self,
        window: &mut Window,
        style: &gpui::TextStyle,
        font_size: Pixels,
    ) {
        if !self.reveal_pending {
            return;
        }
        self.reveal_pending = false;
        let cursor = self.cursor();
        let start = line_start(&self.buffer.text, cursor);
        let column = self.buffer.text[start..cursor].graphemes(true).count();
        self.horizontal = self.horizontal.min(column).max(column.saturating_sub(255));
        let original = &self.buffer.text[start..line_end(&self.buffer.text, cursor)];
        let (display, map) = display_segment(original, self.horizontal);
        let text: SharedString = display.into();
        let run = TextRun {
            len: text.len(),
            font: style.font(),
            color: style.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let Some(line) = shape(window, &text, &[run], font_size, None)
            .into_iter()
            .next()
        else {
            return;
        };
        let local = cursor - start;
        let index = map
            .iter()
            .find(|(original, _)| *original == local)
            .map_or(0, |(_, i)| *i);
        let width = if self.buffer.insert { px(1.5) } else { px(8.) };
        let excess =
            line.unwrapped_layout.x_for_index(index) - (self.text_width - width).max(px(0.));
        if excess > px(0.) {
            let advance = map
                .iter()
                .take_while(|(original, _)| *original <= local)
                .position(|(_, i)| line.unwrapped_layout.x_for_index(*i) >= excess)
                .unwrap_or(column - self.horizontal);
            self.horizontal += advance;
        }
    }

    /// moves the viewport by a scroll wheel's movement: three rows, or
    /// eight columns, a step.
    fn scroll(&mut self, movement: Point<Pixels>, cx: &mut Context<Self>) {
        if movement.x < px(0.) {
            self.horizontal += 8;
        } else if movement.x > px(0.) {
            self.horizontal = self.horizontal.saturating_sub(8);
        }
        if movement.y > px(0.) {
            self.first_line = self.first_line.saturating_sub(3);
        } else if movement.y < px(0.) {
            self.first_line =
                (self.first_line + 3).min(self.buffer.text.bytes().filter(|b| *b == b'\n').count());
        }
        cx.notify();
    }

    fn escape_mode(&mut self, _: &Escape, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.cursor = self.cursor();
        self.buffer.escape();
        self.selected = self.buffer.cursor..self.buffer.cursor;
        self.marked = None;
        cx.notify();
    }
    fn empty(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            baseline: String::new(),
            buffer: Buffer::default(),
            first_line: 0,
            horizontal: 0,
            visible_rows: 25,
            focus: cx.focus_handle(),
            _path: placeholder.into(),
            selected: 0..0,
            reversed: false,
            marked: None,
            shaped: None,
            revision: 0,
            selecting: false,
            goal: None,
            goal_column: None,
            reveal_pending: true,
            text_width: px(0.),
        }
    }

    pub fn text(&self) -> &str {
        &self.buffer.text
    }

    /// the layout of the text as it is now; none while the placeholder
    /// shows or before the text is drawn again after a change.
    fn shaped(&self) -> Option<&Shaped> {
        self.shaped.as_ref().filter(|s| s.revision == self.revision)
    }

    /// an offset made safe to slice at: within the text, on a character.
    fn clamp(&self, offset: usize) -> usize {
        let mut offset = offset.min(self.buffer.text.len());
        while !self.buffer.text.is_char_boundary(offset) {
            offset -= 1;
        }
        offset
    }

    fn cursor(&self) -> usize {
        if self.reversed {
            self.selected.start
        } else {
            self.selected.end
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected = offset..offset;
        self.reversed = false;
        self.goal = None;
        self.goal_column = None;
        self.reveal();
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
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

    // boundaries come from the text next to the offset: segmenting from
    // the far end of a large file cost about 10 ms a keystroke.
    fn previous_boundary(&self, offset: usize) -> usize {
        previous_grapheme(&self.buffer.text, offset)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        next_grapheme(&self.buffer.text, offset)
    }

    /// the offset one row above or below the cursor, in the column the
    /// moves started in.
    fn vertical(&mut self, down: bool) -> usize {
        let cursor = self.cursor();
        let start = line_start(&self.buffer.text, cursor);
        let column = self.buffer.text[start..cursor].graphemes(true).count();
        let preferred = *self.goal_column.get_or_insert(column);
        let Some(target) = adjacent_line(&self.buffer.text, cursor, down) else {
            return cursor;
        };
        if column == preferred {
            self.capture_vertical_goal(start, cursor);
        }
        if let Some(shaped) = self.shaped()
            && let Some((_, top, _)) = shaped.lines.iter().find(|(s, _, _)| *s == target)
            && let Some(x) = self.goal
        {
            return self.clamp(shaped.index(point(x, *top)));
        }
        let end = line_end(&self.buffer.text, target);
        target
            + self.buffer.text[target..end]
                .grapheme_indices(true)
                .nth(preferred)
                .map_or(end - target, |(i, _)| i)
    }

    fn capture_vertical_goal(&mut self, start: usize, cursor: usize) {
        if let Some(shaped) = self.shaped()
            && shaped.lines.iter().any(|(s, _, _)| *s == start)
        {
            let x = shaped.position(cursor).x;
            self.goal.get_or_insert(x);
        }
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        let to = if self.selected.is_empty() {
            self.previous_boundary(self.cursor())
        } else {
            self.selected.start
        };
        self.move_to(to, cx);
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        let to = if self.selected.is_empty() {
            self.next_boundary(self.cursor())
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
        if select {
            self.select_to(to, cx);
        } else {
            self.move_to(to, cx);
        }
        self.goal = goal;
        self.goal_column = column;
    }

    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        self.step_row(false, false, cx);
    }

    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        self.step_row(true, false, cx);
    }

    fn word_left(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(previous_word(&self.buffer.text, self.cursor()), cx);
    }

    fn word_right(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(next_word(&self.buffer.text, self.cursor()), cx);
    }

    fn line_start_action(&mut self, _: &LineStart, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(line_start(&self.buffer.text, self.cursor()), cx);
    }

    fn line_end_action(&mut self, _: &LineEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(line_end(&self.buffer.text, self.cursor()), cx);
    }

    fn text_start(&mut self, _: &TextStart, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn text_end(&mut self, _: &TextEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.buffer.text.len(), cx);
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor()), cx);
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.step_row(false, true, cx);
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.step_row(true, true, cx);
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(previous_word(&self.buffer.text, self.cursor()), cx);
    }

    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(next_word(&self.buffer.text, self.cursor()), cx);
    }

    fn select_line_start(&mut self, _: &SelectLineStart, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(line_start(&self.buffer.text, self.cursor()), cx);
    }

    fn select_line_end(&mut self, _: &SelectLineEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(line_end(&self.buffer.text, self.cursor()), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.select_everything(cx);
    }

    /// selects all the text, so that typing replaces it.
    pub fn select_everything(&mut self, cx: &mut Context<Self>) {
        self.selected = 0..self.buffer.text.len();
        self.reversed = false;
        cx.notify();
    }

    /// deletes the selection, or else the text from the cursor to `to`.
    fn delete_to(&mut self, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_empty() {
            self.select_to(to, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if !self.buffer.insert {
            self.sync_command(
                if self.buffer.status().starts_with(':') {
                    "backspace"
                } else {
                    "h"
                },
                cx,
            );
            return;
        }
        self.delete_to(self.previous_boundary(self.cursor()), window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        self.delete_to(self.next_boundary(self.cursor()), window, cx);
    }

    fn delete_word_left(
        &mut self,
        _: &DeleteWordLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.delete_to(previous_word(&self.buffer.text, self.cursor()), window, cx);
    }

    fn delete_to_line_start(
        &mut self,
        _: &DeleteToLineStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = line_start(&self.buffer.text, self.cursor());
        // at the start of a line, join it to the one above.
        let start = if start == self.cursor() {
            self.previous_boundary(start)
        } else {
            start
        };
        self.delete_to(start, window, cx);
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.insert {
            self.replace_text_in_range(None, "\n", window, cx);
        } else {
            self.sync_command("enter", cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            if !self.buffer.insert {
                self.buffer.cursor = self.cursor();
                self.buffer.enter();
            }
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected.is_empty() {
            let text = self.buffer.text[self.selected.clone()].to_string();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected.is_empty() {
            let text = self.buffer.text[self.selected.clone()].to_string();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            if !self.buffer.insert {
                self.buffer.cursor = self.cursor();
                self.buffer.enter();
            }
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus);
        let Some(offset) = self.offset_at(e.position) else {
            return;
        };
        self.selecting = true;
        if e.modifiers.shift {
            self.select_to(offset, cx);
        } else {
            self.move_to(offset, cx);
        }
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
        if self.buffer.text.is_empty() {
            return Some(0);
        }
        let shaped = self.shaped()?;
        let local = at - shaped.bounds.origin;
        if local.y < px(0.) {
            return Some(shaped.lines.first().map_or(0, |(start, _, _)| *start));
        }
        Some(self.clamp(shaped.index(local)))
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        self.buffer.text[..offset.min(self.buffer.text.len())]
            .chars()
            .map(char::len_utf16)
            .sum()
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        utf16_to_byte(&self.buffer.text, offset)
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range.start)..self.offset_from_utf16(range.end)
    }

    /// the range an input method replaces: the one it names, else the
    /// marked text, else the selection.
    fn replaced_range(&self, range: Option<&Range<usize>>) -> Range<usize> {
        range
            .map(|range| self.range_from_utf16(range))
            .or(self.marked.clone())
            .unwrap_or(self.selected.clone())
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
        Some(self.buffer.text[range].to_string())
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
        self.marked = None;
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.buffer.insert {
            for key in text.chars() {
                self.sync_command(&key.to_string(), cx);
            }
            return;
        }
        let range = self.replaced_range(range.as_ref());
        if self.buffer.text[range.clone()] != *text {
            cx.emit(FileEditorEvent::Changed);
        }
        self.buffer.text.replace_range(range.clone(), text);
        self.revision += 1;
        let end = range.start + text.len();
        self.selected = end..end;
        self.reversed = false;
        self.marked = None;
        self.goal = None;
        self.goal_column = None;
        self.reveal();
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.buffer.insert {
            for key in text.chars() {
                self.sync_command(&key.to_string(), cx);
            }
            return;
        }
        let range = self.replaced_range(range.as_ref());
        if self.buffer.text[range.clone()] != *text {
            cx.emit(FileEditorEvent::Changed);
        }
        self.buffer.text.replace_range(range.clone(), text);
        self.revision += 1;
        self.marked = (!text.is_empty()).then(|| range.start..range.start + text.len());
        // the input method places the selection within the marked text.
        self.selected = selected.map_or(range.start + text.len()..range.start + text.len(), |s| {
            range.start + utf16_to_byte(text, s.start)..range.start + utf16_to_byte(text, s.end)
        });
        self.reversed = false;
        self.reveal();
        cx.notify();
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

/// the byte offset of a utf-16 offset into `text`.
fn utf16_to_byte(text: &str, offset: usize) -> usize {
    let mut utf16 = 0;
    for (i, c) in text.char_indices() {
        if utf16 >= offset {
            return i;
        }
        utf16 += c.len_utf16();
    }
    text.len()
}

/// the start of the word before `offset`, skipping spaces.
fn previous_word(text: &str, offset: usize) -> usize {
    text[..offset]
        .split_word_bound_indices()
        .rev()
        .find(|(_, word)| !word.trim().is_empty())
        .map_or(0, |(i, _)| i)
}

/// the end of the word after `offset`, skipping spaces.
fn next_word(text: &str, offset: usize) -> usize {
    text[offset..]
        .split_word_bound_indices()
        .find(|(_, word)| !word.trim().is_empty())
        .map_or(text.len(), |(i, word)| offset + i + word.len())
}

fn line_start(text: &str, offset: usize) -> usize {
    text[..offset].rfind('\n').map_or(0, |i| i + 1)
}

fn adjacent_line(text: &str, cursor: usize, down: bool) -> Option<usize> {
    if down {
        let end = line_end(text, cursor);
        (end < text.len()).then_some(end + 1)
    } else {
        let start = line_start(text, cursor);
        start.checked_sub(1).map(|end| line_start(text, end))
    }
}

fn line_end(text: &str, offset: usize) -> usize {
    text[offset..].find('\n').map_or(text.len(), |i| offset + i)
}

/// the text as last drawn: each line with its first byte and its top.
struct Shaped {
    maps: std::collections::BTreeMap<usize, Vec<(usize, usize)>>,
    revision: u64,
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    lines: Vec<(usize, Pixels, WrappedLine)>,
}

impl Shaped {
    fn line_of(&self, offset: usize) -> Option<&(usize, Pixels, WrappedLine)> {
        self.lines
            .iter()
            .rev()
            .find(|(start, _, _)| *start <= offset)
    }

    /// where an offset sits, from the top left of the text. an offset at
    /// a wrap starts the next row.
    fn position(&self, offset: usize) -> Point<Pixels> {
        let Some((start, top, line)) = self.line_of(offset) else {
            return point(px(0.), px(0.));
        };
        let local = self
            .maps
            .get(start)
            .and_then(|map| {
                map.iter()
                    .rev()
                    .find(|(original, _)| *original <= offset - start)
            })
            .map_or(0, |(_, display)| *display)
            .min(line.len());
        point(line.unwrapped_layout.x_for_index(local), *top)
    }

    /// the offset nearest a point, from the top left of the text.
    fn index(&self, at: Point<Pixels>) -> usize {
        let Some((start, top, line)) = self
            .lines
            .iter()
            .rev()
            .find(|(_, top, _)| *top <= at.y)
            .or(self.lines.first())
        else {
            return 0;
        };
        let _ = top;
        let index = line
            .unwrapped_layout
            .closest_index_for_x(at.x)
            .min(line.len());
        start
            + self
                .maps
                .get(start)
                .and_then(|map| map.iter().rev().find(|(_, display)| *display <= index))
                .map_or(0, |(original, _)| *original)
    }

    /// the rectangles that cover a range, one per row it spans.
    fn cover(&self, range: &Range<usize>) -> Vec<Bounds<Pixels>> {
        let width = self.bounds.size.width;
        let lh = self.line_height;
        let (a, b) = (self.position(range.start), self.position(range.end));
        if a.y == b.y {
            return vec![Bounds::from_corners(a, point(b.x, b.y + lh))];
        }
        let mut rects = vec![Bounds::from_corners(a, point(width, a.y + lh))];
        if b.y > a.y + lh {
            rects.push(Bounds::from_corners(
                point(px(0.), a.y + lh),
                point(width, b.y),
            ));
        }
        rects.push(Bounds::from_corners(
            point(px(0.), b.y),
            point(b.x, b.y + lh),
        ));
        rects
    }
}

fn shape(
    window: &mut Window,
    text: &SharedString,
    runs: &[TextRun],
    font_size: Pixels,
    width: Option<Pixels>,
) -> Vec<WrappedLine> {
    window
        .text_system()
        .shape_text(text.clone(), font_size, runs, width, None)
        .map(|lines| lines.into_iter().collect())
        .unwrap_or_default()
}

struct FileEditorElement {
    editor: Entity<FileEditor>,
}

struct Painted {
    shaped: Option<Shaped>,
    cursor: Option<PaintQuad>,
    selection: Vec<PaintQuad>,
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
        let bounds = shaped.bounds;
        let line_height = shaped.line_height;
        let (cursor, mut selection) = if editor.selected.is_empty() {
            let at = if editor.buffer.text.is_empty() {
                point(px(0.), px(0.))
            } else {
                shaped.position(editor.cursor())
            };
            let width = if editor.buffer.insert {
                px(1.5)
            } else {
                px(8.)
            };
            let caret = Bounds::new(bounds.origin + at, size(width, line_height));
            (
                Some(fill(
                    caret,
                    gpui::Hsla::from(theme::accent()).opacity(if editor.buffer.insert {
                        1.
                    } else {
                        0.4
                    }),
                )),
                Vec::new(),
            )
        } else {
            let color = gpui::Hsla::from(theme::link()).opacity(0.25);
            let rects = shaped
                .cover(&editor.selected)
                .into_iter()
                .map(|r| fill(Bounds::new(bounds.origin + r.origin, r.size), color))
                .collect();
            (None, rects)
        };
        if let Some(marked) = editor.marked.as_ref() {
            selection.extend(shaped.cover(marked).into_iter().map(|rect| {
                fill(
                    Bounds::new(
                        bounds.origin + rect.origin + point(px(0.), rect.size.height - px(1.)),
                        size(rect.size.width, px(1.)),
                    ),
                    theme::accent(),
                )
            }));
        }
        Painted {
            shaped: Some(shaped),
            cursor,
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

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let _ = cx;
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let id = window.request_measured_layout(style, |known, available, _, _| {
            let width = known.width.unwrap_or_else(|| match available.width {
                AvailableSpace::Definite(w) => w,
                _ => px(600.),
            });
            size(
                width,
                known.height.unwrap_or_else(|| match available.height {
                    AvailableSpace::Definite(h) => h,
                    _ => px(550.),
                }),
            )
        });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let rows = ((bounds.size.height / line_height).ceil() as usize).clamp(1, 256);
        self.editor.update(cx, |editor, _| {
            editor.visible_rows = rows;
            let width = (bounds.size.width - px(56.)).max(px(0.));
            editor.reveal_pending |= editor.text_width != width;
            editor.text_width = width;
            editor.reveal_horizontal(window, &style, font_size);
        });
        let editor = self.editor.read(cx);
        let horizontal = editor.horizontal;
        let mut offset = 0;
        let visible: Vec<_> = editor
            .buffer
            .text
            .split('\n')
            .enumerate()
            .filter_map(|(row, line)| {
                let start = offset;
                offset += line.len() + 1;
                (row >= editor.first_line && row < editor.first_line + rows)
                    .then(|| (start, line.to_string()))
            })
            .collect();
        let revision = editor.revision;
        let mut lines = Vec::new();
        let mut maps = std::collections::BTreeMap::new();
        let mut top = px(0.);
        for (start, original) in visible {
            let (display, map) = display_segment(&original, horizontal);
            let text: SharedString = display.into();
            let run = TextRun {
                len: text.len(),
                font: style.font(),
                color: style.color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            if let Some(line) = shape(window, &text, &[run], font_size, None)
                .into_iter()
                .next()
            {
                lines.push((start, top, line));
                maps.insert(start, map);
                top += line_height;
            }
        }
        let bounds = Bounds::new(
            bounds.origin + point(px(56.), px(0.)),
            size(
                (bounds.size.width - px(56.)).max(px(0.)),
                bounds.size.height,
            ),
        );
        let shaped = Shaped {
            maps,
            revision,
            bounds,
            line_height,
            lines,
        };
        self.overlays(shaped, cx)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        painted: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.editor.read(cx).focus.clone();
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.editor.clone()),
            cx,
        );
        for quad in painted.selection.drain(..) {
            window.paint_quad(quad);
        }
        let Some(shaped) = painted.shaped.take() else {
            return;
        };
        let style = window.text_style();
        let first = self.editor.read(cx).first_line;
        let current = self.editor.read(cx).cursor();
        for (row, (start, top, line)) in shaped.lines.iter().enumerate() {
            if *start <= current
                && shaped
                    .lines
                    .get(row + 1)
                    .is_none_or(|(next, _, _)| *next > current)
            {
                window.paint_quad(fill(
                    Bounds::new(
                        shaped.bounds.origin + point(px(0.), *top),
                        size(shaped.bounds.size.width, shaped.line_height),
                    ),
                    gpui::Hsla::from(theme::link()).opacity(0.08),
                ));
            }
            let number: SharedString = format!("{:>5}", first + row + 1).into();
            let run = TextRun {
                len: number.len(),
                font: style.font(),
                color: theme::faint().into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            if let Some(gutter) = shape(
                window,
                &number,
                &[run],
                style.font_size.to_pixels(window.rem_size()),
                None,
            )
            .first()
            {
                let _ = gutter.paint(
                    bounds.origin + point(px(0.), *top),
                    shaped.line_height,
                    TextAlign::Left,
                    Some(bounds),
                    window,
                    cx,
                );
            }

            let origin = shaped.bounds.origin + point(px(0.), *top);
            let _ = line.paint(
                origin,
                shaped.line_height,
                TextAlign::Left,
                Some(bounds),
                window,
                cx,
            );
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

impl Render for FileEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .font_family("Menlo")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::delete_word_left))
            .on_action(cx.listener(Self::delete_to_line_start))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::line_start_action))
            .on_action(cx.listener(Self::line_end_action))
            .on_action(cx.listener(Self::text_start))
            .on_action(cx.listener(Self::text_end))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::select_line_start))
            .on_action(cx.listener(Self::select_line_end))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(|editor, _: &Tab, window, cx| {
                if editor.buffer.insert {
                    editor.replace_text_in_range(None, "\t", window, cx);
                }
            }))
            .on_action(cx.listener(|_, _: &Save, _, cx| cx.emit(FileEditorEvent::Save)))
            .on_action(cx.listener(Self::escape_mode))
            .on_action(cx.listener(|editor, _: &Undo, _, cx| editor.sync_command("u", cx)))
            .on_action(cx.listener(|editor, _: &Redo, _, cx| editor.sync_command("ctrl-r", cx)))
            .on_key_down(
                cx.listener(|editor, event: &gpui::KeyDownEvent, window, cx| {
                    if !editor.buffer.insert
                        && !event.keystroke.modifiers.platform
                        && !event.keystroke.modifiers.control
                        && let Some(key) = event.keystroke.key_char.as_ref()
                    {
                        editor.sync_command(key, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                }),
            )
            .on_scroll_wheel(cx.listener(|editor, e: &gpui::ScrollWheelEvent, _, cx| {
                editor.scroll(e.delta.pixel_delta(px(22.)), cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .w_full()
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(12.))
                    .child(self.status()),
            )
            .child(FileEditorElement {
                editor: cx.entity(),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_grapheme_boundaries_match_a_whole_text_scan() {
        let text = "ab\u{301}c \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} d\r\ne\u{301}\u{301}f";
        let all: Vec<usize> = text.grapheme_indices(true).map(|(i, _)| i).collect();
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
            assert_eq!(previous_grapheme(text, offset), before, "before {offset}");
            assert_eq!(next_grapheme(text, offset), after, "after {offset}");
        }
    }

    #[test]
    fn words_and_lines_have_edges() {
        let text = "fix the  tests\nthen push";
        assert_eq!(previous_word(text, 9), 4, "from the gap after the");
        assert_eq!(next_word(text, 9), 14);
        assert_eq!(previous_word(text, 15), 9, "back across the newline");
        assert_eq!(next_word(text, 14), 19, "on across the newline");
        assert_eq!(line_start(text, 17), 15);
        assert_eq!(line_end(text, 2), 14);
        assert_eq!(line_end(text, 17), text.len());
    }

    #[test]
    fn input_methods_count_in_utf16() {
        // a composed selection is relative to the marked text, not the box.
        assert_eq!(utf16_to_byte("にほん", 3), 9);
        assert_eq!(utf16_to_byte("にほん", 1), 3);
        assert_eq!(utf16_to_byte("a😀b", 3), 5, "an emoji is two utf-16 units");
        assert_eq!(utf16_to_byte("ab", 9), 2);
    }
}

/// tab stops use four columns; byte maps preserve native hit testing.
#[cfg(test)]
fn display_line(text: &str) -> (String, Vec<(usize, usize)>) {
    display_segment(text, 0)
}

fn display_segment(text: &str, skip: usize) -> (String, Vec<(usize, usize)>) {
    let mut display = String::new();
    let mut map = Vec::new();
    let mut column = text.graphemes(true).take(skip).fold(0, |column, g| {
        column + if g == "\t" { 4 - column % 4 } else { 1 }
    });
    for (offset, grapheme) in text.grapheme_indices(true).skip(skip).take(256) {
        map.push((offset, display.len()));
        if grapheme == "\t" {
            let spaces = 4 - column % 4;
            display.extend(std::iter::repeat_n(' ', spaces));
            column += spaces;
        } else {
            display.push_str(grapheme);
            column += 1;
        }
    }
    let end = map.last().map_or(text.len(), |(original, _)| {
        original + text[*original..].graphemes(true).next().map_or(0, str::len)
    });
    map.push((end, display.len()));
    (display, map)
}

#[cfg(test)]
mod native_tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn focused_native_input_groups_history_and_preserves_newer_typing(cx: &mut TestAppContext) {
        cx.update(|cx| cx.bind_keys(bindings()));
        let (editor, cx) =
            cx.add_window_view(|_, cx| FileEditor::new("test.txt", "old".into(), 1, cx));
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
        let (text, map) = display_line("a\t😀");
        assert_eq!(text, "a   😀");
        assert_eq!(map, vec![(0, 0), (1, 1), (2, 4), (6, 8)]);
        assert_eq!(display_segment("short", 100).1, vec![(5, 0)]);
    }
}

#[cfg(test)]
mod boundary_tests {
    use super::*;
    use gpui::TestAppContext;
    use std::{cell::RefCell, rc::Rc};

    #[gpui::test]
    fn save_commands_and_noop_input_emit_only_their_events(cx: &mut TestAppContext) {
        cx.update(|cx| cx.bind_keys(bindings()));
        let (editor, cx) =
            cx.add_window_view(|_, cx| FileEditor::new("file", "same".into(), 1, cx));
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

    #[gpui::test]
    fn native_composition_uses_utf16_and_undoes_as_one_block(cx: &mut TestAppContext) {
        let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("file", "😀".into(), 1, cx));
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

    #[gpui::test]
    fn one_mebibyte_shapes_only_a_viewport(cx: &mut TestAppContext) {
        let row = "a\t😀\n";
        let mut content = row.repeat(1024 * 1024 / row.len());
        content.push_str(&"x".repeat(1024 * 1024 - content.len()));
        assert_eq!(content.len(), 1024 * 1024);
        let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("large", content, 1, cx));
        cx.update(|window, cx| window.focus(&editor.read(cx).focus));
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            let shaped = editor.shaped.as_ref().expect("viewport painted");
            assert!(shaped.lines.len() <= editor.visible_rows);
            assert!(shaped.lines.len() < 256);
            assert!(shaped.maps.values().all(|map| map.len() <= 257));
        });
    }
}

#[cfg(test)]
mod hit_tests {
    use super::*;

    #[gpui::test]
    fn clicking_after_a_tab_positions_at_the_original_unicode_byte(gcx: &mut gpui::TestAppContext) {
        let (editor, cx) =
            gcx.add_window_view(|_, cx| FileEditor::new("file", "a\t😀z".into(), 1, cx));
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

    #[gpui::test]
    fn a_single_mebibyte_line_does_not_shape_a_mebibyte(gcx: &mut gpui::TestAppContext) {
        let (editor, cx) =
            gcx.add_window_view(|_, cx| FileEditor::new("file", "x".repeat(1024 * 1024), 1, cx));
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            let shaped = editor.shaped.as_ref().unwrap();
            assert_eq!(shaped.lines.len(), 1);
            assert!(shaped.lines[0].2.len() <= 256);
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

    #[gpui::test]
    fn file_bindings_leave_prompt_enter_and_escape_unchanged(cx: &mut gpui::TestAppContext) {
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

    #[gpui::test]
    fn narrow_viewport_reveals_new_tabs_and_wide_text(cx: &mut gpui::TestAppContext) {
        let (editor, cx) =
            cx.add_window_view(|_, cx| FileEditor::new("file", String::new(), 1, cx));
        cx.update(|window, cx| {
            for text in [
                "abcdefghijklmnopqrstuvwxyz",
                "\t\t\t\t\t",
                "界😀界😀界😀界😀",
            ] {
                editor.update(cx, |editor, cx| {
                    editor.buffer.insert = true;
                    editor.selected = 0..editor.buffer.text.len();
                    editor.replace_text_in_range(None, text, window, cx);
                });
                let mut element = FileEditorElement {
                    editor: editor.clone(),
                };
                let painted = element.prepaint(
                    None,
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
                assert!(shaped.maps.values().all(|map| map.len() <= 257));
            }
        });
    }

    #[gpui::test]
    fn up_at_first_visible_row_is_not_beginning_of_file(cx: &mut gpui::TestAppContext) {
        let (editor, cx) = cx.add_window_view(|_, cx| {
            FileEditor::new("file", "abcdef\nabcdef\nabcdef".into(), 2, cx)
        });
        cx.run_until_parked();
        editor.update(cx, |editor, cx| {
            editor.buffer.insert = true;
            editor.move_to(11, cx);
            editor.step_row(false, true, cx);
            assert_eq!(editor.cursor(), 4);
            assert_eq!(editor.selected, 4..11);
        });
    }

    #[gpui::test]
    fn input_before_repaint_moves_to_adjacent_line(cx: &mut gpui::TestAppContext) {
        let (editor, cx) = cx.add_window_view(|_, cx| {
            FileEditor::new("file", "abcdef\nabcdef\nabcdef".into(), 1, cx)
        });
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

    #[gpui::test]
    fn viewport_edges_and_stale_shapes_keep_adjacent_lines(cx: &mut gpui::TestAppContext) {
        let (editor, cx) = cx.add_window_view(|_, cx| {
            FileEditor::new("file", "abcdef\nxy\nabcdef\nabcdef".into(), 1, cx)
        });
        cx.run_until_parked();
        editor.update(cx, |editor, cx| {
            editor.buffer.insert = true;
            editor.selected = 4..4;
            editor.shaped.as_mut().unwrap().lines.truncate(1);
            editor.step_row(true, true, cx);
            assert_eq!(editor.cursor(), 9);
            assert_eq!(editor.selected, 4..9);
            editor.revision += 1;
            editor.step_row(true, false, cx);
            assert_eq!(editor.cursor(), 14);
            editor.step_row(false, true, cx);
            assert_eq!(editor.cursor(), 9);
            editor.step_row(false, false, cx);
            assert_eq!(editor.cursor(), 4);
        });
    }
}
