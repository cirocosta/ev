// a cell is a small whole number and a window is a few thousand points, so
// the casts between them are exact in practice.
#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
//! one interactive terminal: a pty, a screen, and the element that draws it.
//!
//! the terminal is a viewer-local shell. it starts in a directory, it is drawn
//! from the cells alacritty's parser produces, and it says which machine it runs
//! on so a terminal beside a session from another machine cannot mislead.

pub mod actions;
pub mod element;
pub mod keys;
pub mod palette;
pub mod pty;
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

use crate::{
    palette::color,
    pty::{Launch, ShellSession, Signal},
    screen::{Cursor, Proxy, Run, Screen, Size, Snapshot, StyleKey},
};

/// where a terminal runs, which the shell cannot tell you by itself.
#[derive(Clone, Debug)]
pub struct Origin {
    /// the machine of the session this terminal belongs to, if it has one.
    pub session_machine: String,
    pub directory: PathBuf,
}

impl Origin {
    /// the one line the terminal shows above its first row. it never claims to
    /// run where the session runs: the session's machine is named as context.
    fn detail(&self) -> String {
        let directory = self.directory.display().to_string();
        let directory = match std::env::var("HOME") {
            Ok(home) if !home.is_empty() && directory.starts_with(&home) => {
                format!("~{}", &directory[home.len()..])
            }
            _ => directory,
        };
        if self.session_machine.is_empty() {
            format!("viewer-local · {directory}")
        } else {
            format!(
                "viewer-local · {directory} · session on {}",
                self.session_machine
            )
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

#[allow(clippy::struct_excessive_bools)] // one flag per independent piece of view state
pub struct Terminal {
    focus: FocusHandle,
    screen: Screen,
    session: Option<ShellSession>,
    origin: Origin,
    detail: String,
    size: Size,
    metrics: Metrics,
    snapshot: Snapshot,
    /// the shape of every run seen recently, by its text and style.
    shaped: HashMap<u64, WrappedLine>,
    /// the last frame's shaped rows, rebuilt only when something changed.
    shaped_rows: Rc<Vec<Vec<Shaped>>>,
    /// whether the grid, or the shapes it needs, is out of date.
    dirty: bool,
    title: Option<String>,
    failure: Option<String>,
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
    /// a terminal with a shell behind it.
    pub fn start(
        cx: &mut Context<Self>,
        origin: Origin,
        size: Size,
        metrics: Metrics,
        env: Vec<(String, String)>,
    ) -> Self {
        let (signals, incoming) = async_channel::bounded(64);
        let screen = Screen::new(size, Proxy { signals });
        let launch = Launch {
            directory: origin.directory.clone(),
            size,
            cell: metrics.report(),
            env,
        };
        let mut terminal = Self::new(cx, origin, screen, size, metrics);
        terminal.listen(cx, incoming);
        match ShellSession::spawn(launch, &terminal.screen) {
            Ok(session) => terminal.session = Some(session),
            Err(reason) => terminal.failure = Some(reason),
        }
        terminal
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
            session: None,
            origin,
            detail,
            size,
            metrics,
            snapshot: Snapshot::default(),
            shaped: HashMap::new(),
            shaped_rows: Rc::new(Vec::new()),
            dirty: true,
            title: None,
            failure: None,
            exit: None,
            watching: true,
            dragging: false,
            focus_requested: false,
            task: None,
        }
    }

    fn listen(&mut self, cx: &mut Context<Self>, signals: async_channel::Receiver<Signal>) {
        let task = cx.spawn(async move |this, cx| {
            while let Ok(signal) = signals.recv().await {
                // a shell that prints in a burst would otherwise cost one
                // update per read; the whole burst is one frame.
                let mut batch = vec![signal];
                while let Ok(next) = signals.try_recv() {
                    batch.push(next);
                }
                let applied = this.update(cx, |terminal, cx| {
                    for signal in batch {
                        terminal.apply(signal, cx);
                    }
                });
                if applied.is_err() {
                    return;
                }
            }
        });
        self.task = Some(task);
    }

    fn apply(&mut self, signal: Signal, cx: &mut Context<Self>) {
        match signal {
            Signal::Wakeup => {
                self.dirty = true;
                if self.watching {
                    cx.notify();
                }
            }
            Signal::Title(title) => {
                self.title = Some(title);
                cx.notify();
            }
            Signal::ResetTitle => {
                self.title = None;
                cx.notify();
            }
            Signal::PtyWrite(bytes) => self.write(bytes.as_bytes()),
            Signal::ColorRequest(index, format) => {
                let (r, g, b) = palette::rgb_of(index);
                let reply = format(alacritty_terminal::vte::ansi::Rgb { r, g, b });
                self.write(reply.as_bytes());
            }
            Signal::ChildExit(code) => {
                // the generic exit notification follows the child's real status.
                if self.exit.is_none() || code.is_some() {
                    self.exit = Some(code.map_or(Ending::Signal, Ending::Code));
                }
                // the loop has stopped, so a keypress would only fill a queue
                // nobody reads. a new terminal can start where this one was.
                self.session = None;
                self.dirty = true;
                cx.notify();
            }
            Signal::ClipboardStore(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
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

    pub fn exit(&self) -> Option<Ending> {
        self.exit
    }

    pub fn watch(&mut self, watching: bool) {
        self.watching = watching;
    }

    /// the frame to paint: a fresh one only when the grid changed.
    pub fn paint_state(&mut self, window: &mut Window, bounds: Bounds<Pixels>) -> Painted {
        if self.dirty {
            if let Some(snapshot) = self.screen.snapshot() {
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
            } else {
                // the parser may still hold its lock after its last wakeup.
                ev_view_ui::perf::next_frame(window, window.current_view());
            }
        }
        Painted {
            bounds,
            metrics: self.metrics,
            rows: self.shaped_rows.clone(),
            cursor: self.snapshot.cursor,
            focused: self.focus.is_focused(window),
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
            return;
        }
        self.size = size;
        self.dirty = true;
        self.screen.resize(size);
        // a pty resize fails hard inside the library once the shell is gone, so
        // an exited terminal only resizes the screen it draws.
        if let Some(session) = &self.session
            && self.exit.is_none()
        {
            session.resize(size, metrics.report());
        }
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

    fn write(&self, bytes: &[u8]) {
        if let Some(session) = &self.session {
            session.write(bytes);
        }
    }

    /// the byte a keystroke means, sent to the shell.
    pub fn key(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) {
        let Some(bytes) = self.screen.encode(keystroke) else {
            return;
        };
        self.write(&bytes);
        // typing follows the output again.
        if self.screen.display_offset() > 0 {
            self.screen.scroll_to_bottom();
            cx.notify();
        }
    }

    pub fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        let bytes = self.screen.paste(&text);
        self.write(&bytes);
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
        self.screen.clear_selection();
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
/// character, a dead-key result, or the text a tool injects. Composition is not
/// drawn before it commits, so a marked range has nothing to show yet.
impl EntityInputHandler for Terminal {
    fn text_for_range(
        &mut self,
        _: std::ops::Range<usize>,
        _: &mut Option<std::ops::Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        None
    }

    fn marked_text_range(
        &self,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        None
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {}

    fn replace_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        text: &str,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        if !text.is_empty() {
            let bytes = text.as_bytes().to_vec();
            self.write(&bytes);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        _: &str,
        _: Option<std::ops::Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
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
}

impl Painted {
    pub fn cols(&self) -> usize {
        if self.metrics.cell <= px(0.) {
            return 0;
        }
        (self.bounds.size.width / self.metrics.cell).floor() as usize
    }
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
    let mut style = base.clone();
    style.font_family = theme::MONO.into();
    style.font_size = font_size.into();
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

/// the default name of the nth terminal this process opened.
pub fn ordinal() -> usize {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_gui::{
        AppContext, Entity, IntoElement, ParentElement, Render, Styled, TestAppContext, div,
    };

    struct View(Entity<Terminal>);

    impl Render for View {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(element::TerminalElement {
                terminal: self.0.clone(),
            })
        }
    }

    #[ev_gui::test]
    fn generic_exit_preserves_child_status(cx: &mut TestAppContext) {
        let terminal = cx.new(|cx| {
            let (signals, _) = async_channel::unbounded();
            let size = Size::new(80, 24);
            Terminal::new(
                cx,
                Origin {
                    session_machine: String::new(),
                    directory: PathBuf::from("/tmp"),
                },
                Screen::new(size, Proxy { signals }),
                size,
                Metrics::default(),
            )
        });
        terminal.update(cx, |terminal, cx| {
            for code in [0, 1, 127, 130] {
                terminal.exit = None;
                terminal.apply(Signal::ChildExit(Some(code)), cx);
                terminal.apply(Signal::ChildExit(None), cx);
                assert_eq!(terminal.exit(), Some(Ending::Code(code)));
            }
            terminal.exit = None;
            terminal.apply(Signal::ChildExit(None), cx);
            assert_eq!(terminal.exit(), Some(Ending::Signal));
        });
    }

    #[ev_gui::test]
    fn a_contended_snapshot_retries_without_more_terminal_output(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| {
            View(cx.new(|cx| {
                let (signals, _) = async_channel::unbounded();
                let size = Size::new(80, 24);
                Terminal::new(
                    cx,
                    Origin {
                        session_machine: String::new(),
                        directory: PathBuf::from("/tmp"),
                    },
                    Screen::new(size, Proxy { signals }),
                    size,
                    Metrics::default(),
                )
            }))
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let terminal = cx.update(|_, cx| view.read(cx).0.clone());
        terminal.update(cx, |terminal, cx| {
            terminal.screen.feed(b"old");
            terminal.apply(Signal::Wakeup, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let (handle, previous) = terminal.update(cx, |terminal, _| {
            assert!(!terminal.dirty);
            terminal.screen.feed(b"\rnew text");
            (terminal.screen.handle(), terminal.shaped_rows.clone())
        });
        let guard = handle.lock();
        terminal.update(cx, |terminal, cx| terminal.apply(Signal::Wakeup, cx));
        cx.update(|window, cx| window.draw(cx).clear());
        terminal.update(cx, |terminal, _| {
            assert!(terminal.dirty, "a missed snapshot must stay pending");
            assert!(Rc::ptr_eq(&previous, &terminal.shaped_rows));
            assert_eq!(terminal.snapshot.cursor.unwrap().column, 3);
        });
        cx.simulate_vsync();
        terminal.update(cx, |terminal, _| assert!(terminal.dirty));
        drop(guard);
        // no new bytes, notification, or forced draw: the retry must wake itself.
        cx.simulate_vsync();
        terminal.update(cx, |terminal, _| {
            assert!(!terminal.dirty);
            assert_eq!(terminal.snapshot.cursor.unwrap().column, 8);
            assert!(
                terminal.snapshot.rows[0].runs[0]
                    .text
                    .starts_with("new text")
            );
        });
    }
}
