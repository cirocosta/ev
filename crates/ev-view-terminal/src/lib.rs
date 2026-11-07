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
pub mod pty;
pub mod screen;

use std::{
    collections::{HashMap, HashSet},
    hash::{Hash, Hasher},
    path::PathBuf,
};

use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use ev_gui::{
    App, Bounds, ClipboardItem, Context, FocusHandle, Focusable, Hsla, Keystroke, Pixels, Task,
    TextStyle, Window, WrappedLine, px, rgb,
};
use ev_view_ui::theme;

use crate::{
    element::TerminalElement,
    pty::{Launch, ShellSession, Signal},
    screen::{Cursor, Proxy, Run, Screen, Size, Snapshot, StyleKey},
};

/// where a terminal runs, which the shell cannot tell you by itself.
#[derive(Clone, Debug)]
pub struct Origin {
    /// the machine whose files this shell can reach.
    pub machine: String,
    pub directory: PathBuf,
}

impl Origin {
    /// the one line the terminal shows above its first row.
    pub fn detail(&self) -> String {
        let directory = self.directory.display().to_string();
        let directory = match std::env::var("HOME") {
            Ok(home) if !home.is_empty() && directory.starts_with(&home) => {
                format!("~{}", &directory[home.len()..])
            }
            _ => directory,
        };
        let machine = if self.machine.is_empty() {
            "this machine"
        } else {
            &self.machine
        };
        format!("{machine} · viewer-local · {directory}")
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

pub struct Terminal {
    focus: FocusHandle,
    screen: Screen,
    session: Option<ShellSession>,
    origin: Origin,
    size: Size,
    metrics: Metrics,
    snapshot: Snapshot,
    shaped: HashMap<u64, WrappedLine>,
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

    /// a terminal with no shell, which tests drive by feeding bytes.
    pub fn headless(cx: &mut Context<Self>, size: Size, metrics: Metrics) -> Self {
        let (signals, incoming) = async_channel::bounded(8);
        let screen = Screen::new(size, Proxy { signals });
        let mut terminal = Self::new(
            cx,
            Origin {
                machine: String::new(),
                directory: PathBuf::from("/"),
            },
            screen,
            size,
            metrics,
        );
        terminal.listen(cx, incoming);
        terminal
    }

    fn new(
        cx: &mut Context<Self>,
        origin: Origin,
        screen: Screen,
        size: Size,
        metrics: Metrics,
    ) -> Self {
        Self {
            focus: cx.focus_handle(),
            screen,
            session: None,
            origin,
            size,
            metrics,
            snapshot: Snapshot::default(),
            shaped: HashMap::new(),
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
                if this
                    .update(cx, |terminal, cx| terminal.apply(signal, cx))
                    .is_err()
                {
                    return;
                }
            }
        });
        self.task = Some(task);
    }

    fn apply(&mut self, signal: Signal, cx: &mut Context<Self>) {
        match signal {
            Signal::Wakeup => {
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
            Signal::Bell => {}
            Signal::PtyWrite(bytes) => self.write(bytes.as_bytes()),
            Signal::ColorRequest(index, format) => {
                let reply = format(ansi_rgb(index));
                self.write(reply.as_bytes());
            }
            Signal::ChildExit(code) => {
                self.exit = Some(code.map_or(Ending::Signal, Ending::Code));
                cx.notify();
            }
            Signal::ClipboardStore(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
        }
    }

    pub fn origin(&self) -> &Origin {
        &self.origin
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

    pub fn size(&self) -> Size {
        self.size
    }

    pub fn metrics(&self) -> Metrics {
        self.metrics
    }

    pub fn watch(&mut self, watching: bool) {
        self.watching = watching;
    }

    pub fn pid(&self) -> Option<i32> {
        self.session.as_ref().map(ShellSession::pid)
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    /// take a new snapshot and shape its rows, keeping the shapes that repeat.
    pub fn paint_state(&mut self, window: &mut Window, bounds: Bounds<Pixels>) -> Painted {
        if let Some(snapshot) = self.screen.snapshot() {
            self.snapshot = snapshot;
        }
        let base = window.text_style();
        let font = self.metrics.font;
        let mut used = HashSet::new();
        let mut rows = Vec::with_capacity(self.snapshot.rows.len());
        for row in &self.snapshot.rows {
            let mut shaped = Vec::with_capacity(row.runs.len());
            for run in &row.runs {
                let key = shape_key(run, font);
                let line = if let Some(line) = self.shaped.get(&key) {
                    line.clone()
                } else {
                    let line = shape(window, &base, run, font);
                    self.shaped.insert(key, line.clone());
                    line
                };
                used.insert(key);
                shaped.push((run.x, run.width, line, run.style()));
            }
            rows.push(shaped);
        }
        self.shaped.retain(|key, _| used.contains(key));
        Painted {
            bounds,
            metrics: self.metrics,
            rows,
            cursor: self.snapshot.cursor,
            display_offset: self.snapshot.display_offset,
            focused: self.focus.is_focused(window),
            failure: self.failure.clone(),
            exit: self.exit,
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

    pub fn write(&self, bytes: &[u8]) {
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
        cx.notify();
    }

    pub fn drag_start(&mut self, line: usize, column: usize, cx: &mut Context<Self>) {
        self.screen.begin_selection(line, column);
        self.dragging = true;
        cx.notify();
    }

    pub fn drag_move(&mut self, line: usize, column: usize, cx: &mut Context<Self>) {
        if !self.dragging {
            return;
        }
        self.screen.extend_selection(line, column);
        cx.notify();
    }

    pub fn drag_end(&mut self, cx: &mut Context<Self>) {
        if !self.dragging {
            return;
        }
        self.dragging = false;
        cx.notify();
    }

    pub fn has_selection(&self) -> bool {
        self.screen.has_selection()
    }

    pub fn selected_text(&self) -> Option<String> {
        self.screen.selection_text()
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.screen.clear_selection();
        cx.notify();
    }

    /// the element that draws this terminal.
    pub fn element(&self, cx: &Context<Self>) -> TerminalElement {
        TerminalElement {
            terminal: cx.entity(),
        }
    }
}

impl Focusable for Terminal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// what the element paints, taken once per frame.
pub struct Painted {
    pub bounds: Bounds<Pixels>,
    pub metrics: Metrics,
    pub rows: Vec<Vec<Shaped>>,
    pub cursor: Option<Cursor>,
    pub display_offset: usize,
    pub focused: bool,
    pub failure: Option<String>,
    pub exit: Option<Ending>,
}

impl Painted {
    pub fn cols(&self) -> usize {
        if self.metrics.cell <= px(0.) {
            return 0;
        }
        (self.bounds.size.width / self.metrics.cell).floor() as usize
    }
}

fn shape_key(run: &Run, font: Pixels) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    run.text.hash(&mut hasher);
    run.style().hash(&mut hasher);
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
    style.color = color(run.fg);
    let mut text_run = style.to_run(run.text.len());
    text_run.color = color(run.fg);
    if run.bold() {
        text_run.font.weight = ev_gui::FontWeight::BOLD;
    }
    if run.italic() {
        text_run.font.style = ev_gui::FontStyle::Italic;
    }
    if run.strikethrough() {
        text_run.strikethrough = Some(ev_gui::StrikethroughStyle {
            thickness: px(1.),
            color: Some(color(run.fg)),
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

/// the color a cell names, resolved on the viewer's palette.
pub fn color(color: Color) -> Hsla {
    match color {
        Color::Spec(value) => {
            rgb(u32::from(value.r) << 16 | u32::from(value.g) << 8 | u32::from(value.b)).into()
        }
        Color::Indexed(index) => theme::terminal(index).into(),
        Color::Named(name) => match name {
            NamedColor::Background => theme::terminal_ground().into(),
            NamedColor::Foreground | NamedColor::BrightForeground => theme::text().into(),
            NamedColor::Cursor => theme::terminal_cursor().into(),
            NamedColor::DimForeground => theme::muted().into(),
            other => theme::terminal(named_index(other)).into(),
        },
    }
}

fn named_index(name: NamedColor) -> u8 {
    match name {
        NamedColor::Black => 0,
        NamedColor::Red => 1,
        NamedColor::Green => 2,
        NamedColor::Yellow => 3,
        NamedColor::Blue => 4,
        NamedColor::Magenta => 5,
        NamedColor::Cyan => 6,
        NamedColor::BrightBlack => 8,
        NamedColor::BrightRed => 9,
        NamedColor::BrightGreen => 10,
        NamedColor::BrightYellow => 11,
        NamedColor::BrightBlue => 12,
        NamedColor::BrightMagenta => 13,
        NamedColor::BrightCyan => 14,
        NamedColor::BrightWhite => 15,
        _ => 7,
    }
}

/// the rgb a color query answers with.
fn ansi_rgb(index: usize) -> Rgb {
    let color = match u8::try_from(index) {
        Ok(index) => theme::terminal(index),
        Err(_) => theme::accent(),
    };
    let color = u32::from(color);
    Rgb {
        r: (color >> 16) as u8,
        g: (color >> 8) as u8,
        b: color as u8,
    }
}

/// the default name of the nth terminal this process opened.
pub fn ordinal() -> usize {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}
