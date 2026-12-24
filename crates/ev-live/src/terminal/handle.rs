//! The UI's handle on one terminal.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::{mpsc, watch};
use tokio_util::sync::{CancellationToken, DropGuard};

use super::snap::{SCROLLBACK, START, Size, TerminalSnap};
use super::task::Command;
use crate::directory::SessionKey;
use crate::slot::Slot;

/// What to start a terminal with.
#[derive(Clone, Copy, Debug)]
pub struct TerminalOptions {
    /// The size before the tab measures itself; 80 x 24 by default.
    pub size: Size,
    /// The viewer's appearance, which the server's default colors follow.
    pub dark: bool,
    /// Rows of scrollback the replica keeps, at most the server's 5,000.
    pub scrollback: usize,
}

impl Default for TerminalOptions {
    fn default() -> Self {
        Self {
            size: START,
            dark: true,
            scrollback: SCROLLBACK,
        }
    }
}

/// Modifier bits as the server reads them (xterm: shift 1, alt 2,
/// control 4). Alt is how Option acts as Meta.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods(pub u8);

impl Mods {
    pub const NONE: Mods = Mods(0);
    pub const SHIFT: Mods = Mods(1);
    pub const ALT: Mods = Mods(2);
    pub const CONTROL: Mods = Mods(4);

    pub const fn contains(self, other: Mods) -> bool {
        self.0 & other.0 == other.0
    }
}

impl std::ops::BitOr for Mods {
    type Output = Mods;

    fn bitor(self, other: Mods) -> Mods {
        Mods(self.0 | other.0)
    }
}

/// A key by name, as the server encodes it for the mode the running
/// program chose: `enter`, `tab`, `backspace`, `escape`, `space`,
/// `up`, `down`, `left`, `right`, `home`, `end`, `pageup`, `pagedown`,
/// `delete`, `insert`, `f1` to `f12`, `keypad0` to `keypad9`, or one
/// character for a text key (its lowercase base character).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyName {
    pub name: String,
    /// The character the press types with the modifiers applied (`A` for
    /// shift-a); empty for a key that types nothing.
    pub text: String,
}

impl KeyName {
    pub fn named(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            text: String::new(),
        }
    }

    pub fn typed(name: &str, text: &str) -> Self {
        Self {
            name: name.to_owned(),
            text: text.to_owned(),
        }
    }
}

/// Why an input was not queued. Nothing of it was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputRefused {
    /// The task is over: the terminal was closed or the hub stopped.
    Ended,
    /// The queue to the task is full.
    Full,
    /// A paste or text over 64 KiB, or a key name over 64 bytes.
    TooLarge,
}

impl std::fmt::Display for InputRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Ended => "terminal ended; input was not sent",
            Self::Full => "terminal input queue is full; input was not sent",
            Self::TooLarge => "input is too large; it was not sent",
        })
    }
}

impl std::error::Error for InputRefused {}

/// The UI's side of one terminal. Every method returns at once and
/// takes the UI thread no time that grows with the terminal.
///
/// Dropping the handle detaches: the task ends and the shell keeps
/// running on the server. Only [`TerminalHandle::close`] ends it.
pub struct TerminalHandle {
    id: Arc<str>,
    session: SessionKey,
    slot: Slot<TerminalSnap>,
    commands: mpsc::Sender<Command>,
    sizes: watch::Sender<Option<Size>>,
    closes: AtomicU64,
    _stop: DropGuard,
}

impl TerminalHandle {
    pub(crate) fn new(
        id: Arc<str>,
        session: SessionKey,
        slot: Slot<TerminalSnap>,
        commands: mpsc::Sender<Command>,
        sizes: watch::Sender<Option<Size>>,
        cancel: CancellationToken,
    ) -> Self {
        Self {
            id,
            session,
            slot,
            commands,
            sizes,
            closes: AtomicU64::new(0),
            _stop: cancel.drop_guard(),
        }
    }

    /// The terminal's id on its server: what the workbench saves and a
    /// restore attaches to.
    pub fn id(&self) -> &Arc<str> {
        &self.id
    }

    /// The session the terminal belongs to.
    pub fn session(&self) -> &SessionKey {
        &self.session
    }

    /// The slot of snapshots, published at most once per refresh.
    pub fn slot(&self) -> &Slot<TerminalSnap> {
        &self.slot
    }

    fn queue(&self, command: Command) -> Result<(), InputRefused> {
        self.commands.try_send(command).map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => InputRefused::Full,
            mpsc::error::TrySendError::Closed(_) => InputRefused::Ended,
        })
    }

    /// Sends a key by name. The server encodes it for the mode the
    /// program chose (application cursor keys, for instance). Input that
    /// has nowhere to go (the terminal is not attached) shows in the
    /// snapshot's `input_error`.
    pub fn key(&self, key: KeyName, modifiers: Mods) -> Result<(), InputRefused> {
        if key.name.len() > 64 || key.text.len() > 64 {
            return Err(InputRefused::TooLarge);
        }
        self.queue(Command::Key {
            name: key.name,
            text: key.text,
            modifiers: modifiers.0 & 7,
        })
    }

    /// Sends text typed or committed by an input method, up to 64 KiB.
    pub fn text(&self, text: &str) -> Result<(), InputRefused> {
        if text.len() > ev_protocol::terminal::MAX_INPUT {
            return Err(InputRefused::TooLarge);
        }
        self.queue(Command::Text(text.to_owned()))
    }

    /// Pastes `text`, up to 64 KiB. The server wraps it in bracketed
    /// paste markers when the program asked, and removes escape
    /// characters first.
    pub fn paste(&self, text: &str) -> Result<(), InputRefused> {
        if text.len() > ev_protocol::terminal::MAX_INPUT {
            return Err(InputRefused::TooLarge);
        }
        self.queue(Command::Paste(text.to_owned()))
    }

    /// Offers the latest grid and cell size independently of the command
    /// queue. A newer size replaces any pending size; only an ended task
    /// can refuse it.
    pub fn resize(&self, size: Size) -> Result<(), InputRefused> {
        self.sizes.send(Some(size)).map_err(|_| InputRefused::Ended)
    }

    /// The viewer's appearance changed; the server's colors follow.
    pub fn set_dark(&self, dark: bool) -> Result<(), InputRefused> {
        self.queue(Command::Dark(dark))
    }

    /// Attaches again after the connection dropped (`Status::Lost`).
    pub fn reconnect(&self) -> Result<(), InputRefused> {
        self.queue(Command::Reconnect)
    }

    /// Closes the terminal. The snapshot reads `Closed` at once and the
    /// shell ends in the background; one transient failure is sent
    /// again. If it still fails the status is `CloseUncertain` and the
    /// terminal stays attached, with its id known: call `close` again to
    /// retry the same terminal.
    pub fn close(&self) -> Result<(), InputRefused> {
        self.queue(Command::Close)?;
        self.closes.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Whether the task is over: nothing queued will be taken, so a close
    /// that was queued and not counted by `close_acks` never will be.
    pub fn is_over(&self) -> bool {
        self.commands.is_closed()
    }

    /// How many times [`TerminalHandle::close`] was queued. A close is
    /// settled when a snapshot has `close_acks` at least this and
    /// `closing` false.
    pub fn closes_asked(&self) -> u64 {
        self.closes.load(Ordering::Relaxed)
    }
}
