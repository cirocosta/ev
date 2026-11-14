// a cell is a small whole number and a window is a few thousand points, so
// the casts between them are exact in practice.
#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
//! A remote terminal presentation, local viewport, selection and text shaping.

pub mod actions;
pub mod element;
pub mod screen;

use std::{
    collections::{HashMap, HashSet},
    hash::{Hash, Hasher},
    path::PathBuf,
    rc::Rc,
};

use ev_gui::{
    App, Bounds, ClipboardItem, Context, EntityInputHandler, FocusHandle, Focusable, Keystroke,
    Pixels, Point, Task, TextStyle, UTF16Selection, Window, WrappedLine, px,
};
use ev_view_ui::theme;

use crate::screen::{Cursor, Run, Screen, Size, Snapshot, StyleKey};

/// Pure user intents; no local mode-dependent byte encoding.
pub enum Intent {
    Key {
        name: String,
        text: String,
        modifiers: u8,
    },
    Text(String),
    Paste(String),
    Resize(Size, (u16, u16)),
    Resync,
    /// the viewer's appearance changed: the server's default colors follow.
    Appearance {
        dark: bool,
    },
}

pub type InputSink = Rc<dyn Fn(Intent) -> Result<(), String>>;

/// where a terminal runs, which the shell cannot tell you by itself.
#[derive(Clone, Debug)]
pub struct Origin {
    /// the machine of the session this terminal belongs to, if it has one.
    pub session_machine: String,
    pub directory: PathBuf,
}

impl Origin {
    fn detail(&self) -> String {
        if self.directory.as_os_str().is_empty() {
            format!("{} · connecting", self.session_machine)
        } else {
            format!("{} · {}", self.session_machine, self.directory.display())
        }
    }
}

/// one cell and one line in pixels, which fixes the whole grid.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Metrics {
    pub cell: Pixels,
    pub line: Pixels,
    pub font: Pixels,
}

impl Metrics {
    /// the cell size in the device pixels a size report asks for.
    pub fn report(&self) -> (u16, u16) {
        (to_u16(self.cell), to_u16(self.line))
    }
}

/// how a shell ended: with a code, or on a signal the code cannot name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    Code(i32),
    Signal,
}

/// one run of text ready to paint: where it starts, how wide it is, and how.
pub type Shaped = (usize, usize, WrappedLine, StyleKey);

struct Composition {
    text: String,
    marked: std::ops::Range<usize>,
    selected: std::ops::Range<usize>,
}

#[allow(clippy::struct_excessive_bools)] // one flag per independent piece of view state
pub struct Terminal {
    focus: FocusHandle,
    screen: Screen,
    input: Option<InputSink>,
    origin: Origin,
    detail: String,
    size: Size,
    metrics: Metrics,
    requested: Option<(Size, (u16, u16))>,
    /// whether the viewer draws dark, and what the server last heard.
    dark: bool,
    told_dark: Option<bool>,
    snapshot: Snapshot,
    /// the shape of every run seen recently, by its text and style.
    shaped: HashMap<u64, WrappedLine>,
    /// the last frame's shaped rows, rebuilt only when something changed.
    shaped_rows: Rc<Vec<Vec<Shaped>>>,
    /// whether the grid, or the shapes it needs, is out of date.
    dirty: bool,
    title: Option<String>,
    failure: Option<String>,
    input_error: Option<String>,
    marked: Option<Composition>,
    internal_error: Option<String>,
    exit: Option<Ending>,
    /// whether a draw of this terminal is on screen, so quiet output does not
    /// wake a window nobody is looking at.
    watching: bool,
    /// where a selection drag started.
    dragging: bool,
    /// set when the workbench shows this terminal and wants it to take keys.
    focus_requested: bool,
    task: Option<Task<()>>,
}

impl Terminal {
    /// An unattached presentation. Only the application adapter owns transport.
    pub fn remote(cx: &mut Context<Self>, origin: Origin, size: Size, metrics: Metrics) -> Self {
        Self::new(cx, origin, Screen::new(size), size, metrics)
    }

    pub fn set_directory(&mut self, directory: PathBuf, cx: &mut Context<Self>) {
        self.origin.directory = directory;
        self.detail = self.origin.detail();
        cx.notify();
    }
    /// The appearance the server heard with the attachment itself.
    pub fn attached_dark(&mut self, dark: bool) {
        self.dark = dark;
        self.told_dark = Some(dark);
    }
    /// Follows the viewer's appearance: the server hears of a change at
    /// once while this terminal holds the input, else once it does.
    pub fn set_dark(&mut self, dark: bool, cx: &mut Context<Self>) {
        self.dark = dark;
        self.request_appearance(cx);
    }
    pub fn set_input(&mut self, input: InputSink) {
        self.input = Some(input);
    }
    pub fn set_task(&mut self, task: Task<()>) {
        self.task = Some(task);
    }
    pub fn failed(&mut self, error: String, cx: &mut Context<Self>) {
        self.failure = Some(error);
        self.input = None;
        cx.notify();
    }
    pub fn ended(&mut self, code: Option<i32>, cx: &mut Context<Self>) {
        self.exit = Some(code.map_or(Ending::Signal, Ending::Code));
        self.input = None;
        cx.notify();
    }
    pub fn apply_remote(&mut self, update: screen::Update, title: String, cx: &mut Context<Self>) {
        if !self.screen.apply(update) {
            self.send(Intent::Resync, cx);
            return;
        }
        self.failure = None;
        self.title = Some(title);
        self.dirty = true;
        self.request_size(cx);
        // the appearance may have changed while the attachment was made.
        self.request_appearance(cx);
        if self.watching {
            cx.notify();
        }
    }
    fn new(
        cx: &mut Context<Self>,
        origin: Origin,
        screen: Screen,
        size: Size,
        metrics: Metrics,
    ) -> Self {
        let detail = origin.detail();
        Self {
            focus: cx.focus_handle(),
            screen,
            input: None,
            origin,
            detail,
            size,
            metrics,
            requested: None,
            dark: true,
            told_dark: None,
            snapshot: Snapshot::default(),
            shaped: HashMap::new(),
            shaped_rows: Rc::new(Vec::new()),
            dirty: true,
            title: None,
            failure: None,
            input_error: None,
            marked: None,
            internal_error: None,
            exit: None,
            watching: true,
            dragging: false,
            focus_requested: false,
            task: None,
        }
    }

    /// where this terminal runs, as the one line its status bar shows.
    pub fn detail(&self) -> &str {
        &self.detail
    }

    /// the tab's name: what the program called itself, or the start directory.
    pub fn title(&self) -> String {
        if let Some(title) = self
            .failure
            .as_ref()
            .or(self.title.as_ref())
            .filter(|title| !title.is_empty())
        {
            return title.clone();
        }
        self.origin.directory.file_name().map_or_else(
            || "terminal".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        )
    }

    pub fn failure(&self) -> Option<&String> {
        self.failure.as_ref()
    }

    pub fn input_error(&self) -> Option<&String> {
        self.input_error.as_ref()
    }

    pub fn internal_error(&self) -> Option<&String> {
        self.internal_error.as_ref()
    }

    pub fn exit(&self) -> Option<Ending> {
        self.exit
    }

    pub fn watch(&mut self, watching: bool) {
        self.watching = watching;
    }

    /// the frame to paint: a fresh one only when the grid changed.
    pub fn paint_state(&mut self, window: &mut Window, bounds: Bounds<Pixels>) -> Painted {
        if self.dirty {
            let snapshot = self.screen.snapshot();
            self.snapshot = snapshot;
            let base = window.text_style();
            let font = self.metrics.font;
            self.shaped_rows = Rc::new(shape_rows(
                &mut self.shaped,
                &self.snapshot,
                &base,
                font,
                window,
            ));
            self.dirty = false;
        }
        Painted {
            bounds,
            metrics: self.metrics,
            rows: self.shaped_rows.clone(),
            cursor: self.snapshot.cursor,
            focused: self.focus.is_focused(window),
            background: self.snapshot.background,
            cursor_color: self.snapshot.cursor_color,
        }
    }

    /// fit the grid to the space it was given, and tell the shell.
    pub fn fit(&mut self, bounds: Bounds<Pixels>, cx: &mut Context<Self>) {
        let metrics = self.metrics;
        if metrics.cell <= px(0.) || metrics.line <= px(0.) {
            return;
        }
        let cols = (bounds.size.width / metrics.cell).floor().max(1.0) as usize;
        let rows = (bounds.size.height / metrics.line).floor().max(1.0) as usize;
        let size = Size::new(cols, rows);
        if size == self.size {
            self.request_size(cx);
            return;
        }
        self.size = size;
        self.dirty = true;
        self.request_size(cx);
        cx.notify();
    }

    pub fn set_metrics(&mut self, metrics: Metrics, cx: &mut Context<Self>) {
        if metrics == self.metrics {
            return;
        }
        self.metrics = metrics;
        self.shaped.clear();
        self.dirty = true;
        cx.notify();
    }

    pub fn focus(&self) -> &FocusHandle {
        &self.focus
    }

    /// ask the next draw to focus this terminal, which is how a tab that was
    /// just opened or activated takes the keys without a click.
    pub fn request_focus(&mut self) {
        self.focus_requested = true;
    }

    pub fn take_focus_request(&mut self) -> bool {
        std::mem::take(&mut self.focus_requested)
    }

    fn request_size(&mut self, cx: &mut Context<Self>) {
        let request = (self.size, self.metrics.report());
        if self.metrics.cell > px(0.)
            && self.metrics.line > px(0.)
            && self.input.is_some()
            && self.requested != Some(request)
            && self.send(Intent::Resize(request.0, request.1), cx)
        {
            self.requested = Some(request);
        }
    }

    fn request_appearance(&mut self, cx: &mut Context<Self>) {
        if self.input.is_some()
            && self.told_dark != Some(self.dark)
            && self.send(Intent::Appearance { dark: self.dark }, cx)
        {
            self.told_dark = Some(self.dark);
        }
    }

    fn send(&mut self, intent: Intent, cx: &mut Context<Self>) -> bool {
        let user = matches!(
            intent,
            Intent::Key { .. } | Intent::Text(_) | Intent::Paste(_)
        );
        let appearance = matches!(intent, Intent::Appearance { .. });
        let result = self.input.as_ref().map_or_else(
            || Err("Terminal not ready or disconnected; input was not sent. Wait for attachment or reconnect.".into()),
            |input| input(intent),
        );
        match result {
            Ok(()) => {
                let cleared = if user {
                    self.input_error.take()
                } else {
                    self.internal_error.take()
                };
                if cleared.is_some() {
                    cx.notify();
                }
                true
            }
            Err(error) => {
                // output/automatic resize must not erase a user's admission refusal.
                if user {
                    self.input_error = Some(error);
                } else {
                    let what = if appearance {
                        "color"
                    } else {
                        "size/synchronization"
                    };
                    self.internal_error = Some(format!("Terminal {what} update failed: {error}"));
                }
                cx.notify();
                false
            }
        }
    }

    fn edit_composition(
        &self,
        replacement: Option<std::ops::Range<usize>>,
        text: &str,
    ) -> Result<(String, std::ops::Range<usize>), String> {
        let old = self
            .marked
            .as_ref()
            .map_or("", |marked| marked.text.as_str());
        let range = replacement.unwrap_or_else(|| {
            self.marked
                .as_ref()
                .map_or(0..0, |marked| marked.marked.clone())
        });
        if range.start > range.end || range.end > old.encode_utf16().count() {
            return Err("Invalid terminal composition replacement; input was not sent".into());
        }
        let start = ev_view_ui::editor::utf16_to_byte(old, range.start);
        let end = ev_view_ui::editor::utf16_to_byte(old, range.end);
        if old.len() - (end - start) + text.len() > 64 << 10 {
            return Err("Terminal composition too large; input was not sent".into());
        }
        let mut next = String::with_capacity(old.len() - (end - start) + text.len());
        next.push_str(&old[..start]);
        next.push_str(text);
        next.push_str(&old[end..]);
        let start = ev_view_ui::editor::byte_to_utf16(old, start);
        Ok((next, start..start + text.encode_utf16().count()))
    }

    /// Mode-dependent keys are encoded only by the server owner.
    pub fn key(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) -> bool {
        if keystroke.modifiers.platform {
            return false;
        }
        // printable text must reach the native input context exactly once. Option
        // remains Meta; Ctrl and named editing keys retain semantic encoding.
        // Enter and Tab carry a control character as their text, but the input
        // context turns them into commands, not text: left to it, they would
        // never reach the shell.
        let printable = keystroke
            .key_char
            .as_ref()
            .is_some_and(|text| !text.chars().any(char::is_control));
        if !keystroke.modifiers.control
            && !keystroke.modifiers.alt
            && (printable || self.marked.is_some())
        {
            return false;
        }
        self.send(
            Intent::Key {
                name: keystroke.key.clone(),
                text: keystroke.key_char.clone().unwrap_or_default(),
                modifiers: u8::from(keystroke.modifiers.shift)
                    | u8::from(keystroke.modifiers.alt) << 1
                    | u8::from(keystroke.modifiers.control) << 2,
            },
            cx,
        );
        self.return_to_live(cx);
        true
    }

    fn return_to_live(&mut self, cx: &mut Context<Self>) {
        if self.screen.display_offset() > 0 {
            self.screen.scroll_to_bottom();
            self.dirty = true;
            cx.notify();
        }
    }

    pub fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        self.send(Intent::Paste(text), cx);
    }

    pub fn copy(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(text) = self.screen.selection_text() else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }

    pub fn scroll(&mut self, lines: i32, cx: &mut Context<Self>) {
        self.screen.scroll(lines);
        self.dirty = true;
        cx.notify();
    }

    pub fn drag_start(&mut self, line: usize, column: usize, cx: &mut Context<Self>) {
        self.screen.begin_selection(line, column);
        self.dragging = true;
        self.dirty = true;
        cx.notify();
    }

    pub fn drag_move(&mut self, line: usize, column: usize, cx: &mut Context<Self>) {
        if !self.dragging {
            return;
        }
        self.screen.extend_selection(line, column);
        self.dirty = true;
        cx.notify();
    }

    pub fn drag_end(&mut self, cx: &mut Context<Self>) {
        if !self.dragging {
            return;
        }
        self.dragging = false;
        self.dirty = true;
        cx.notify();
    }
}

impl Focusable for Terminal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Text the platform hands over as text rather than as keys: a composed
/// character or the text a tool injects. Composition stays local to the native
/// input context; no marked preview is drawn or sent to the PTY before commit.
impl EntityInputHandler for Terminal {
    fn text_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        adjusted: &mut Option<std::ops::Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let text: Vec<_> = self.marked.as_ref()?.text.encode_utf16().collect();
        let part = text.get(range.clone())?;
        let text = String::from_utf16(part).ok()?;
        *adjusted = Some(range);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self
                .marked
                .as_ref()
                .map_or(0..0, |marked| marked.selected.clone()),
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        self.marked
            .as_ref()
            .filter(|marked| !marked.marked.is_empty())
            .map(|marked| marked.marked.clone())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(marked) = self.marked.take() {
            self.send(Intent::Text(marked.text), cx);
            self.return_to_live(cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        replacement: Option<std::ops::Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.edit_composition(replacement, text) {
            Ok((text, _)) => {
                self.marked = None;
                if !text.is_empty() {
                    self.send(Intent::Text(text), cx);
                    self.return_to_live(cx);
                }
            }
            Err(error) => {
                self.input_error = Some(error);
                cx.notify();
            }
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        replacement: Option<std::ops::Range<usize>>,
        text: &str,
        selected: Option<std::ops::Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.edit_composition(replacement, text) {
            Ok((text, marked)) => {
                let length = marked.end - marked.start;
                let selected = selected.unwrap_or(length..length);
                let selected = marked.start + selected.start.min(length)
                    ..marked.start + selected.end.min(length);
                self.marked = (!text.is_empty()).then_some(Composition {
                    text,
                    marked,
                    selected,
                });
            }
            Err(error) => {
                self.input_error = Some(error);
                cx.notify();
            }
        }
    }

    fn bounds_for_range(
        &mut self,
        _: std::ops::Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(bounds)
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

/// what the element paints, taken once per frame.
pub struct Painted {
    pub bounds: Bounds<Pixels>,
    pub metrics: Metrics,
    pub rows: Rc<Vec<Vec<Shaped>>>,
    pub cursor: Option<Cursor>,
    pub focused: bool,
    pub cursor_color: Option<u32>,
    pub background: Option<u32>,
}

impl Painted {
    pub fn cols(&self) -> usize {
        if self.metrics.cell <= px(0.) {
            return 0;
        }
        (self.bounds.size.width / self.metrics.cell).floor() as usize
    }
}

/// a color the server resolved, as the window paints it.
pub(crate) fn color(rgb: u32) -> ev_gui::Hsla {
    ev_gui::rgb(rgb).into()
}

/// shape every run of a snapshot, reusing the shapes of runs that repeat.
fn shape_rows(
    cache: &mut HashMap<u64, WrappedLine>,
    snapshot: &Snapshot,
    base: &TextStyle,
    font: Pixels,
    window: &mut Window,
) -> Vec<Vec<Shaped>> {
    let mut used = HashSet::new();
    let mut rows = Vec::with_capacity(snapshot.rows.len());
    for row in &snapshot.rows {
        let mut shaped = Vec::with_capacity(row.runs.len());
        for run in &row.runs {
            let key = shape_key(run, font);
            let line = if let Some(line) = cache.get(&key) {
                line.clone()
            } else {
                let line = shape(window, base, run, font);
                cache.insert(key, line.clone());
                line
            };
            used.insert(key);
            shaped.push((run.x, run.width, line, run.style));
        }
        rows.push(shaped);
    }
    // a run that scrolled away will not come back at the same key.
    cache.retain(|key, _| used.contains(key));
    rows
}

fn shape_key(run: &Run, font: Pixels) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    run.text.hash(&mut hasher);
    run.style.hash(&mut hasher);
    f32::from(font).to_bits().hash(&mut hasher);
    hasher.finish()
}

/// a pixel length as the whole number a size report carries.
fn to_u16(value: Pixels) -> u16 {
    let value = f32::from(value);
    u16::try_from(value.max(0.).round() as i32).unwrap_or(0)
}

fn shape(window: &mut Window, base: &TextStyle, run: &Run, font_size: Pixels) -> WrappedLine {
    static FEATURES: std::sync::LazyLock<ev_gui::FontFeatures> = std::sync::LazyLock::new(|| {
        ev_gui::FontFeatures(std::sync::Arc::new(vec![
            ("liga".into(), 0),
            ("clig".into(), 0),
            ("calt".into(), 0),
        ]))
    });
    let mut style = base.clone();
    style.font_family = theme::MONO.into();
    style.font_size = font_size.into();
    style.font_features = FEATURES.clone();
    style.color = color(run.style.fg);
    let mut text_run = style.to_run(run.text.len());
    text_run.color = color(run.style.fg);
    if run.style.bold {
        text_run.font.weight = ev_gui::FontWeight::BOLD;
    }
    if run.style.italic {
        text_run.font.style = ev_gui::FontStyle::Italic;
    }
    if run.style.underline {
        text_run.underline = Some(ev_gui::UnderlineStyle {
            thickness: px(1.),
            color: Some(color(run.style.fg)),
            wavy: false,
        });
    }
    if run.style.strikethrough {
        text_run.strikethrough = Some(ev_gui::StrikethroughStyle {
            thickness: px(1.),
            color: Some(color(run.style.fg)),
        });
    }
    window
        .text_system()
        .shape_text(run.text.clone().into(), font_size, &[text_run], None, None)
        .ok()
        .and_then(|lines| lines.into_iter().next())
        .unwrap_or_else(|| {
            window
                .text_system()
                .shape_text(" ".into(), font_size, &[], None, None)
                .ok()
                .and_then(|lines| lines.into_iter().next())
                .expect("a space always shapes")
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_gui::{AppContext as _, TestAppContext, point, size};
    #[ev_gui::test]
    fn pixel_metric_changes_reach_owner_even_when_grid_dimensions_do_not_change(
        cx: &mut TestAppContext,
    ) {
        let sent = Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = sent.clone();
        let terminal = cx.new(|cx| {
            Terminal::remote(
                cx,
                Origin {
                    session_machine: "fixture".into(),
                    directory: "/fixture".into(),
                },
                Size::new(80, 24),
                Metrics::default(),
            )
        });
        terminal.update(cx, |terminal, cx| {
            terminal.set_input(Rc::new(move |intent| {
                if let Intent::Resize(size, cell) = intent {
                    sink.borrow_mut().push((size, cell));
                }
                Ok(())
            }));
            terminal.set_metrics(
                Metrics {
                    cell: px(8.),
                    line: px(16.),
                    font: px(13.),
                },
                cx,
            );
            terminal.fit(
                Bounds::new(point(px(0.), px(0.)), size(px(640.), px(384.))),
                cx,
            );
            terminal.set_metrics(
                Metrics {
                    cell: px(9.),
                    line: px(18.),
                    font: px(14.),
                },
                cx,
            );
            terminal.fit(
                Bounds::new(point(px(0.), px(0.)), size(px(720.), px(432.))),
                cx,
            );
        });
        assert_eq!(
            *sent.borrow(),
            [(Size::new(80, 24), (8, 16)), (Size::new(80, 24), (9, 18))]
        );
    }
    #[ev_gui::test]
    fn an_appearance_change_is_sent_once_while_the_terminal_holds_input(cx: &mut TestAppContext) {
        let sent = Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = sent.clone();
        let terminal = cx.new(|cx| {
            Terminal::remote(
                cx,
                Origin {
                    session_machine: "fixture".into(),
                    directory: "/fixture".into(),
                },
                Size::new(80, 24),
                Metrics::default(),
            )
        });
        terminal.update(cx, |terminal, cx| {
            // the attachment itself named light.
            terminal.attached_dark(false);
            // before the first state there is no input to carry a change.
            terminal.set_dark(true, cx);
            terminal.set_input(Rc::new(move |intent| {
                if let Intent::Appearance { dark } = intent {
                    sink.borrow_mut().push(dark);
                }
                Ok(())
            }));
            terminal.set_dark(true, cx);
            terminal.set_dark(true, cx);
            terminal.set_dark(false, cx);
        });
        assert_eq!(*sent.borrow(), [true, false]);
    }
    #[ev_gui::test]
    fn enter_and_tab_are_keys_though_the_platform_gives_them_a_character(cx: &mut TestAppContext) {
        let sent = Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = sent.clone();
        let terminal = cx.new(|cx| {
            Terminal::remote(
                cx,
                Origin {
                    session_machine: "fixture".into(),
                    directory: "/fixture".into(),
                },
                Size::new(80, 24),
                Metrics::default(),
            )
        });
        terminal.update(cx, |terminal, cx| {
            terminal.set_input(Rc::new(move |intent| {
                if let Intent::Key { name, .. } = intent {
                    sink.borrow_mut().push(name);
                }
                Ok(())
            }));
            // as macOS reports them: a named key that also carries text. The
            // input context inserts no text for these, so they must not wait
            // for it.
            for (key, text) in [("enter", "\n"), ("tab", "\t")] {
                let keystroke = Keystroke {
                    key: key.into(),
                    key_char: Some(text.into()),
                    ..Keystroke::default()
                };
                assert!(
                    terminal.key(&keystroke, cx),
                    "{key} was left to the input context"
                );
            }
            // a letter and a space do reach the shell through it.
            for (key, text) in [("a", "a"), ("space", " ")] {
                let keystroke = Keystroke {
                    key: key.into(),
                    key_char: Some(text.into()),
                    ..Keystroke::default()
                };
                assert!(!terminal.key(&keystroke, cx), "{key} would be sent twice");
            }
        });
        assert_eq!(*sent.borrow(), ["enter", "tab"]);
    }
    fn update() -> screen::Update {
        screen::Update {
            epoch: 1,
            revision: 1,
            base: 0,
            size: Size::new(8, 2),
            history_drop: 0,
            history_add: vec![1],
            live: vec![2, 3],
            rows: (1..=3)
                .map(|id| screen::RemoteRow {
                    id,
                    version: 1,
                    width: 8,
                    copy_width: 4,
                    continues: false,
                    spacer: false,
                    runs: vec![screen::RemoteRun {
                        x: 0,
                        width: 4,
                        text: "test".into(),
                        glyphs: Vec::new(),
                        fg: 0,
                        bg: 1,
                        flags: 0,
                    }],
                })
                .collect(),
            cursor: None,
            colors: vec![0; 259],
            reverse: false,
        }
    }
    #[ev_gui::test]
    fn startup_and_local_refusals_remain_visible_across_render(cx: &mut TestAppContext) {
        let terminal = cx.new(|cx| {
            Terminal::remote(
                cx,
                Origin {
                    session_machine: "fixture".into(),
                    directory: "/fixture".into(),
                },
                Size::new(8, 2),
                Metrics::default(),
            )
        });
        terminal.update(cx, |terminal, cx| {
            terminal.send(Intent::Text("early".into()), cx);
            assert!(
                terminal.input_error().is_some(),
                "startup input silently disappeared"
            );
            terminal.set_input(Rc::new(|_| Err("queue full; input was not sent".into())));
            terminal.send(Intent::Text("rejected".into()), cx);
            terminal.apply_remote(update(), String::new(), cx);
            assert!(
                terminal.input_error().is_some(),
                "render cleared admission error"
            );
            terminal.set_input(Rc::new(|_| Ok(())));
            terminal.send(Intent::Text("ready".into()), cx);
            assert!(terminal.input_error().is_none());
        });
    }
    #[ev_gui::test]
    fn scroll_preserves_selection_until_anchored_row_is_evicted(cx: &mut TestAppContext) {
        let terminal = cx.new(|cx| {
            Terminal::remote(
                cx,
                Origin {
                    session_machine: "fixture".into(),
                    directory: "/fixture".into(),
                },
                Size::new(8, 2),
                Metrics::default(),
            )
        });
        terminal.update(cx, |terminal, cx| {
            terminal.apply_remote(update(), String::new(), cx);
            terminal.scroll(1, cx);
            terminal.drag_start(0, 0, cx);
            terminal.drag_move(0, 3, cx);
            terminal.drag_end(cx);
            assert_eq!(terminal.screen.selection_text().as_deref(), Some("test"));
            terminal.scroll(-1, cx);
            terminal.scroll(1, cx);
            assert_eq!(terminal.screen.selection_text().as_deref(), Some("test"));
            let mut next = update();
            next.base = 1;
            next.revision = 2;
            next.history_drop = 1;
            next.history_add.clear();
            next.rows.clear();
            next.colors.clear();
            terminal.apply_remote(next, String::new(), cx);
            assert!(terminal.screen.selection_text().is_none());
        });
    }
    #[ev_gui::test]
    fn internal_resize_failure_does_not_create_or_replace_user_notice(cx: &mut TestAppContext) {
        let terminal = cx.new(|cx| {
            Terminal::remote(
                cx,
                Origin {
                    session_machine: "fixture".into(),
                    directory: "/fixture".into(),
                },
                Size::new(8, 2),
                Metrics::default(),
            )
        });
        terminal.update(cx, |terminal, cx| {
            terminal.set_input(Rc::new(|intent| {
                Err(if matches!(intent, Intent::Paste(_)) {
                    "paste refused"
                } else {
                    "internal resize refused"
                }
                .into())
            }));
            terminal.send(Intent::Resize(Size::new(8, 2), (8, 16)), cx);
            assert!(terminal.input_error().is_none(), "unsolicited user notice");
            terminal.send(Intent::Paste("x".into()), cx);
            terminal.send(Intent::Resize(Size::new(8, 2), (8, 16)), cx);
            terminal.send(Intent::Resync, cx);
            assert_eq!(
                terminal.input_error().map(String::as_str),
                Some("paste refused")
            );
        });
    }
}
