//! Terminals: the data plane of the terminal tab.
//!
//! A terminal is a process on the server that owns a session, with a
//! screen the server keeps. The viewer asks for a shell, attaches to its
//! stream, shows a replica, and sends key names, text, pastes and sizes;
//! it never sends bytes, and it never opens a connection of its own to a
//! machine (the source reaches the session's server). See
//! docs/ev-view/terminal.md for the product.
//!
//! Like a follow, a terminal is one runtime task and one published slot.
//! [`Hub::open_terminal`] starts a shell and [`Hub::attach_terminal`]
//! restores one by its id, never starting a replacement; both return a
//! [`TerminalHandle`] at once. The handle's methods never block: they
//! queue commands in order; sizes use a separate latest-value slot.
//! The output slot holds a [`TerminalSnap`], at
//! most one per display refresh however fast the shell prints, with
//! every unchanged line shared by `Arc` (see `snap`).
//!
//! Limits: the replica keeps the server's 5,000 rows of scrollback;
//! reconnecting after a drop is the reader's act (`reconnect`), as the
//! product has it; a paste or a text input is at most 64 KiB.

mod handle;
pub(crate) mod replica;
pub mod snap;
pub mod source;
pub mod synthetic;
mod task;

mod client;

pub use client::ClientTerminals;
pub use handle::{InputRefused, KeyName, Mods, TerminalHandle, TerminalOptions};
pub use snap::{
    Colors, Cursor, CursorShape, Glyph, Line, Run, SCROLLBACK, START, Size, Status, TerminalSnap,
    flag,
};
pub use source::{
    Appearance, Attachment, Info, InputSink, TerminalError, TerminalSource, WireInput,
};
pub use synthetic::SyntheticTerminals;
pub use task::NOT_READY;

use std::sync::Arc;

use tokio::sync::{mpsc, watch};

use crate::directory::SessionKey;
use crate::hub::Hub;
use crate::slot::Slot;

/// Keys and texts waiting for the task: a stuck uplink fills it and the
/// next input is refused, never blocked on.
pub(crate) const QUEUE: usize = 1024;

impl Hub {
    /// Takes the source terminals are started, attached and closed
    /// through. A hub has one; the first call wins. Without one, a
    /// terminal opens as `Lost`.
    pub fn set_terminal_source(&self, source: Arc<dyn TerminalSource>) {
        let _ = self.terminal_slot().set(source);
    }

    /// Starts a shell for `session` on the server that owns it, in the
    /// session's directory, and returns at once: the handle's slot holds
    /// a `Connecting` snapshot until the server answers. The terminal's
    /// id is chosen here ([`TerminalHandle::id`]) and is what a restore
    /// attaches to.
    pub fn open_terminal(&self, session: &SessionKey, options: TerminalOptions) -> TerminalHandle {
        let id: Arc<str> = ev_client::new_input_id().into();
        self.spawn_terminal(session, id, true, options)
    }

    /// Attaches to terminal `id`, which a viewer opened earlier, and
    /// returns at once. It only looks: when the server no longer has the
    /// terminal the snapshot is `Lost` with the server's words, and
    /// nothing is started in its place.
    pub fn attach_terminal(
        &self,
        session: &SessionKey,
        id: &str,
        options: TerminalOptions,
    ) -> TerminalHandle {
        self.spawn_terminal(session, id.into(), false, options)
    }

    fn spawn_terminal(
        &self,
        session: &SessionKey,
        id: Arc<str>,
        create: bool,
        options: TerminalOptions,
    ) -> TerminalHandle {
        let runtime = self.terminal_runtime();
        let size = options.size.clamped();
        let slot = Slot::new(
            Arc::new(TerminalSnap::connecting(
                Arc::clone(&id),
                task::detail(&session.machine, None).into(),
                "terminal".into(),
                size,
            )),
            &runtime.wakes,
        );
        let (commands, receiver) = mpsc::channel(QUEUE);
        let (sizes, latest_size) = watch::channel(size);
        let cancel = runtime.cancel.child_token();
        self.spawn_task(task::run(task::Params {
            source: runtime.source,
            session: session.clone(),
            id: Arc::clone(&id),
            create,
            size,
            dark: options.dark,
            scrollback: options.scrollback,
            slot: slot.clone(),
            commands: receiver,
            sizes: latest_size,
            cancel: cancel.clone(),
            interval: runtime.interval,
        }));
        TerminalHandle::new(id, session.clone(), slot, commands, sizes, cancel)
    }
}
