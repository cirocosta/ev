//! A text box for prompts: many lines that wrap, selection, the
//! clipboard, and input methods. ev-gui ships no text box; this one follows
//! its `examples/input.rs`, extended to wrapped lines.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use ev_gui::{
    App, AvailableSpace, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    GlobalElementId, KeyBinding, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PaintQuad, Pixels, Point, SharedString, Style, TextAlign, TextRun,
    UTF16Selection, UnderlineStyle, Window, WrappedLine, actions, div, fill, point, prelude::*, px,
    relative, size,
};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

use crate::theme;

actions!(
    editor,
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
        Send,
        Queue,
        Interrupt,
        Complete,
        Paste,
        Cut,
        Copy,
        EditDraft,
    ]
);

const CONTEXT: &str = "Editor";

/// The keys of every editor; Enter sends, Shift-Enter starts a new line,
/// and Cmd-Enter queues.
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
        KeyBinding::new("shift-enter", Newline, Some("Editor && !Composer && !Find")),
        KeyBinding::new("shift-enter", Queue, Some("Editor && Find")),
        KeyBinding::new("enter", Send, Some("Editor && !Composer")),
        KeyBinding::new("cmd-enter", Queue, Some("Editor && !Composer")),
        KeyBinding::new("escape", Interrupt, Some("Editor && !Composer")),
        KeyBinding::new("tab", Complete, c),
        KeyBinding::new("cmd-v", Paste, c),
        KeyBinding::new("cmd-x", Cut, c),
        KeyBinding::new("cmd-c", Copy, c),
    ]
}

/// What the reader asked of the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorEvent {
    /// Enter: send it now.
    Send,
    /// Cmd-Enter: send it for the next turn.
    Queue,
    /// Esc: stop the running turn.
    Interrupt,
    /// Tab while suggestions show: take the highlighted one.
    Complete,
    /// An arrow while suggestions show: move the highlight by one.
    Move(isize),
    /// Cmd-V with an image: `take_pasted` hands it over.
    Pasted,
    /// Edit this composer's draft in the built-in file editor.
    EditDraft,
}

/// An opaque owner-defined identity attached to a byte range, never parsed from text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mention {
    pub range: Range<usize>,
    pub key: String,
}

fn edit_mentions(mentions: &mut Vec<Mention>, range: &Range<usize>, len: usize) {
    mentions.retain_mut(|mention| {
        if range.end <= mention.range.start {
            mention.range =
                (mention.range.start - range.len() + len)..(mention.range.end - range.len() + len);
            true
        } else {
            range.start >= mention.range.end
        }
    });
}

enum Lines {
    Single,
    Multiple,
}

#[derive(Clone, Copy)]
enum Editing {
    Enabled,
    Disabled,
}

/// What the box is for, which picks its keys.
enum Mode {
    Plain,
    Find,
    /// Holds the handle its capped scroll parent tracks to reveal the caret.
    Composer(ev_gui::ScrollHandle),
}

impl Mode {
    fn key_context(&self) -> &'static str {
        match self {
            Mode::Plain => CONTEXT,
            Mode::Find => "Editor Find",
            Mode::Composer(_) => "Editor Composer",
        }
    }

    fn composer(&self) -> bool {
        matches!(self, Mode::Composer(_))
    }
}

// masking, selection, and suggestions are independent editor modes.
#[allow(clippy::struct_excessive_bools)]
#[must_use]
pub struct Editor {
    secret: bool,
    mode: Mode,
    lines: Lines,
    editing: Editing,
    focus: FocusHandle,
    text: String,
    mentions: Vec<Mention>,
    revealed: Option<(u64, usize)>,
    placeholder: SharedString,
    selected: Range<usize>,
    reversed: bool,
    /// Text an input method is composing.
    marked: Option<Range<usize>>,
    composition_origin: Option<CompositionOrigin>,
    max_bytes: Option<usize>,
    shaped: Option<Shaped>,
    horizontal_scroll: Pixels,
    /// Counts changes to the text, so a layout of older text is not used.
    revision: u64,
    /// The text as drawn and the revision it was copied at.
    shown: Option<(u64, SharedString)>,
    selecting: bool,
    /// Where a run of up and down moves aims, so it keeps its column.
    goal: Option<Pixels>,
    /// Suggestions show above the box, so the arrows and Tab move
    /// through them instead of the text.
    suggesting: bool,
    /// Images pasted and not yet taken; `None` when the owner takes no
    /// images.
    pasted: Option<Vec<ev_gui::Image>>,
}

// a rejected native unmark must restore the text replaced by composition.
struct CompositionOrigin {
    text: String,
    selected: Range<usize>,
    reversed: bool,
    mentions: Vec<Mention>,
}

impl EventEmitter<EditorEvent> for Editor {}

impl Focusable for Editor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Editor {
    pub fn new(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            secret: false,
            mode: Mode::Plain,
            lines: Lines::Multiple,
            editing: Editing::Enabled,
            focus: cx.focus_handle(),
            text: String::new(),
            mentions: Vec::new(),
            revealed: None,
            placeholder: placeholder.into(),
            selected: 0..0,
            reversed: false,
            marked: None,
            composition_origin: None,
            max_bytes: None,
            shaped: None,
            horizontal_scroll: px(0.),
            revision: 0,
            shown: None,
            selecting: false,
            goal: None,
            suggesting: false,
            pasted: None,
        }
    }

    /// Whether an input method has provisional text in this editor.
    pub fn is_composing(&self) -> bool {
        self.marked.is_some()
    }

    /// The input-method text, if composition is active.
    pub fn provisional_range(&self) -> Option<&Range<usize>> {
        self.marked.as_ref()
    }

    /// binds shift-enter to the previous match in a Find input.
    pub fn find_input(mut self) -> Self {
        self.mode = Mode::Find;
        self
    }

    /// uses the customizable composer commands instead of legacy submit keys.
    pub fn composer(mut self) -> Self {
        self.mode = Mode::Composer(ev_gui::ScrollHandle::new());
        self
    }

    /// track this handle on the composer's capped scroll parent for caret reveal.
    /// other editor modes keep their existing scrolling behavior.
    pub fn composer_scroll_handle(&self) -> Option<ev_gui::ScrollHandle> {
        match (&self.mode, &self.lines) {
            (Mode::Composer(scroll), Lines::Multiple) => Some(scroll.clone()),
            _ => None,
        }
    }

    fn edit_draft(&mut self, _: &EditDraft, window: &mut Window, cx: &mut Context<Self>) {
        if !self.mode.composer() || matches!(self.editing, Editing::Disabled) {
            return;
        }
        if self.provisional_range().is_some() {
            drop(window.prompt(
                ev_gui::PromptLevel::Info,
                "Finish text composition before opening the draft editor.",
                None,
                &["OK"],
            ));
            return;
        }
        cx.emit(EditorEvent::EditDraft);
    }

    pub fn draft_snapshot(&self) -> Option<(u64, String)> {
        (self.mode.composer()
            && matches!(self.editing, Editing::Enabled)
            && self.provisional_range().is_none())
        .then(|| (self.revision, self.text.clone()))
    }

    /// compare and replace in the origin's update, never the currently selected chat.
    pub fn apply_draft(
        &mut self,
        revision: u64,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Result<u64, &'static str> {
        if !self.mode.composer() || matches!(self.editing, Editing::Disabled) {
            return Err("The original composer is unavailable. Copy this text before closing.");
        }
        if self.revision != revision || self.provisional_range().is_some() {
            return Err(
                "The composer changed. Copy your edits before closing; its newer draft was not replaced.",
            );
        }
        self.set_text(text, cx);
        Ok(self.revision)
    }

    /// masks displayed text and disables copying credentials to the clipboard.
    pub fn secret(mut self) -> Self {
        self.secret = true;
        self
    }
    /// rejects newlines from typing, paste, and input methods.
    pub fn single_line(mut self) -> Self {
        self.lines = Lines::Single;
        self
    }

    /// rejects committed edits that exceed this UTF-8 byte budget. provisional
    /// input remains intact until it commits; an invalid unmark restores its origin.
    pub fn max_bytes(mut self, bytes: usize) -> Self {
        self.max_bytes = Some(bytes);
        self
    }

    /// includes this editor in its owner's keyboard traversal.
    pub fn set_tab_stop(&mut self, enabled: bool) {
        self.focus = self.focus.clone().tab_stop(enabled);
    }

    pub fn set_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.editing = if enabled {
            Editing::Enabled
        } else {
            Editing::Disabled
        };
        cx.notify();
    }

    /// Lets Cmd-V with an image hand it to the owner; other boxes ignore
    /// images.
    pub fn with_images(mut self) -> Self {
        self.pasted = Some(Vec::new());
        self
    }

    /// The images pasted since the last call.
    pub fn take_pasted(&mut self) -> Vec<ev_gui::Image> {
        self.pasted.as_mut().map(std::mem::take).unwrap_or_default()
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// the revision and text retained by the last actual paint, not a new shape.
    #[cfg(any(test, feature = "test-support"))]
    pub fn last_painted_text(&self) -> Option<(u64, String)> {
        self.shaped.as_ref().map(|shaped| {
            (
                shaped.revision,
                shaped
                    .lines
                    .iter()
                    .map(|line| line.text.as_ref())
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn text_revision(&self) -> u64 {
        self.revision
    }

    /// Lets the arrows and Tab move through suggestions, or the text.
    pub fn set_suggesting(&mut self, on: bool) {
        self.suggesting = on;
    }

    /// Takes an arrow for the suggestions when they show.
    fn suggestion_move(&self, delta: isize, cx: &mut Context<Self>) -> bool {
        if self.suggesting {
            cx.emit(EditorEvent::Move(delta));
        }
        self.suggesting
    }

    pub fn set_placeholder(&mut self, placeholder: impl Into<SharedString>) {
        self.placeholder = placeholder.into();
    }

    /// Replaces `range` with `text`, moves mentions past it, and leaves the
    /// caret after it; returns where the caret is.
    fn splice(&mut self, range: &Range<usize>, text: &str) -> usize {
        edit_mentions(&mut self.mentions, range, text.len());
        self.text.replace_range(range.clone(), text);
        self.revision += 1;
        let end = range.start + text.len();
        self.selected = end..end;
        self.reversed = false;
        end
    }

    /// Whether `text` may not go in: disabled, or a control character in
    /// a single line.
    fn refuses(&self, text: &str) -> bool {
        matches!(self.editing, Editing::Disabled)
            || (matches!(self.lines, Lines::Single)
                && text
                    .chars()
                    .any(|ch| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}')))
    }

    fn accepts_committed(&self, text: &str) -> bool {
        self.max_bytes.is_none_or(|limit| text.len() <= limit)
            && !(matches!(self.lines, Lines::Single)
                && text
                    .chars()
                    .any(|ch| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}')))
    }

    pub fn mentions(&self) -> &[Mention] {
        &self.mentions
    }

    /// The unmarked @ query immediately before an unselected caret.
    pub fn mention_query(&self) -> Option<(Range<usize>, &str)> {
        if !self.selected.is_empty() || self.provisional_range().is_some() {
            return None;
        }
        let cursor = self.cursor();
        if self
            .mentions
            .iter()
            .any(|m| m.range.start < cursor && cursor <= m.range.end)
        {
            return None;
        }
        let before = &self.text[..cursor];
        let start = before.rfind('@')?;
        if start > 0 && !before[..start].ends_with(char::is_whitespace) {
            return None;
        }
        let query = &before[start + 1..];
        (!query.contains(char::is_whitespace)).then_some((start..cursor, query))
    }

    /// Only accepting a typed catalog entry creates an identity-bearing token.
    pub fn insert_mention(
        &mut self,
        range: Range<usize>,
        label: &str,
        key: String,
        cx: &mut Context<Self>,
    ) {
        if self.provisional_range().is_some()
            || range.start > range.end
            || range.end > self.text.len()
            || !self.text.is_char_boundary(range.start)
            || !self.text.is_char_boundary(range.end)
        {
            return;
        }
        let end = self.splice(&range, &format!("@{label} "));
        self.mentions.push(Mention {
            range: range.start..end - 1,
            key,
        });
        self.mentions.sort_by_key(|m| m.range.start);
        cx.notify();
    }

    /// Replaces the text, such as with a draft that failed to send.
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if !self.accepts_committed(text) {
            return;
        }
        self.text = text.to_string();
        self.mentions.clear();
        self.revision += 1;
        self.selected = self.text.len()..self.text.len();
        self.reversed = false;
        self.marked = None;
        self.composition_origin = None;
        cx.notify();
    }

    /// The text as drawn, masked if secret: a copy per revision, not per frame.
    fn shown(&mut self) -> SharedString {
        if let Some((revision, shown)) = &self.shown
            && *revision == self.revision
        {
            return shown.clone();
        }
        let shown = if self.secret {
            SharedString::new("*".repeat(self.text.len()))
        } else {
            SharedString::new(self.text.as_str())
        };
        self.shown = Some((self.revision, shown.clone()));
        shown
    }

    /// The layout of the text as it is now; none while the placeholder
    /// shows or before the text is drawn again after a change.
    fn shaped(&self) -> Option<&Shaped> {
        self.shaped
            .as_ref()
            .filter(|s| s.revision == self.revision && !self.text.is_empty())
    }

    /// An offset made safe to slice at: within the text, on a character.
    fn clamp(&self, offset: usize) -> usize {
        self.text.floor_char_boundary(offset)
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
        cx.notify();
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        let offset = offset.min(self.text.len());
        let at = self.clamp(offset);
        let mut cursor = GraphemeCursor::new(at, self.text.len(), true);
        if at < offset && cursor.is_boundary(&self.text, 0).unwrap_or(false) {
            return at;
        }
        cursor
            .prev_boundary(&self.text, 0)
            .ok()
            .flatten()
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        let at = self.clamp(offset);
        GraphemeCursor::new(at, self.text.len(), true)
            .next_boundary(&self.text, 0)
            .ok()
            .flatten()
            .unwrap_or(self.text.len())
    }

    /// The offset one row above or below the cursor, in the column the
    /// moves started in.
    fn vertical(&mut self, down: bool) -> usize {
        let cursor = self.cursor();
        let Some((at, line_height, height)) = self
            .shaped()
            .map(|s| (s.position(cursor), s.line_height, s.height()))
        else {
            return if down { self.text.len() } else { 0 };
        };
        let x = *self.goal.get_or_insert(at.x);
        let y = if down {
            at.y + line_height * 1.5
        } else {
            at.y - line_height * 0.5
        };
        if y < px(0.) {
            return 0;
        }
        if y >= height {
            return self.text.len();
        }
        let offset = self.shaped().map_or(cursor, |s| s.index(point(x, y)));
        self.clamp(offset)
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.suggestion_move(-1, cx) {
            return;
        }
        let to = if self.selected.is_empty() {
            self.previous_boundary(self.cursor())
        } else {
            self.selected.start
        };
        self.move_to(to, cx);
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.suggestion_move(1, cx) {
            return;
        }
        let to = if self.selected.is_empty() {
            self.next_boundary(self.cursor())
        } else {
            self.selected.end
        };
        self.move_to(to, cx);
    }

    /// Moves or selects one row up or down, keeping the column a run of
    /// such moves started in.
    fn step_row(&mut self, down: bool, select: bool, cx: &mut Context<Self>) {
        let to = self.vertical(down);
        let goal = self.goal;
        if select {
            self.select_to(to, cx);
        } else {
            self.move_to(to, cx);
        }
        self.goal = goal;
    }

    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        if !self.suggestion_move(-1, cx) {
            self.step_row(false, false, cx);
        }
    }

    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        if !self.suggestion_move(1, cx) {
            self.step_row(true, false, cx);
        }
    }

    fn word_left(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(previous_word(&self.text, self.cursor()), cx);
    }

    fn word_right(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(next_word(&self.text, self.cursor()), cx);
    }

    fn line_start_action(&mut self, _: &LineStart, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(line_start(&self.text, self.cursor()), cx);
    }

    fn line_end_action(&mut self, _: &LineEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(line_end(&self.text, self.cursor()), cx);
    }

    fn text_start(&mut self, _: &TextStart, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn text_end(&mut self, _: &TextEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.text.len(), cx);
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
        self.select_to(previous_word(&self.text, self.cursor()), cx);
    }

    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(next_word(&self.text, self.cursor()), cx);
    }

    fn select_line_start(&mut self, _: &SelectLineStart, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(line_start(&self.text, self.cursor()), cx);
    }

    fn select_line_end(&mut self, _: &SelectLineEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(line_end(&self.text, self.cursor()), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.select_everything(cx);
    }

    /// Selects all the text, so that typing replaces it.
    pub fn select_everything(&mut self, cx: &mut Context<Self>) {
        self.selected = 0..self.text.len();
        self.reversed = false;
        cx.notify();
    }

    /// Deletes the selection, or else the text from the cursor to `to`.
    fn delete_to(&mut self, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_empty() {
            self.select_to(to, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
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
        self.delete_to(previous_word(&self.text, self.cursor()), window, cx);
    }

    fn delete_to_line_start(
        &mut self,
        _: &DeleteToLineStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = line_start(&self.text, self.cursor());
        // at the start of a line, join it to the one above.
        let start = if start == self.cursor() {
            self.previous_boundary(start)
        } else {
            start
        };
        self.delete_to(start, window, cx);
    }

    pub fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_text_in_range(None, "\n", window, cx);
    }

    /// Pastes text as it always did; an image without text goes to the
    /// session as an attachment.
    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        if let Some(text) = item.text() {
            self.replace_text_in_range(None, &text.replace("\r\n", "\n"), window, cx);
            return;
        }
        let images: Vec<_> = item
            .into_entries()
            .filter_map(|entry| match entry {
                ev_gui::ClipboardEntry::Image(image) => Some(image),
                ev_gui::ClipboardEntry::String(_) => None,
            })
            .collect();
        if let Some(pasted) = self.pasted.as_mut()
            && !images.is_empty()
        {
            pasted.extend(images);
            cx.emit(EditorEvent::Pasted);
        }
    }

    /// What a copy takes: nothing from a secret.
    fn selected_text(&self) -> Option<String> {
        (!self.secret && !self.selected.is_empty())
            .then(|| self.text[self.selected.clone()].to_string())
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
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

    /// The offset nearest a point in the window.
    fn offset_at(&self, at: Point<Pixels>) -> Option<usize> {
        if self.text.is_empty() {
            return Some(0);
        }
        let shaped = self.shaped()?;
        let local = at - shaped.bounds.origin;
        if local.y < px(0.) {
            return Some(0);
        }
        if local.y >= shaped.height() {
            return Some(self.text.len());
        }
        Some(self.clamp(shaped.index(local)))
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        byte_to_utf16(&self.text, range.start)..byte_to_utf16(&self.text, range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        utf16_to_byte(&self.text, range.start)..utf16_to_byte(&self.text, range.end)
    }

    /// The range an input method replaces: the one it names, else the
    /// marked text, else the selection.
    fn replaced_range(&self, range: Option<&Range<usize>>) -> Range<usize> {
        range
            .map(|range| self.range_from_utf16(range))
            .or(self.marked.clone())
            .unwrap_or(self.selected.clone())
    }
}

impl EntityInputHandler for Editor {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range);
        actual.replace(self.range_to_utf16(&range));
        Some(self.text[range].to_string())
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

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if !self.accepts_committed(&self.text)
            && let Some(origin) = self.composition_origin.take()
        {
            self.text = origin.text;
            self.selected = origin.selected;
            self.reversed = origin.reversed;
            self.mentions = origin.mentions;
            self.revision += 1;
        }
        self.composition_origin = None;
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.refuses(text) {
            return;
        }
        let range = self.replaced_range(range.as_ref());
        if self
            .max_bytes
            .is_some_and(|limit| self.text.len() - range.len() + text.len() > limit)
        {
            return;
        }
        self.splice(&range, text);
        self.marked = None;
        self.composition_origin = None;
        self.goal = None;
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
        if self.refuses(text) {
            return;
        }
        let range = self.replaced_range(range.as_ref());
        if self.marked.is_none() && self.max_bytes.is_some() {
            self.composition_origin = Some(CompositionOrigin {
                text: self.text.clone(),
                selected: self.selected.clone(),
                reversed: self.reversed,
                mentions: self.mentions.clone(),
            });
        }
        let end = self.splice(&range, text);
        self.marked = (!text.is_empty()).then_some(range.start..end);
        // the input method places the selection within the marked text.
        if let Some(s) = selected {
            self.selected = range.start + utf16_to_byte(text, s.start)
                ..range.start + utf16_to_byte(text, s.end);
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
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
        Some(byte_to_utf16(&self.text, offset))
    }
}

/// The UTF-16 offset of a byte offset into `text`.
pub fn byte_to_utf16(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())]
        .chars()
        .map(char::len_utf16)
        .sum()
}

/// The byte offset of a UTF-16 offset into `text`.
pub fn utf16_to_byte(text: &str, offset: usize) -> usize {
    let mut utf16 = 0;
    for (i, c) in text.char_indices() {
        if utf16 >= offset {
            return i;
        }
        utf16 += c.len_utf16();
    }
    text.len()
}

/// The start of the word before `offset`, skipping spaces.
pub fn previous_word(text: &str, offset: usize) -> usize {
    text[..offset]
        .split_word_bound_indices()
        .rev()
        .find(|(_, word)| !word.trim().is_empty())
        .map_or(0, |(i, _)| i)
}

/// The end of the word after `offset`, skipping spaces.
pub fn next_word(text: &str, offset: usize) -> usize {
    text[offset..]
        .split_word_bound_indices()
        .find(|(_, word)| !word.trim().is_empty())
        .map_or(text.len(), |(i, word)| offset + i + word.len())
}

fn line_start(text: &str, offset: usize) -> usize {
    text[..offset].rfind('\n').map_or(0, |i| i + 1)
}

fn line_end(text: &str, offset: usize) -> usize {
    text[offset..].find('\n').map_or(text.len(), |i| offset + i)
}

/// The text as last drawn.
struct Shaped {
    revision: u64,
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    lines: Vec<WrappedLine>,
}

impl Shaped {
    /// Each line with its first byte and its top.
    fn placed(&self) -> impl Iterator<Item = (usize, Pixels, &WrappedLine)> {
        self.lines.iter().scan((0, px(0.)), |(start, top), line| {
            let placed = (*start, *top, line);
            *start += line.len() + 1;
            *top += line.size(self.line_height).height;
            Some(placed)
        })
    }

    fn height(&self) -> Pixels {
        self.placed()
            .last()
            .map_or(self.line_height, |(_, top, line)| {
                top + line.size(self.line_height).height
            })
    }

    fn line_of(&self, offset: usize) -> Option<(usize, Pixels, &WrappedLine)> {
        self.placed()
            .take_while(|(start, _, _)| *start <= offset)
            .last()
    }

    /// The lines `mask` can show, with their origins. Painting tests each
    /// glyph against the mask, so a long draft scrolled in a capped box
    /// would walk all its glyphs for the few rows in view.
    fn showing(&self, mask: Bounds<Pixels>) -> impl Iterator<Item = (Point<Pixels>, &WrappedLine)> {
        // a glyph's font box can hang past its row, either way.
        let overhang = self.line_height * 2.;
        self.placed().filter_map(move |(_, top, line)| {
            let origin = self.bounds.origin + point(px(0.), top);
            let bottom = origin.y + line.size(self.line_height).height;
            (origin.y - overhang < mask.bottom() && bottom + overhang > mask.top())
                .then_some((origin, line))
        })
    }

    /// Where an offset sits, from the top left of the text. An offset at
    /// a wrap starts the next row.
    fn position(&self, offset: usize) -> Point<Pixels> {
        let Some((start, top, line)) = self.line_of(offset) else {
            return point(px(0.), px(0.));
        };
        let local = (offset - start).min(line.len());
        let rows = row_starts(line);
        let row = rows.clone().filter(|&start| start <= local).count();
        let row_start = if row == 0 {
            0
        } else {
            rows.clone().nth(row - 1).unwrap_or(0)
        };
        let layout = &line.unwrapped_layout;
        let x = layout.x_for_index(local) - layout.x_for_index(row_start);
        #[allow(clippy::cast_precision_loss)] // a row count
        let y = top + self.line_height * row as f32;
        point(x, y)
    }

    /// The offset nearest a point, from the top left of the text.
    fn index(&self, at: Point<Pixels>) -> usize {
        let Some((start, top, line)) = self
            .placed()
            .take_while(|(_, top, _)| *top <= at.y)
            .last()
            .or_else(|| self.placed().next())
        else {
            return 0;
        };
        let rows = row_starts(line);
        let row_count = rows.clone().count();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // a row count
        let row = (((at.y - top) / self.line_height).max(0.) as usize).min(row_count);
        let row_start = if row == 0 {
            0
        } else {
            rows.clone().nth(row - 1).unwrap_or(0)
        };
        let row_end = rows.clone().nth(row).unwrap_or(line.len());
        let layout = &line.unwrapped_layout;
        let index = layout
            .closest_index_for_x(at.x + layout.x_for_index(row_start))
            .clamp(row_start, row_end);
        // the end of a wrapped row is the start of the next; stay on this
        // row, before its last character.
        let index = if index == row_end && row < row_count {
            line.text[..row_end]
                .char_indices()
                .next_back()
                .map_or(row_start, |(i, _)| i.max(row_start))
        } else {
            index
        };
        start + index
    }

    /// The rectangles that cover a range, one per row it spans.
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

/// Where each wrapped row after the first starts, in bytes of the line.
fn row_starts(line: &WrappedLine) -> impl Iterator<Item = usize> + Clone + '_ {
    let runs = &line.unwrapped_layout.runs;
    line.wrap_boundaries()
        .iter()
        .filter_map(move |b| Some(runs.get(b.run_ix)?.glyphs.get(b.glyph_ix)?.index))
}

fn shape(window: &mut Window, text: &Prepared, width: Option<Pixels>) -> Vec<WrappedLine> {
    window
        .text_system()
        .shape_text(text.text.clone(), text.font_size, &text.runs, width, None)
        .unwrap_or_default()
        .into_vec()
}

struct EditorElement {
    editor: Entity<Editor>,
}

/// What a frame shapes before it paints.
#[derive(PartialEq)]
struct Prepared {
    text: SharedString,
    runs: Vec<TextRun>,
    font_size: Pixels,
}

/// What one frame's layout shaped. It asks for the same few widths over
/// and over, and each shape looks up and copies every line; prepaint keeps
/// the lines of its width when its inputs are the same.
struct Measured {
    prepared: Prepared,
    wrapped: Vec<Wrapped>,
}

struct Wrapped {
    width: Pixels,
    height: Pixels,
    lines: Vec<WrappedLine>,
}

struct Painted {
    shaped: Option<Shaped>,
    cursor: Option<PaintQuad>,
    selection: Vec<PaintQuad>,
}

impl IntoElement for EditorElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl EditorElement {
    fn prepare(&self, window: &Window, cx: &mut App) -> Prepared {
        let shown = self.editor.update(cx, |editor, _| editor.shown());
        let editor = self.editor.read(cx);
        let style = window.text_style();
        let (text, color): (SharedString, ev_gui::Hsla) = if shown.is_empty() {
            (editor.placeholder.clone(), theme::faint().into())
        } else {
            (shown, style.color)
        };
        let run = TextRun {
            len: text.len(),
            font: style.font(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let provisional = editor.provisional_range();
        let mut boundaries = vec![0, text.len()];
        if !editor.text.is_empty() {
            for mention in &editor.mentions {
                boundaries.extend([mention.range.start, mention.range.end]);
            }
            if let Some(marked) = &provisional {
                boundaries.extend([marked.start, marked.end]);
            }
        }
        boundaries.sort_unstable();
        boundaries.dedup();
        let runs = boundaries
            .windows(2)
            .map(|bounds| {
                let start = bounds[0];
                TextRun {
                    len: bounds[1] - start,
                    background_color: editor
                        .mentions
                        .iter()
                        .any(|m| m.range.contains(&start))
                        .then(|| theme::hover().into()),
                    underline: provisional
                        .as_ref()
                        .filter(|m| m.contains(&start))
                        .map(|_| UnderlineStyle {
                            color: Some(run.color),
                            thickness: px(1.),
                            wavy: false,
                        }),
                    ..run.clone()
                }
            })
            .collect();
        Prepared {
            text,
            runs,
            font_size: style.font_size.to_pixels(window.rem_size()),
        }
    }
}

impl Element for EditorElement {
    type RequestLayoutState = Rc<RefCell<Measured>>;
    type PrepaintState = Painted;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let measured = Rc::new(RefCell::new(Measured {
            prepared: self.prepare(window, cx),
            wrapped: Vec::new(),
        }));
        let line_height = window.line_height();
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let single = matches!(self.editor.read(cx).lines, Lines::Single);
        let state = measured.clone();
        let id = window.request_measured_layout(style, move |known, available, window, _| {
            let width = known.width.or(match available.width {
                AvailableSpace::Definite(width) => Some(width),
                _ => None,
            });
            let Measured { prepared, wrapped } = &mut *measured.borrow_mut();
            let height = match if single { None } else { width } {
                // unwrapped, each line is one row: nothing to look up.
                None => prepared
                    .text
                    .split('\n')
                    .fold(px(0.), |sum, _| sum + line_height),
                Some(wrap) => {
                    if let Some(known) = wrapped.iter().find(|known| known.width == wrap) {
                        known.height
                    } else {
                        let lines = shape(window, prepared, Some(wrap));
                        let height = lines
                            .iter()
                            .fold(px(0.), |sum, line| sum + line.size(line_height).height);
                        wrapped.push(Wrapped {
                            width: wrap,
                            height,
                            lines,
                        });
                        height
                    }
                }
            };
            size(width.unwrap_or_default(), height.max(line_height))
        });
        (id, state)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        measured: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let prepared = self.prepare(window, cx);
        let line_height = window.line_height();
        let single = matches!(self.editor.read(cx).lines, Lines::Single);
        let wrap = (!single).then_some(bounds.size.width);
        let mut measured = measured.borrow_mut();
        let kept = measured
            .wrapped
            .iter()
            .position(|known| Some(known.width) == wrap)
            .filter(|_| measured.prepared == prepared);
        let lines = match kept {
            Some(ix) => measured.wrapped.swap_remove(ix).lines,
            None => shape(window, &prepared, wrap),
        };
        let editor = self.editor.read(cx);
        let mut shaped = Shaped {
            revision: editor.revision,
            bounds,
            line_height,
            lines,
        };
        if single && !editor.text.is_empty() {
            let caret = shaped.position(editor.cursor()).x;
            let visible = (bounds.size.width - px(2.)).max(px(0.));
            let width = shaped
                .lines
                .first()
                .map_or(px(0.), |line| line.size(line_height).width);
            let scroll = editor.horizontal_scroll.min((width - visible).max(px(0.)));
            let scroll = scroll.min(caret).max(caret - visible).max(px(0.));
            shaped.bounds.origin.x -= scroll;
        }
        let (cursor, selection) = if editor.selected.is_empty() {
            let at = if editor.text.is_empty() {
                point(px(0.), px(0.))
            } else {
                shaped.position(editor.cursor())
            };
            let caret = Bounds::new(shaped.bounds.origin + at, size(px(1.5), line_height));
            (Some(fill(caret, theme::accent())), Vec::new())
        } else {
            let color = ev_gui::Hsla::from(theme::link()).opacity(0.25);
            let rects = shaped
                .cover(&editor.selected)
                .into_iter()
                .map(|r| fill(Bounds::new(shaped.bounds.origin + r.origin, r.size), color))
                .collect();
            (None, rects)
        };
        let reveal = (editor.revision, editor.cursor());
        if editor.focus.is_focused(window)
            && editor.revealed != Some(reveal)
            && let Some(scroll) = editor.composer_scroll_handle()
        {
            let viewport = scroll.bounds().intersect(&window.content_mask().bounds);
            if viewport.size.height >= line_height {
                let caret = Bounds::new(
                    bounds.origin + shaped.position(editor.cursor()),
                    size(px(2.), line_height),
                );
                let mut offset = scroll.offset();
                let correction = if caret.top() < viewport.top() {
                    viewport.top() - caret.top()
                } else if caret.bottom() > viewport.bottom() {
                    viewport.bottom() - caret.bottom()
                } else {
                    px(0.)
                };
                offset.y = (offset.y + correction).clamp(-scroll.max_offset().height, px(0.));
                self.editor
                    .update(cx, |editor, _| editor.revealed = Some(reveal));
                if offset != scroll.offset() {
                    scroll.set_offset(offset);
                    // this frame's children already use the old offset. repaint
                    // once; the revision/cursor gate leaves manual scroll alone.
                    let editor = self.editor.downgrade();
                    window.on_next_frame(move |_, cx| {
                        let _ = editor.update(cx, |_, cx| cx.notify());
                    });
                }
            }
        }
        Painted {
            shaped: Some(shaped),
            cursor,
            selection,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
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
        let Some(shaped) = painted.shaped.take() else {
            return;
        };
        let mask = window.content_mask().bounds;
        for (origin, line) in shaped.showing(mask) {
            let _ = line.paint_background(
                origin,
                shaped.line_height,
                TextAlign::Left,
                Some(bounds),
                window,
                cx,
            );
        }
        for quad in painted.selection.drain(..) {
            window.paint_quad(quad);
        }
        for (origin, line) in shaped.showing(mask) {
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
        self.editor.update(cx, |editor, _| {
            editor.horizontal_scroll = bounds.origin.x - shaped.bounds.origin.x;
            editor.shaped = Some(shaped);
        });
    }
}

/// A listener for the action `A` that asks `event` of the owner, unless an
/// input method is composing.
fn emits<A>(event: EditorEvent) -> impl Fn(&mut Editor, &A, &mut Window, &mut Context<Editor>) {
    move |editor, _, _, cx| {
        if !editor.is_composing() {
            cx.emit(event);
        }
    }
}

impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context(self.mode.key_context())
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
            .on_action(cx.listener(emits::<Send>(EditorEvent::Send)))
            .on_action(cx.listener(emits::<Queue>(EditorEvent::Queue)))
            .on_action(cx.listener(emits::<Interrupt>(EditorEvent::Interrupt)))
            .on_action(cx.listener(|_, _: &Complete, _, cx| {
                cx.emit(EditorEvent::Complete);
            }))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .when(self.mode.composer(), |view| {
                view.on_action(cx.listener(Self::edit_draft))
            })
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .w_full()
            .when(matches!(self.lines, Lines::Single), |view| {
                view.overflow_hidden()
            })
            .child(EditorElement {
                editor: cx.entity(),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[ev_gui::test]
    fn secret_editor_masks_frames_and_does_not_copy_or_cut(cx: &mut ev_gui::TestAppContext) {
        let (editor, cx) =
            cx.add_window_view(|_, cx| Editor::new("Key", cx).single_line().secret());
        cx.update(|window, cx| {
            editor.update(cx, |e, cx| {
                e.set_text("private-api-key", cx);
                e.selected = 0..e.text.len();
                e.copy(&Copy, window, cx);
                e.cut(&Cut, window, cx);
                assert_eq!(e.text(), "private-api-key");
            });
            let prepared = EditorElement {
                editor: editor.clone(),
            }
            .prepare(window, cx);
            assert_eq!(prepared.text.as_ref(), "***************");
            assert!(cx.read_from_clipboard().is_none());
        });
    }
    #[ev_gui::test]
    fn draft_save_rejects_stale_and_disabled_origins(cx: &mut ev_gui::TestAppContext) {
        cx.new(|cx| {
            let mut editor = Editor::new("", cx).composer();
            editor.set_text("original", cx);
            let revision = editor.revision;
            editor.set_text("different", cx);
            editor.set_text("original", cx);
            assert!(editor.apply_draft(revision, "stale", cx).is_err());
            editor.set_enabled(false, cx);
            assert!(editor.apply_draft(editor.revision, "disabled", cx).is_err());
            editor.set_enabled(true, cx);
            let revision = editor.apply_draft(editor.revision, "saved", cx).unwrap();
            assert!(editor.apply_draft(revision, "saved twice", cx).is_ok());
            assert_eq!(editor.text(), "saved twice");
            editor
        });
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
        assert_eq!(byte_to_utf16("にほん", 3), 1);
        assert_eq!(byte_to_utf16("a😀b", 5), 3, "an emoji is two utf-16 units");
        assert_eq!(byte_to_utf16("ab", 9), 2);
    }
}

#[cfg(test)]
#[path = "editor/regression_tests.rs"]
mod regression_tests;
