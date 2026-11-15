//! Where terminals come from: the trait the hub starts, attaches to and
//! closes terminals through.
//!
//! A terminal is a process on a server. The server keeps its screen and
//! sends states; the viewer sends key names, text, pastes and sizes. The
//! trait is separate from [`Source`](crate::Source) so a source of
//! sessions need not know terminals, and the hub takes one with
//! [`Hub::set_terminal_source`](crate::Hub::set_terminal_source).
//!
//! Contract: every future runs on the hub's runtime and blocks no worker
//! (a source that has only blocking calls moves them to the blocking
//! pool). `attach` never starts a terminal. The frames channel is
//! bounded, so a consumer that falls behind slows the source: nothing
//! queues without bound. Dropping an [`Attachment`] detaches and ends
//! nothing on the server.

use std::any::Any;
use std::sync::Arc;

use ev_protocol::terminal as wire;

use crate::directory::SessionKey;
use crate::source::BoxFuture;

pub use wire::{Appearance, Frame, Input as WireInput};

/// A refusal or a failure, in words the status line can show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalError {
    message: Arc<str>,
    transient: bool,
}

impl TerminalError {
    /// A failure that retrying the same request will not fix.
    pub fn new(message: &str) -> Self {
        Self {
            message: message.into(),
            transient: false,
        }
    }

    /// A failure that may be gone when the same request is sent again: a
    /// dropped connection, a proxy's `502`.
    pub fn transient(message: &str) -> Self {
        Self {
            message: message.into(),
            transient: true,
        }
    }

    pub fn message(&self) -> &Arc<str> {
        &self.message
    }

    pub fn is_transient(&self) -> bool {
        self.transient
    }
}

impl std::fmt::Display for TerminalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TerminalError {}

/// What the server knows of a terminal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    /// The directory the shell started in.
    pub cwd: String,
    /// The shell already exited.
    pub exited: bool,
}

impl From<wire::Info> for Info {
    fn from(info: wire::Info) -> Self {
        Self {
            cwd: info.cwd,
            exited: info.exited,
        }
    }
}

/// Takes input without blocking, in order. An error means the input was
/// not sent and will not be.
pub trait InputSink: Send + Sync {
    fn send(&self, input: WireInput) -> Result<(), String>;
}

/// A live attachment: input in, frames out.
pub struct Attachment {
    pub input: Arc<dyn InputSink>,
    /// States, then at most one final `Exit` or `Error`; an `Err` item is
    /// a connection failure. The channel closes when the attachment ends.
    pub frames: async_channel::Receiver<Result<Frame, String>>,
    /// Held for as long as the attachment lives; dropping it detaches.
    pub guard: Box<dyn Any + Send + Sync>,
}

/// A source of terminals.
pub trait TerminalSource: Send + Sync + 'static {
    /// Asks the server that owns `session` to start a shell for it, as
    /// terminal `id`, in the session's directory.
    fn start(
        &self,
        session: &SessionKey,
        id: &str,
        size: wire::Size,
        appearance: Appearance,
    ) -> BoxFuture<'static, Result<Info, TerminalError>>;

    /// What the server knows of terminal `id`; the error says when it is
    /// gone. It never starts anything.
    fn info(
        &self,
        session: &SessionKey,
        id: &str,
    ) -> BoxFuture<'static, Result<Info, TerminalError>>;

    /// Attaches to terminal `id`. It never starts a replacement.
    fn attach(
        &self,
        session: &SessionKey,
        id: &str,
        appearance: Appearance,
    ) -> BoxFuture<'static, Result<Attachment, TerminalError>>;

    /// Ends terminal `id` and its shell. Deleting is idempotent, so the
    /// caller may send it again after a transient failure.
    fn close(
        &self,
        session: &SessionKey,
        id: &str,
    ) -> BoxFuture<'static, Result<(), TerminalError>>;
}
