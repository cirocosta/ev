//! the pty: a login shell, its bytes, and the loop that parses them.
//!
//! alacritty's event loop owns the read side: it parses the shell's output into
//! the shared [`Term`](alacritty_terminal::term::Term) on its own thread and
//! reports what a program asked of the terminal through [`Signal`]. writing
//! input, resizing, and reaping stay here.

use std::{
    borrow::Cow,
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use alacritty_terminal::{
    event::{Event, WindowSize},
    event_loop::{EventLoop, EventLoopSender, Msg},
    tty::{self, Shell},
    vte::ansi::Rgb,
};
use nix::{
    sys::signal::{Signal as Unix, killpg},
    unistd::Pid,
};

use crate::screen::{Screen, Size};

/// what the terminal asks the viewer to do.
#[derive(Clone)]
pub enum Signal {
    /// output arrived: the caller redraws.
    Wakeup,
    Title(String),
    ResetTitle,
    /// bytes a program asked the terminal to send back, such as a cursor
    /// position report; they must reach the pty or the program waits.
    PtyWrite(String),
    /// a color query; the answer is formatted with the viewer's palette.
    ColorRequest(usize, Arc<dyn Fn(Rgb) -> String + Send + Sync>),
    /// the shell exited, with its code when it has one.
    ChildExit(Option<i32>),
    /// a program asked to put text on the clipboard (OSC 52).
    ClipboardStore(String),
}

impl Signal {
    /// whether losing this would leave a program waiting for an answer.
    pub(crate) fn must_arrive(&self) -> bool {
        matches!(
            self,
            Self::PtyWrite(_)
                | Self::ColorRequest(..)
                | Self::ChildExit(_)
                | Self::ClipboardStore(_)
        )
    }
}

impl From<Event> for Signal {
    fn from(event: Event) -> Self {
        match event {
            // the loop reports this right after the child exits, and it is the
            // last chance to stop pressing keys into a pty with no reader.
            Event::Exit => Self::ChildExit(None),
            // nothing here changes what the grid says; a redraw is enough.
            Event::Wakeup
            | Event::MouseCursorDirty
            | Event::CursorBlinkingChange
            | Event::ClipboardLoad(..)
            | Event::Bell
            | Event::TextAreaSizeRequest(_) => Self::Wakeup,
            Event::Title(title) => Self::Title(title),
            Event::ResetTitle => Self::ResetTitle,
            Event::PtyWrite(text) => Self::PtyWrite(text),
            Event::ColorRequest(index, format) => Self::ColorRequest(index, format),
            Event::ChildExit(status) => Self::ChildExit(status.code()),
            Event::ClipboardStore(_, text) => Self::ClipboardStore(text),
        }
    }
}

/// where a terminal starts.
pub struct Launch {
    pub directory: PathBuf,
    pub size: Size,
    /// one cell in pixels, for the size reports programs can ask for.
    pub cell: (u16, u16),
    pub env: Vec<(String, String)>,
}

/// the reader side of a running shell.
pub struct ShellSession {
    sender: EventLoopSender,
    pid: i32,
}

impl ShellSession {
    /// start a login shell on a new pty, with `screen` as its parser state.
    pub fn spawn(launch: Launch, screen: &Screen) -> Result<Self, String> {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_owned());
        let options = tty::Options {
            // a login shell, so the profile a person expects is what runs.
            shell: Some(Shell::new(shell, vec!["-l".to_owned()])),
            working_directory: Some(launch.directory.clone()),
            drain_on_exit: true,
            env: launch.env.into_iter().collect::<HashMap<_, _>>(),
        };
        let window = WindowSize {
            num_lines: u16::try_from(launch.size.rows).unwrap_or(u16::MAX),
            num_cols: u16::try_from(launch.size.cols).unwrap_or(u16::MAX),
            cell_width: launch.cell.0,
            cell_height: launch.cell.1,
        };
        let pty = tty::new(&options, window, next_window_id()).map_err(|error| {
            format!(
                "could not start a shell in {}: {error}",
                launch.directory.display()
            )
        })?;
        let pid = i32::try_from(pty.child().id()).unwrap_or(0);

        // drain what the shell wrote last, so its final word reaches the grid.
        let event_loop = EventLoop::new(screen.handle(), screen.proxy(), pty, true, false)
            .map_err(|error| {
                format!(
                    "could not read from the terminal in {}: {error}",
                    launch.directory.display()
                )
            })?;
        let sender = event_loop.channel();
        // the loop parses on its own thread and ends when the shell exits.
        event_loop.spawn();
        Ok(Self { sender, pid })
    }

    pub fn write(&self, bytes: &[u8]) {
        let _ = self.sender.send(Msg::Input(Cow::Owned(bytes.to_vec())));
    }

    pub fn resize(&self, size: Size, cell: (u16, u16)) {
        let _ = self.sender.send(Msg::Resize(WindowSize {
            num_lines: u16::try_from(size.rows).unwrap_or(u16::MAX),
            num_cols: u16::try_from(size.cols).unwrap_or(u16::MAX),
            cell_width: cell.0,
            cell_height: cell.1,
        }));
    }
}

impl Drop for ShellSession {
    fn drop(&mut self) {
        let _ = self.sender.send(Msg::Shutdown);
        // the shell was made a session leader, so one signal reaches the jobs
        // it started, which is what closing a terminal window does too.
        if self.pid > 0 {
            let group = Pid::from_raw(self.pid);
            let _ = killpg(group, Unix::SIGHUP);
        }
    }
}

fn next_window_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}
