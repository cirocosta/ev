//! A deterministic terminal source for tests and demos.
//!
//! It plays the server: each terminal keeps a small screen of its own and
//! sends the same states the real server does (baselines and deltas, row
//! ids, scrollback, colors), so the replica, the task and the view run
//! the production paths. The "shell" echoes keys at a prompt and runs a
//! few scripted programs:
//!
//! | command | does |
//! | --- | --- |
//! | `top` | a full-screen redraw at 60 Hz until `q` or ctrl-c |
//! | `burst [n]` | `n` (100,000) lines of colored output, as fast as the consumer takes them |
//! | `colors` | the 16 ANSI colors, the 256-color cube, and true color |
//! | `boxes` | box drawing, CJK and emoji on the grid |
//! | `title text` | sets the program's title |
//! | `clear` | clears the screen |
//! | `exit` | the shell exits with status 0 |
//! | `kill` | the shell dies on a signal |
//!
//! Every attachment starts with a baseline. The attachment channel is
//! bounded, so a burst produces lines only as fast as the consumer
//! takes states. Nothing is random: two runs send the same frames.

// colors are hexadecimal, and the programs are small scripted arithmetic
#![allow(
    clippy::unreadable_literal,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    clippy::manual_is_multiple_of,
    clippy::explicit_counter_loop
)]

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use ev_protocol::terminal as wire;
use parking_lot::Mutex;
use tokio::sync::mpsc;

use super::source::{
    Appearance, Attachment, Frame, Info, InputSink, TerminalError, TerminalSource, WireInput,
};
use crate::directory::SessionKey;
use crate::source::BoxFuture;

/// Lines a burst produces per state: the viewer takes a state, then asks
/// for the next, so this is the grain of the backpressure.
const BATCH: usize = 500;
/// The refresh of `top`.
const TOP_TICK: Duration = Duration::from_nanos(16_666_667);

/// What the synthetic server saw, for tests.
#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub starts: usize,
    pub infos: usize,
    pub attaches: usize,
    pub closes: usize,
    /// Every input of the viewer, in the order it arrived, except the
    /// `Seen` reports.
    pub inputs: Vec<WireInput>,
    /// Attachments that are open now.
    pub attached: usize,
}

#[derive(Default)]
struct World {
    shells: HashMap<String, Arc<Shell>>,
    stats: Stats,
    /// What the next calls fail with, oldest first.
    close_failures: VecDeque<TerminalError>,
    start_failures: VecDeque<TerminalError>,
}

/// The synthetic source. Clone the `Arc` to keep a handle for the test.
pub struct SyntheticTerminals {
    world: Arc<Mutex<World>>,
    /// Closes wait while this is false.
    close_gate: tokio::sync::watch::Sender<bool>,
    text_gate: Arc<Mutex<()>>,
    burst_gate: Mutex<Option<Arc<tokio::sync::Semaphore>>>,
    #[cfg(feature = "probe")]
    start_gate: tokio::sync::watch::Sender<bool>,
}

impl Default for SyntheticTerminals {
    fn default() -> Self {
        Self {
            world: Arc::default(),
            close_gate: tokio::sync::watch::Sender::new(true),
            text_gate: Arc::default(),
            burst_gate: Mutex::default(),
            #[cfg(feature = "probe")]
            start_gate: tokio::sync::watch::Sender::new(true),
        }
    }
}

impl SyntheticTerminals {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Holds the answers of `close` while `hold` is true, as a server that
    /// is slow to answer does; the call is not counted until it answers.
    pub fn hold_closes(&self, hold: bool) {
        self.close_gate.send_replace(!hold);
    }

    /// Holds the synthetic start reply so the reader can observe Connecting.
    #[cfg(feature = "probe")]
    pub fn hold_starts(&self, hold: bool) {
        self.start_gate.send_replace(!hold);
    }

    /// Parks the terminal task at its next text send, after recording that
    /// send in `stats`. Drop the guard to let it consume commands again.
    pub fn hold_text(&self) -> parking_lot::MutexGuard<'_, ()> {
        self.text_gate.lock()
    }

    /// Before attaching, arm a gate after each sent burst batch. Release one
    /// batch with a permit, then close the gate to let the remaining burst
    /// run freely. Only the synthetic driver is affected.
    pub fn gate_burst(&self) -> Arc<tokio::sync::Semaphore> {
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        *self.burst_gate.lock() = Some(gate.clone());
        gate
    }

    /// The grid size applied by the shell, independent of viewer frames.
    pub fn grid_size(&self, id: &str) -> Option<(usize, usize)> {
        let shell = self.world.lock().shells.get(id).cloned()?;
        let engine = shell.engine.lock();
        Some((engine.cols, engine.rows))
    }

    pub fn stats(&self) -> Stats {
        self.world.lock().stats.clone()
    }

    /// The next `close` calls fail with these, in order.
    pub fn fail_closes(&self, failures: impl IntoIterator<Item = TerminalError>) {
        self.world.lock().close_failures.extend(failures);
    }

    /// The next `start` calls fail with these, in order.
    pub fn fail_starts(&self, failures: impl IntoIterator<Item = TerminalError>) {
        self.world.lock().start_failures.extend(failures);
    }

    /// Whether the server still has terminal `id`.
    pub fn has(&self, id: &str) -> bool {
        self.world.lock().shells.contains_key(id)
    }

    /// How many states terminal `id`'s shell has sent to its viewers: a
    /// barrier for tests of what the viewer does not publish.
    pub fn states_sent(&self, id: &str) -> usize {
        self.world.lock().shells.get(id).map_or(0, |shell| {
            shell.sent.load(std::sync::atomic::Ordering::Relaxed)
        })
    }

    /// Drops the open attachments of terminal `id` with `reason`, as a
    /// lost connection does. The shell stays.
    pub fn drop_connection(&self, id: &str, reason: &str) {
        let shell = self.world.lock().shells.get(id).cloned();
        if let Some(shell) = shell {
            let _ = shell.control.send(Control::Drop(reason.to_owned()));
        }
    }

    /// Ends the shell of terminal `id` the way the server reports it:
    /// with a status, or (`None`) on a signal.
    pub fn exit(&self, id: &str, code: Option<i32>) {
        let shell = self.world.lock().shells.get(id).cloned();
        if let Some(shell) = shell {
            let _ = shell
                .control
                .send(Control::Exit(code.map_or(Ended::Signal, Ended::Code)));
        }
    }

    /// Types `text` at terminal `id`'s prompt as if the viewer had sent it.
    pub fn type_text(&self, id: &str, text: &str) {
        let shell = self.world.lock().shells.get(id).cloned();
        if let Some(shell) = shell {
            let _ = shell
                .control
                .send(Control::Input(WireInput::Text(text.to_owned())));
        }
    }
}

/// How a shell ended: with a status, or on a signal.
#[derive(Clone, Copy)]
enum Ended {
    Code(i32),
    Signal,
}

impl Ended {
    fn code(self) -> Option<i32> {
        match self {
            Ended::Code(code) => Some(code),
            Ended::Signal => None,
        }
    }
}

enum Control {
    Input(WireInput),
    Drop(String),
    Exit(Ended),
}

struct Shell {
    cwd: String,
    engine: Mutex<Engine>,
    /// Inputs and controls of the open attachments' driver. One driver
    /// reads at a time: a new attachment takes control, as the server's.
    control: mpsc::UnboundedSender<Control>,
    inbox: tokio::sync::Mutex<mpsc::UnboundedReceiver<Control>>,
    exited: Mutex<Option<Ended>>,
    /// States sent to viewers, for `states_sent`.
    sent: std::sync::atomic::AtomicUsize,
}

fn session_dir(_session: &SessionKey) -> String {
    "/synthetic/project".to_owned()
}

impl TerminalSource for SyntheticTerminals {
    fn start(
        &self,
        session: &SessionKey,
        id: &str,
        size: wire::Size,
        appearance: Appearance,
    ) -> BoxFuture<'static, Result<Info, TerminalError>> {
        let world = Arc::clone(&self.world);
        let (session, id) = (session.clone(), id.to_owned());
        #[cfg(feature = "probe")]
        let mut start = self.start_gate.subscribe();
        Box::pin(async move {
            #[cfg(feature = "probe")]
            let _ = start.wait_for(|ready| *ready).await;
            let mut w = world.lock();
            w.stats.starts += 1;
            if let Some(error) = w.start_failures.pop_front() {
                return Err(error);
            }
            let cwd = session_dir(&session);
            let (control, inbox) = mpsc::unbounded_channel();
            let mut engine = Engine::new(size);
            engine.dark = appearance == Appearance::Dark;
            let shell = Arc::new(Shell {
                cwd: cwd.clone(),
                engine: Mutex::new(engine),
                control,
                inbox: tokio::sync::Mutex::new(inbox),
                exited: Mutex::new(None),
                sent: std::sync::atomic::AtomicUsize::new(0),
            });
            w.shells.insert(id, shell);
            Ok(Info { cwd, exited: false })
        })
    }

    fn info(
        &self,
        _session: &SessionKey,
        id: &str,
    ) -> BoxFuture<'static, Result<Info, TerminalError>> {
        let world = Arc::clone(&self.world);
        let id = id.to_owned();
        Box::pin(async move {
            let mut w = world.lock();
            w.stats.infos += 1;
            match w.shells.get(&id) {
                Some(shell) => Ok(Info {
                    cwd: shell.cwd.clone(),
                    exited: shell.exited.lock().is_some(),
                }),
                None => Err(TerminalError::new(
                    "terminal no longer exists; the server may have restarted; no replacement was created",
                )),
            }
        })
    }

    fn attach(
        &self,
        _session: &SessionKey,
        id: &str,
        appearance: Appearance,
    ) -> BoxFuture<'static, Result<Attachment, TerminalError>> {
        let world = Arc::clone(&self.world);
        let id = id.to_owned();
        let text_gate = Arc::clone(&self.text_gate);
        let burst_gate = self.burst_gate.lock().take();
        Box::pin(async move {
            let shell = {
                let mut w = world.lock();
                w.stats.attaches += 1;
                w.shells.get(&id).cloned().ok_or_else(|| {
                    TerminalError::new("terminal no longer exists; no replacement was created")
                })?
            };
            // the attaching viewer's appearance is the terminal's
            shell.engine.lock().dark = appearance == Appearance::Dark;
            let (frames, receiver) = async_channel::bounded(2);
            let (input, inputs) = mpsc::unbounded_channel();
            // the previous attachment's driver ends with its guard, and
            // releases the shell's inbox to this one
            let driver = tokio::spawn(drive(Arc::clone(&shell), frames, inputs, burst_gate));
            world.lock().stats.attached += 1;
            Ok(Attachment {
                input: Arc::new(Sink {
                    input,
                    world: Arc::clone(&world),
                    text_gate,
                }),
                frames: receiver,
                guard: Box::new(Guard {
                    driver,
                    world: Arc::clone(&world),
                }),
            })
        })
    }

    fn close(
        &self,
        _session: &SessionKey,
        id: &str,
    ) -> BoxFuture<'static, Result<(), TerminalError>> {
        let world = Arc::clone(&self.world);
        let id = id.to_owned();
        let mut gate = self.close_gate.subscribe();
        Box::pin(async move {
            let _ = gate.wait_for(|open| *open).await;
            let mut w = world.lock();
            w.stats.closes += 1;
            if let Some(error) = w.close_failures.pop_front() {
                return Err(error);
            }
            w.shells.remove(&id);
            Ok(())
        })
    }
}

struct Sink {
    input: mpsc::UnboundedSender<WireInput>,
    world: Arc<Mutex<World>>,
    text_gate: Arc<Mutex<()>>,
}

impl InputSink for Sink {
    fn send(&self, input: WireInput) -> Result<(), String> {
        if !matches!(input, WireInput::Seen(_)) {
            self.world.lock().stats.inputs.push(input.clone());
        }
        let _hold = matches!(input, WireInput::Text(_)).then(|| self.text_gate.lock());
        self.input
            .send(input)
            .map_err(|_| "terminal disconnected; input was not sent".to_owned())
    }
}

struct Guard {
    driver: tokio::task::JoinHandle<()>,
    world: Arc<Mutex<World>>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.driver.abort();
        let mut w = self.world.lock();
        w.stats.attached = w.stats.attached.saturating_sub(1);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Program {
    Prompt,
    Top,
    Burst,
}

/// Plays the server for one attachment: reads the viewer's input, runs
/// the program, and sends states as fast as the consumer takes them.
async fn drive(
    shell: Arc<Shell>,
    frames: async_channel::Sender<Result<Frame, String>>,
    mut inputs: mpsc::UnboundedReceiver<WireInput>,
    mut burst_gate: Option<Arc<tokio::sync::Semaphore>>,
) {
    let mut inbox = shell.inbox.lock().await;
    let mut tick = tokio::time::interval(TOP_TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut baseline = true;
    {
        let mut e = shell.engine.lock();
        e.want_baseline();
    }
    loop {
        // send what changed
        let state = {
            let mut e = shell.engine.lock();
            if e.dirty || baseline {
                Some(e.frame(std::mem::take(&mut baseline)))
            } else {
                None
            }
        };
        if let Some(state) = state {
            if frames.send(Ok(Frame::State(state))).await.is_err() {
                return;
            }
            shell
                .sent
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            // a burst goes on at once; a prompt waits for input
            let burst = shell.engine.lock().program == Program::Burst;
            if burst {
                if let Some(gate) = &burst_gate {
                    if let Ok(permit) = gate.acquire().await {
                        permit.forget();
                    } else {
                        burst_gate = None;
                    }
                }
                shell.engine.lock().burst_step();
                continue;
            }
        }
        let program = shell.engine.lock().program;
        tokio::select! {
            biased;
            control = inbox.recv() => match control {
                None => return,
                Some(Control::Drop(reason)) => {
                    let _ = frames.send(Err(reason)).await;
                    return;
                }
                Some(Control::Exit(ended)) => {
                    *shell.exited.lock() = Some(ended);
                    let _ = frames.send(Ok(Frame::Exit { code: ended.code() })).await;
                    return;
                }
                Some(Control::Input(input)) => { shell.engine.lock().input(&input); }
            },
            input = inputs.recv() => match input {
                None => return,
                Some(WireInput::Resync) => baseline = true,
                Some(input) => {
                    let exit = shell.engine.lock().input(&input);
                    if let Some(ended) = exit {
                        *shell.exited.lock() = Some(ended);
                        // the last screen goes first, then the exit
                        let state = shell.engine.lock().frame(false);
                        let _ = frames.send(Ok(Frame::State(state))).await;
                        let _ = frames
                            .send(Ok(Frame::Exit { code: ended.code() }))
                            .await;
                        return;
                    }
                }
            },
            _ = tick.tick(), if program == Program::Top => {
                shell.engine.lock().top_step();
            }
        }
    }
}

// -- the screen -------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
struct Pen {
    fg: u32,
    bg: u32,
    flags: u8,
}

const PLAIN: Pen = Pen {
    fg: 0,
    bg: 1,
    flags: 0,
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Cell {
    ch: char,
    /// 2 for a wide character, 0 for the spacer after one.
    width: u8,
    pen: Pen,
}

const BLANK: Cell = Cell {
    ch: ' ',
    width: 1,
    pen: PLAIN,
};

struct Line {
    id: u64,
    version: u64,
    /// The version the viewer last got in full; 0 when it has none.
    sent: u64,
    cells: Vec<Cell>,
}

impl Line {
    fn blank(id: u64, cols: usize) -> Self {
        Self {
            id,
            version: 1,
            sent: 0,
            cells: vec![BLANK; cols],
        }
    }

    fn to_row(&self) -> wire::Row {
        let end = self
            .cells
            .iter()
            .rposition(|c| c.ch != ' ' || c.pen != PLAIN)
            .map_or(0, |i| i + 1);
        let copy_width = self
            .cells
            .iter()
            .rposition(|c| c.ch != ' ')
            .map_or(0, |i| i + 1);
        let mut runs: Vec<wire::Run> = Vec::new();
        let mut col = 0usize;
        let mut open: Option<(Pen, usize, String, Vec<wire::Glyph>, usize)> = None;
        let close = |runs: &mut Vec<wire::Run>,
                     run: (Pen, usize, String, Vec<wire::Glyph>, usize)| {
            let (pen, x, text, mut glyphs, cells) = run;
            if text.is_ascii() {
                glyphs.clear();
            }
            runs.push(wire::Run {
                x: u16::try_from(x).unwrap_or(0),
                width: u16::try_from(cells).unwrap_or(0),
                text,
                glyphs,
                fg: pen.fg,
                bg: pen.bg,
                flags: pen.flags,
            });
        };
        for cell in &self.cells[..end] {
            if cell.width == 0 {
                col += 1;
                continue;
            }
            match &mut open {
                Some((pen, _, text, glyphs, cells)) if *pen == cell.pen => {
                    text.push(cell.ch);
                    glyphs.push(wire::Glyph {
                        end: u32::try_from(text.len()).unwrap_or(0),
                        width: u16::from(cell.width),
                    });
                    *cells += usize::from(cell.width);
                }
                _ => {
                    if let Some(run) = open.take() {
                        close(&mut runs, run);
                    }
                    let text = cell.ch.to_string();
                    let glyphs = vec![wire::Glyph {
                        end: u32::try_from(text.len()).unwrap_or(0),
                        width: u16::from(cell.width),
                    }];
                    open = Some((cell.pen, col, text, glyphs, usize::from(cell.width)));
                }
            }
            col += 1;
        }
        if let Some(run) = open.take() {
            close(&mut runs, run);
        }
        wire::Row {
            id: self.id,
            version: self.version,
            width: u16::try_from(self.cells.len()).unwrap_or(0),
            copy_width: u16::try_from(copy_width).unwrap_or(0),
            continues: false,
            spacer: false,
            runs,
        }
    }
}

struct Engine {
    /// The colors of the controlling viewer's appearance.
    dark: bool,
    cols: usize,
    rows: usize,
    cell: (u16, u16),
    epoch: u64,
    revision: u64,
    next_id: u64,
    history: VecDeque<Line>,
    live: Vec<Line>,
    /// History lines scrolled since the last state.
    added: usize,
    dropped: u32,
    x: usize,
    y: usize,
    pen: Pen,
    cursor_shape: u8,
    title: String,
    dirty: bool,
    baseline: bool,
    program: Program,
    typed: String,
    tick: u64,
    burst_left: usize,
    burst_next: usize,
    scrollback: usize,
}

const PROMPT: &str = "$ ";

impl Engine {
    fn new(size: wire::Size) -> Self {
        let (cols, rows) = (usize::from(size.cols), usize::from(size.rows));
        let mut e = Self {
            dark: true,
            cols,
            rows,
            cell: (size.cell_width, size.cell_height),
            epoch: 1,
            revision: 0,
            next_id: 1,
            history: VecDeque::new(),
            live: Vec::new(),
            added: 0,
            dropped: 0,
            x: 0,
            y: 0,
            pen: PLAIN,
            cursor_shape: 1,
            title: String::new(),
            dirty: true,
            baseline: true,
            program: Program::Prompt,
            typed: String::new(),
            tick: 0,
            burst_left: 0,
            burst_next: 0,
            scrollback: wire::MAX_ROWS,
        };
        for _ in 0..rows {
            let line = e.blank();
            e.live.push(line);
        }
        e.write_line("ev synthetic terminal: try top, burst, colors, boxes, title x, exit");
        e.prompt();
        e
    }

    fn blank(&mut self) -> Line {
        let id = self.next_id;
        self.next_id += 1;
        Line::blank(id, self.cols)
    }

    fn want_baseline(&mut self) {
        self.baseline = true;
        self.dirty = true;
    }

    fn touch(&mut self, row: usize) {
        self.live[row].version += 1;
        self.dirty = true;
    }

    fn scroll(&mut self) {
        let top = self.live.remove(0);
        self.history.push_back(top);
        self.added += 1;
        if self.history.len() > self.scrollback {
            self.history.pop_front();
            self.dropped += 1;
            // a dropped line that was never sent is not in the viewer's
            // history: the batch stays below the limit, so this holds
        }
        let line = self.blank();
        self.live.push(line);
        self.dirty = true;
    }

    fn newline(&mut self) {
        self.x = 0;
        if self.y + 1 >= self.rows {
            self.scroll();
        } else {
            self.y += 1;
        }
    }

    fn put(&mut self, ch: char) {
        let width = match ch {
            '\u{1100}'..='\u{115f}'
            | '\u{2e80}'..='\u{a4cf}'
            | '\u{ac00}'..='\u{d7a3}'
            | '\u{f900}'..='\u{faff}'
            | '\u{ff00}'..='\u{ff60}'
            | '\u{1f300}'..='\u{1faff}' => 2,
            _ => 1,
        };
        if self.x + width > self.cols {
            self.newline();
        }
        let (y, x, pen) = (self.y, self.x, self.pen);
        let cells = &mut self.live[y].cells;
        let new = Cell {
            ch,
            width: width as u8,
            pen,
        };
        if cells[x] != new || (width == 2 && cells[x + 1].width != 0) {
            cells[x] = new;
            if width == 2 {
                cells[x + 1] = Cell {
                    ch: ' ',
                    width: 0,
                    pen,
                };
            }
            self.touch(y);
        }
        self.x += width;
    }

    fn write(&mut self, text: &str) {
        for ch in text.chars() {
            match ch {
                '\n' => self.newline(),
                '\r' => self.x = 0,
                ch => self.put(ch),
            }
        }
        self.dirty = true;
    }

    fn write_line(&mut self, text: &str) {
        self.write(text);
        self.newline();
    }

    fn prompt(&mut self) {
        let green = Pen {
            fg: wire::INDEX + 2,
            bg: 1,
            flags: wire::BOLD,
        };
        let old = std::mem::replace(&mut self.pen, green);
        self.write(PROMPT);
        self.pen = old;
        self.typed.clear();
    }

    fn clear(&mut self) {
        for row in 0..self.rows {
            let id = self.live[row].id;
            let version = self.live[row].version + 1;
            let sent = self.live[row].sent;
            self.live[row] = Line {
                id,
                version,
                sent,
                cells: vec![BLANK; self.cols],
            };
        }
        self.x = 0;
        self.y = 0;
        self.dirty = true;
    }

    /// Takes an input; `Some(code)` when the shell exits.
    fn input(&mut self, input: &WireInput) -> Option<Ended> {
        match input {
            WireInput::Key(key) => {
                let control = key.modifiers & 4 != 0;
                let name = key.name.as_str();
                match self.program {
                    Program::Top | Program::Burst => {
                        let quit = name == "q" && self.program == Program::Top;
                        if quit || (control && name == "c") {
                            self.end_program();
                        }
                    }
                    Program::Prompt => match name {
                        "c" if control => {
                            self.write_line("^C");
                            self.prompt();
                        }
                        "enter" => return self.run(),
                        "backspace" => {
                            if self.typed.pop().is_some() && self.x > PROMPT.len() {
                                self.x -= 1;
                                let (y, x) = (self.y, self.x);
                                self.live[y].cells[x] = BLANK;
                                self.touch(y);
                            }
                        }
                        "space" => self.type_char(' '),
                        _ if !control => {
                            let text = if key.text.is_empty() { name } else { &key.text };
                            let mut chars = text.chars();
                            if let (Some(c), None) = (chars.next(), chars.next()) {
                                self.type_char(c);
                            }
                        }
                        _ => {}
                    },
                }
            }
            WireInput::Text(text) | WireInput::Paste(text) => {
                if self.program == Program::Prompt {
                    for c in text.chars() {
                        if c == '\n' {
                            if let Some(exit) = self.run() {
                                return Some(exit);
                            }
                        } else if !c.is_control() {
                            self.type_char(c);
                        }
                    }
                }
            }
            WireInput::Resize(size) => self.resize(*size),
            _ => {}
        }
        None
    }

    fn type_char(&mut self, c: char) {
        self.typed.push(c);
        self.put(c);
        self.dirty = true;
    }

    fn end_program(&mut self) {
        self.program = Program::Prompt;
        self.cursor_shape = 1;
        self.clear();
        self.prompt();
    }

    fn run(&mut self) -> Option<Ended> {
        let line = std::mem::take(&mut self.typed);
        self.newline();
        let mut words = line.split_whitespace();
        let command = words.next().unwrap_or("");
        let rest: Vec<&str> = words.collect();
        match command {
            "" => {}
            "top" => {
                self.program = Program::Top;
                self.cursor_shape = 0;
                self.tick = 0;
                self.top_step();
                return None;
            }
            "burst" => {
                self.burst_left = rest.first().and_then(|n| n.parse().ok()).unwrap_or(100_000);
                self.burst_next = 0;
                self.program = Program::Burst;
                self.cursor_shape = 0;
                self.burst_step();
                return None;
            }
            "colors" => self.colors(),
            "boxes" => self.boxes(),
            "title" => self.title = rest.join(" "),
            "clear" => {
                self.clear();
            }
            "echo" => self.write_line(&rest.join(" ")),
            "exit" => return Some(Ended::Code(0)),
            "kill" => return Some(Ended::Signal),
            other => self.write_line(&format!("ev-synth: {other}: command not found")),
        }
        self.prompt();
        None
    }

    fn resize(&mut self, size: wire::Size) {
        let (cols, rows) = (usize::from(size.cols), usize::from(size.rows));
        self.cell = (size.cell_width, size.cell_height);
        if cols == self.cols && rows == self.rows {
            return;
        }
        // lines keep their content; the screen is the last `rows` lines
        let mut all: Vec<Line> = self.history.drain(..).collect();
        all.append(&mut self.live);
        for line in &mut all {
            line.cells.resize(cols, BLANK);
            line.sent = 0;
        }
        let cursor_line = all.len().saturating_sub(self.rows) + self.y;
        // the blank lines below take the new width
        self.cols = cols;
        while all.len() < rows {
            let line = self.blank();
            all.push(line);
        }
        let split = all.len() - rows;
        self.live = all.split_off(split);
        self.history = all.into();
        // a smaller screen pushes lines into the history: it keeps its limit
        while self.history.len() > self.scrollback {
            self.history.pop_front();
        }
        self.cols = cols;
        self.rows = rows;
        self.y = cursor_line.saturating_sub(split).min(rows - 1);
        self.x = self.x.min(cols - 1);
        self.epoch += 1;
        self.added = 0;
        self.dropped = 0;
        self.baseline = true;
        self.dirty = true;
    }

    fn colors(&mut self) {
        for base in [0u32, 8] {
            for i in 0..8 {
                self.pen = Pen {
                    fg: 1,
                    bg: wire::INDEX + base + i,
                    flags: 0,
                };
                self.write("   ");
            }
            self.pen = PLAIN;
            self.write("  ");
            for i in 0..8 {
                self.pen = Pen {
                    fg: wire::INDEX + base + i,
                    bg: 1,
                    flags: if i % 2 == 0 { 0 } else { wire::BOLD },
                };
                self.write("text ");
            }
            self.pen = PLAIN;
            self.newline();
        }
        for row in 0..6u32 {
            for col in 0..36u32 {
                self.pen = Pen {
                    fg: 1,
                    bg: wire::INDEX + 16 + row * 36 + col,
                    flags: 0,
                };
                self.write(" ");
            }
            self.pen = PLAIN;
            self.newline();
        }
        for step in 0..48u32 {
            let v = step * 5;
            self.pen = Pen {
                fg: 1,
                bg: wire::RGB | (v << 16) | ((255 - v) << 8) | 0x80,
                flags: 0,
            };
            self.write(" ");
        }
        self.pen = PLAIN;
        self.newline();
        let styles = [
            ("bold", wire::BOLD),
            ("italic", wire::ITALIC),
            ("underline", wire::UNDERLINE),
            ("strike", wire::STRIKE),
            ("inverse", wire::INVERSE),
        ];
        for (name, flags) in styles {
            self.pen = Pen {
                fg: 0,
                bg: 1,
                flags,
            };
            self.write(name);
            self.pen = PLAIN;
            self.write(" ");
        }
        self.newline();
    }

    fn boxes(&mut self) {
        for line in [
            "┌──────────┬──────────┐",
            "│ cell     │ grid     │",
            "├──────────┼──────────┤",
            "│ 日本語   │ ＡＢＣ   │",
            "│ héllo    │ 😀 ok    │",
            "└──────────┴──────────┘",
            "▁▂▃▄▅▆▇█ ░▒▓ ╭─╮╰─╯",
        ] {
            self.write_line(line);
        }
    }

    // -- programs -----------------------------------------------------------

    fn top_step(&mut self) {
        self.tick += 1;
        let t = self.tick;
        let (cols, rows) = (self.cols, self.rows);
        let header = Pen {
            fg: wire::INDEX,
            bg: wire::INDEX + 4,
            flags: 0,
        };
        let mut lines: Vec<(Pen, String)> = Vec::with_capacity(rows);
        lines.push((
            PLAIN,
            format!(
                "top - {:02}:{:02}:{:02} up 3 days, load average: {:.2}, {:.2}, {:.2}",
                (t / 3600) % 24,
                (t / 60) % 60,
                t % 60,
                1.0 + (t % 97) as f64 / 50.0,
                0.8 + (t % 53) as f64 / 40.0,
                0.5 + (t % 31) as f64 / 30.0
            ),
        ));
        lines.push((
            PLAIN,
            format!(
                "Tasks: {} total, {} running   Cpu(s): {:4.1} us, {:4.1} sy",
                300 + t % 7,
                1 + t % 5,
                (t * 7 % 1000) as f64 / 10.0,
                (t * 3 % 400) as f64 / 10.0
            ),
        ));
        lines.push((
            header,
            format!(
                "{:>7} {:<10} {:>5} {:>5} {:>9}  COMMAND",
                "PID", "USER", "CPU%", "MEM%", "TIME+"
            ),
        ));
        for n in 0..rows.saturating_sub(3) {
            let pid = 1000 + n * 37;
            let cpu = ((t as usize * 31 + n * 17) % 1000) as f64 / 10.0;
            // about one row in ten changes its numbers each tick
            let cpu = if (t as usize + n) % 10 == 0 {
                cpu
            } else {
                ((n * 17) % 1000) as f64 / 10.0
            };
            let time = if (t as usize + n) % 10 == 0 {
                t as usize
            } else {
                n * 13
            };
            lines.push((
                PLAIN,
                format!(
                    "{pid:>7} {:<10} {cpu:>5.1} {:>5.1} {:>6}:{:02}.{:02}  {}",
                    ["root", "ciro", "daemon", "www"][n % 4],
                    ((n * 7) % 100) as f64 / 10.0,
                    time / 6000,
                    (time / 100) % 60,
                    time % 100,
                    [
                        "ev serve",
                        "cargo build",
                        "rustc",
                        "kernel_task",
                        "WindowServer"
                    ][n % 5],
                ),
            ));
        }
        for (row, (pen, text)) in lines.into_iter().enumerate().take(rows) {
            let mut cells = vec![BLANK; cols];
            let mut x = 0;
            for ch in text.chars() {
                if x >= cols {
                    break;
                }
                cells[x] = Cell { ch, width: 1, pen };
                x += 1;
            }
            if pen != PLAIN {
                // the heading bar spans the row
                for cell in &mut cells {
                    cell.pen = pen;
                }
            }
            if self.live[row].cells != cells {
                self.live[row].cells = cells;
                self.touch(row);
            }
        }
        self.dirty = true;
    }

    fn burst_step(&mut self) {
        let batch = self.burst_left.min(BATCH);
        for _ in 0..batch {
            let n = self.burst_next;
            self.burst_next += 1;
            let fg = if n % 5 == 4 {
                wire::RGB | ((n as u32 * 40503) & 0xff_ffff)
            } else {
                wire::INDEX + 1 + (n as u32 % 14)
            };
            self.pen = Pen {
                fg,
                bg: 1,
                flags: u8::from(n % 7 == 0),
            };
            self.write(&format!(
                "line {n:>6}: the quick brown fox jumps over the lazy dog {}",
                n * 2654435761 % 1_000_003
            ));
            self.newline();
        }
        self.pen = PLAIN;
        self.burst_left -= batch;
        if self.burst_left == 0 {
            self.program = Program::Prompt;
            self.cursor_shape = 1;
            self.prompt();
        }
    }

    // -- states -------------------------------------------------------------

    fn frame(&mut self, baseline: bool) -> wire::State {
        let baseline = baseline || std::mem::take(&mut self.baseline);
        self.dirty = false;
        let mut rows = Vec::new();
        let add_from = self.history.len().saturating_sub(self.added);
        if baseline {
            for line in &mut self.history {
                rows.push(line.to_row());
                line.sent = line.version;
            }
        } else {
            for line in self.history.iter_mut().skip(add_from) {
                if line.version != line.sent {
                    rows.push(line.to_row());
                    line.sent = line.version;
                }
            }
        }
        for line in &mut self.live {
            if baseline || line.version != line.sent {
                rows.push(line.to_row());
                line.sent = line.version;
            }
        }
        let history_add: Vec<u64> = if baseline {
            self.history.iter().map(|l| l.id).collect()
        } else {
            self.history.iter().skip(add_from).map(|l| l.id).collect()
        };
        let base = if baseline { 0 } else { self.revision };
        self.revision += 1;
        let state = wire::State {
            attachment: 1,
            epoch: self.epoch,
            revision: self.revision,
            base,
            size: wire::Size {
                cols: u16::try_from(self.cols).unwrap_or(80),
                rows: u16::try_from(self.rows).unwrap_or(24),
                cell_width: self.cell.0,
                cell_height: self.cell.1,
            },
            history_drop: if baseline { 0 } else { self.dropped },
            history_add,
            live: self.live.iter().map(|l| l.id).collect(),
            rows,
            cursor: wire::Cursor {
                row: u16::try_from(self.y).unwrap_or(0),
                col: u16::try_from(self.x.min(self.cols - 1)).unwrap_or(0),
                shape: self.cursor_shape,
            },
            title: self.title.clone(),
            reverse: false,
            colors: if baseline {
                default_colors(self.dark)
            } else {
                Vec::new()
            },
        };
        self.added = 0;
        self.dropped = 0;
        state
    }
}

/// The 259 colors of a baseline: default foreground, background and
/// cursor, then the 256-color palette (the 16 ANSI colors, the 6x6x6
/// cube, the gray ramp), in `0xRRGGBB`.
pub fn default_colors(dark: bool) -> Vec<u32> {
    const ANSI_DARK: [u32; 16] = [
        0x1d1f21, 0xcc6666, 0xb5bd68, 0xf0c674, 0x81a2be, 0xb294bb, 0x8abeb7, 0xc5c8c6, 0x969896,
        0xd54e53, 0xb9ca4a, 0xe7c547, 0x7aa6da, 0xc397d8, 0x70c0b1, 0xeaeaea,
    ];
    const ANSI_LIGHT: [u32; 16] = [
        0x1d1f21, 0xa3362f, 0x4c6a14, 0x8a6100, 0x2a5d9f, 0x7e3f98, 0x1d6b66, 0x5e6265, 0x777b7e,
        0xb42318, 0x3d6a00, 0x7c5700, 0x1f55b0, 0x8b3aa8, 0x0f6c66, 0xa0a4a8,
    ];
    let ansi = if dark { &ANSI_DARK } else { &ANSI_LIGHT };
    // mirror ev-server's dynamic defaults so an uncolored synthetic screen
    // has the same ground, text and caret as a real terminal
    let mut colors = if dark {
        vec![0x00ee_eef1, 0x0018_191c, 0x00dc_a55c]
    } else {
        vec![0x0024_262d, 0x00fa_fbfc, 0x0097_5f17]
    };
    colors.extend_from_slice(ansi);
    let level = |v: u32| if v == 0 { 0 } else { 55 + v * 40 };
    for i in 0..216u32 {
        colors.push(level(i / 36) << 16 | level(i / 6 % 6) << 8 | level(i % 6));
    }
    for i in 0..24u32 {
        let v = 8 + i * 10;
        colors.push(v << 16 | v << 8 | v);
    }
    colors
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baseline_colors_match_the_servers_dynamic_defaults() {
        for (dark, defaults) in [
            (true, [0x00ee_eef1, 0x0018_191c, 0x00dc_a55c]),
            (false, [0x0024_262d, 0x00fa_fbfc, 0x0097_5f17]),
        ] {
            let colors = default_colors(dark);
            assert_eq!(colors.len(), 259);
            assert_eq!(colors[..3], defaults);
        }
    }

    #[test]
    fn a_screen_made_taller_and_wider_takes_text_to_its_last_column() {
        let size = |cols, rows| wire::Size {
            cols,
            rows,
            cell_width: 0,
            cell_height: 0,
        };
        let mut engine = Engine::new(size(40, 8));
        // the blank lines the taller screen adds must be as wide as it is
        engine.input(&WireInput::Resize(size(100, 30)));
        engine.write(&"x".repeat(100 * 30 + 5));
        // writing past the old width did not panic: take the state
        let _state = engine.frame(false);
    }

    #[test]
    fn a_resize_makes_a_baseline_the_replica_takes() {
        let size = |cols, rows| wire::Size {
            cols,
            rows,
            cell_width: 0,
            cell_height: 0,
        };
        let mut engine = Engine::new(size(40, 8));
        let mut replica = super::super::replica::Replica::new(super::super::snap::START, 5000);
        assert!(replica.apply(engine.frame(true)));
        for _ in 0..20 {
            engine.write_line("scrolling");
        }
        assert!(replica.apply(engine.frame(false)));
        engine.input(&WireInput::Resize(size(30, 12)));
        assert!(replica.apply(engine.frame(false)), "the resize baseline");
        // a full scrollback and a screen that shrinks: the history stays in bounds
        for _ in 0..12 {
            for _ in 0..500 {
                engine.write_line("history");
            }
            assert!(replica.apply(engine.frame(false)));
        }
        engine.input(&WireInput::Resize(size(30, 5)));
        assert!(
            replica.apply(engine.frame(false)),
            "a full history, a smaller screen"
        );
        engine.input(&WireInput::Resize(size(60, 5)));
        assert!(replica.apply(engine.frame(false)), "and again");
        engine.write_line("after");
        assert!(replica.apply(engine.frame(false)));
    }

    #[test]
    fn a_baseline_and_a_delta_apply_to_a_replica() {
        let mut engine = Engine::new(wire::Size {
            cols: 40,
            rows: 8,
            cell_width: 0,
            cell_height: 0,
        });
        let mut replica = super::super::replica::Replica::new(super::super::snap::START, 5000);
        assert!(replica.apply(engine.frame(true)));
        for c in "echo hi".chars() {
            engine.input(&WireInput::Text(c.to_string()));
        }
        engine.input(&WireInput::Key(wire::Key {
            name: "enter".into(),
            text: String::new(),
            modifiers: 0,
        }));
        assert!(replica.apply(engine.frame(false)));
        // enough output to scroll
        for _ in 0..20 {
            engine.write_line("scrolling");
        }
        assert!(replica.apply(engine.frame(false)));
        let mut snap = super::super::snap::TerminalSnap::connecting(
            "t".into(),
            "d".into(),
            "t".into(),
            super::super::snap::START,
        );
        replica.fill(&mut snap);
        assert!(snap.history_len() > 10);
        assert_eq!(snap.live().len(), 8);
    }

    #[test]
    fn a_same_epoch_baseline_restarts_the_history_origin() {
        use crate::terminal::replica::Replica;
        use crate::terminal::snap::{BLOCK, START, TerminalSnap};

        let mut engine = Engine::new(START.wire());
        engine.scrollback = BLOCK;
        let mut replica = Replica::new(START, BLOCK);
        while engine.history.len() < BLOCK {
            engine.write_line("fill");
        }
        assert!(replica.apply(engine.frame(false)));
        for _ in 0..BLOCK - 1 {
            engine.write_line("scroll");
        }
        assert!(replica.apply(engine.frame(false)));
        let mut before = TerminalSnap::connecting("t".into(), "d".into(), "t".into(), START);
        replica.fill(&mut before);
        let (generation, dropped) = before.history_origin();
        assert_eq!(dropped, (BLOCK - 1) as u64);

        engine.write_line("cross block");
        assert!(replica.apply(engine.frame(false)));
        let mut current = before.clone();
        replica.fill(&mut current);
        assert_eq!(current.history_origin(), (generation, BLOCK as u64));
        assert!(Arc::ptr_eq(
            current.line(0).unwrap(),
            before.line(1).unwrap()
        ));
        assert!(Arc::ptr_eq(
            current.line(BLOCK - 1).unwrap(),
            before.live().first().unwrap()
        ));

        let baseline = engine.frame(true);
        assert_eq!(baseline.base, 0);
        assert_eq!(baseline.epoch, current.epoch);
        assert!(replica.apply(baseline));
        let first = current.line(0).unwrap().id;
        replica.fill(&mut current);
        assert_eq!(current.history_origin(), (generation + 1, 0));
        assert_eq!(current.line(0).unwrap().id, first);
        assert_eq!(before.history_origin(), (generation, dropped));
    }
}
