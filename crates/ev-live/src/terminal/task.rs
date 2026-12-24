//! The task of one terminal: start or find it, attach, keep the replica,
//! publish at most once per refresh, send input in order, close.
//!
//! One async task per terminal and no thread. Commands keep their order
//! in a bounded queue; size changes use a separate latest-value slot.
//! Everything the task shows leaves through one slot.
//!
//! The states of a terminal, as the product words them:
//!
//! ```text
//! Connecting -> Live -> Lost(reason) -> (Reconnect) -> Connecting
//!                 |-> Exited            (shell died on a signal; screen stays)
//!                 |-> Closed            (shell exited with a status, or close())
//!                                |-> CloseUncertain(reason) -> (close()) -> Closed
//! ```
//!
//! Closing shows `Closed` at once and ends the shell in the background;
//! one transient failure is sent again. A close that still fails is
//! `CloseUncertain`: the connection stays, the id stays known, and
//! `close()` again retries the same terminal. The task ends when its
//! handle is dropped (a detach: nothing is ended on the server), when the
//! hub shuts down, and when a close succeeds.

use std::sync::Arc;
use std::time::Duration;

use ev_protocol::terminal as wire;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::replica::Replica;
use super::snap::{Size, Status, TerminalSnap};
use super::source::{Attachment, Frame, InputSink, TerminalError, TerminalSource, WireInput};
use crate::directory::SessionKey;
use crate::pace::Pace;
use crate::slot::Slot;
use crate::source::BoxFuture;

/// What the status line says when input has nowhere to go.
pub const NOT_READY: &str =
    "Terminal not ready or disconnected; input was not sent. Wait for attachment or reconnect.";

/// What the handle asks of the task.
pub(crate) enum Command {
    Key {
        name: String,
        text: String,
        modifiers: u8,
    },
    Text(String),
    Paste(String),
    Dark(bool),
    Reconnect,
    Close,
}

pub(crate) struct Params {
    pub source: Option<Arc<dyn TerminalSource>>,
    pub session: SessionKey,
    pub id: Arc<str>,
    /// Start the terminal first; false for a restore, which only looks.
    pub create: bool,
    pub size: Size,
    pub dark: bool,
    pub scrollback: usize,
    pub slot: Slot<TerminalSnap>,
    pub commands: mpsc::Receiver<Command>,
    pub sizes: watch::Receiver<Size>,
    pub cancel: CancellationToken,
    pub interval: Duration,
}

/// The status line before and after the server answers.
pub(crate) fn detail(machine: &str, cwd: Option<&str>) -> String {
    match cwd {
        Some(cwd) if !cwd.is_empty() => format!("{machine} · {cwd}"),
        _ => format!("{machine} · connecting"),
    }
}

/// The tab's title when the program set none: the start directory's name.
pub(crate) fn directory_title(cwd: &str) -> String {
    cwd.trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or("terminal")
        .to_owned()
}

enum Flow {
    /// The task is over.
    End,
    /// Attached; the live loop runs.
    Attached(Attachment),
    /// Not attached, and nothing to do until the reader acts.
    Idle,
}

// independent facts of one task, not a state machine
#[allow(clippy::struct_excessive_bools)]
struct Task {
    source: Option<Arc<dyn TerminalSource>>,
    session: SessionKey,
    id: Arc<str>,
    create: bool,
    dark: bool,
    slot: Slot<TerminalSnap>,
    commands: mpsc::Receiver<Command>,
    sizes: watch::Receiver<Size>,
    cancel: CancellationToken,
    interval: Duration,
    pace: Pace,
    dirty: bool,
    replica: Replica,
    status: Status,
    /// The server has the terminal: it started it or answered for it.
    known: bool,
    cwd: Option<String>,
    program_title: Arc<str>,
    title: Arc<str>,
    detail: Arc<str>,
    input_error: Option<Arc<str>>,
    internal_error: Option<Arc<str>>,
    /// The size the view wants, and the one the server was last told.
    wanted: Size,
    told: Option<Size>,
    /// The view measured itself; until then `wanted` is a stand-in.
    measured: bool,
    input: Option<Arc<dyn InputSink>>,
    close: Option<BoxFuture<'static, Result<(), TerminalError>>>,
    /// The close is the release of a shell that already exited, so its
    /// failure is nobody's news.
    quiet: bool,
    /// The `Close` commands taken so far.
    close_acks: u64,
    since_yield: u32,
}

/// Runs the terminal until it ends.
pub(crate) async fn run(p: Params) {
    Task::new(p).main().await;
}

impl Task {
    fn new(p: Params) -> Self {
        let detail = detail(&p.session.machine, None).into();
        Self {
            source: p.source,
            session: p.session,
            id: p.id,
            create: p.create,
            dark: p.dark,
            slot: p.slot,
            commands: p.commands,
            sizes: p.sizes,
            cancel: p.cancel,
            interval: p.interval,
            pace: Pace::new(),
            dirty: false,
            replica: Replica::new(p.size, p.scrollback),
            status: Status::Connecting,
            known: false,
            cwd: None,
            program_title: "".into(),
            title: "terminal".into(),
            detail,
            input_error: None,
            internal_error: None,
            wanted: p.size,
            told: None,
            measured: false,
            input: None,
            close: None,
            quiet: false,
            close_acks: 0,
            since_yield: 0,
        }
    }

    async fn main(&mut self) {
        loop {
            let flow = self.connect().await;
            let attachment = match flow {
                Flow::End => return,
                Flow::Idle => None,
                Flow::Attached(attachment) => Some(attachment),
            };
            if let Some(attachment) = attachment
                && matches!(self.live(attachment).await, Flow::End)
            {
                return;
            }
            self.input = None;
            // not attached: wait for the reader, or for a close to settle
            if !self.idle().await {
                return;
            }
        }
    }

    // -- publishing -------------------------------------------------------

    fn snapshot(&self) -> TerminalSnap {
        let mut snap = TerminalSnap::connecting(
            Arc::clone(&self.id),
            Arc::clone(&self.detail),
            Arc::clone(&self.title),
            self.wanted,
        );
        snap.status = self.status.clone();
        snap.input_error.clone_from(&self.input_error);
        snap.internal_error.clone_from(&self.internal_error);
        if let Status::Lost(reason) = &self.status {
            // as the old viewer: a failed terminal names its tab by the
            // failure; and a terminal whose directory is not known is not
            // "connecting" when it is lost
            snap.title = Arc::clone(reason);
            if self.cwd.is_none() {
                snap.detail = Arc::clone(&self.session.machine);
            }
        }
        snap.closing = self.close.is_some();
        snap.close_acks = self.close_acks;
        self.replica.fill(&mut snap);
        snap.published = std::time::Instant::now();
        snap
    }

    fn flush(&mut self) {
        let snap = self.snapshot();
        self.slot.publish(Arc::new(snap));
        self.pace.published(Instant::now());
        self.dirty = false;
    }

    /// Something changed. Publishes now when the pace allows (or `urgent`),
    /// else a timer does, so the newest state is never held back longer
    /// than one refresh.
    fn touch(&mut self, urgent: bool) {
        self.dirty = true;
        if self.pace.changed(Instant::now(), self.interval, urgent) {
            self.flush();
        }
    }

    fn set_status(&mut self, status: Status) {
        if self.status != status {
            self.status = status;
            self.touch(true);
        }
    }

    fn set_lost(&mut self, reason: &str) {
        // a tab that is being closed does not come back as an error
        if matches!(
            self.status,
            Status::Closed | Status::CloseUncertain(_) | Status::Exited
        ) {
            return;
        }
        self.set_status(Status::Lost(reason.into()));
    }

    fn set_known(&mut self, cwd: &str) {
        self.known = true;
        self.cwd = Some(cwd.to_owned());
        self.detail = detail(&self.session.machine, Some(cwd)).into();
        self.retitle();
        self.touch(true);
    }

    fn retitle(&mut self) {
        self.title = if self.program_title.is_empty() {
            // the program is not known: "terminal", then the directory
            let dir = directory_title(self.cwd.as_deref().unwrap_or(""));
            if dir == "terminal" {
                dir.into()
            } else {
                format!("terminal \u{2014} {dir}").into()
            }
        } else {
            Arc::clone(&self.program_title)
        };
    }

    // -- commands ---------------------------------------------------------

    fn send(&self, input: WireInput) -> Result<(), String> {
        match (&self.input, &self.status) {
            (Some(sink), Status::Live | Status::CloseUncertain(_) | Status::Closed) => {
                sink.send(input)
            }
            _ => Err(NOT_READY.to_owned()),
        }
    }

    fn user_input(&mut self, input: WireInput) {
        match self.send(input) {
            Ok(()) => {
                if self.input_error.take().is_some() {
                    self.touch(true);
                }
            }
            Err(error) => {
                self.input_error = Some(error.into());
                self.touch(true);
            }
        }
    }

    fn sync_size(&mut self) {
        if self.input.is_none() || !self.status.is_live() || self.told == Some(self.wanted) {
            return;
        }
        match self.send(WireInput::Resize(self.wanted.wire())) {
            Ok(()) => {
                self.told = Some(self.wanted);
                if self.internal_error.take().is_some() {
                    self.touch(true);
                }
            }
            Err(error) => {
                self.internal_error =
                    Some(format!("Terminal size/synchronization update failed: {error}").into());
                self.touch(true);
            }
        }
    }

    /// Handles one command; true when it asks to connect again.
    fn command(&mut self, command: Command) -> bool {
        match command {
            Command::Key {
                name,
                text,
                modifiers,
            } => self.user_input(WireInput::Key(wire::Key {
                name,
                text,
                modifiers,
            })),
            Command::Text(text) => self.user_input(WireInput::Text(text)),
            Command::Paste(text) => self.user_input(WireInput::Paste(text)),
            Command::Dark(dark) => {
                if self.dark != dark {
                    self.dark = dark;
                    if self.status.is_live() && self.input.is_some() {
                        let appearance = appearance(dark);
                        if let Err(error) = self.send(WireInput::Appearance(appearance)) {
                            self.internal_error =
                                Some(format!("Terminal color update failed: {error}").into());
                            self.touch(true);
                        }
                    }
                }
            }
            Command::Reconnect => {
                if matches!(self.status, Status::Lost(_)) {
                    return true;
                }
            }
            Command::Close => {
                self.close_acks += 1;
                if self.close.is_some() {
                    // one is in flight: this call joins it, and is counted
                    self.touch(true);
                }
                self.begin_close(false);
            }
        }
        false
    }

    // -- closing ----------------------------------------------------------

    fn begin_close(&mut self, quiet: bool) {
        if self.close.is_some() {
            return;
        }
        self.quiet = quiet;
        self.input_error = None;
        // the close is in flight before the status is published, so the
        // snapshot that says `Closed` also says `closing`
        let Some(source) = self.source.clone() else {
            self.close = Some(Box::pin(async { Ok(()) }));
            self.set_status(Status::Closed);
            return;
        };
        let (session, id) = (self.session.clone(), Arc::clone(&self.id));
        self.close = Some(Box::pin(async move {
            // deleting is idempotent: one transient failure is sent again
            match source.close(&session, &id).await {
                Err(error) if error.is_transient() => source.close(&session, &id).await,
                other => other,
            }
        }));
        self.set_status(Status::Closed);
    }

    /// Takes the answer of the close; true when the task is over.
    fn closed(&mut self, result: Result<(), TerminalError>) -> bool {
        self.close = None;
        match result {
            Ok(()) => {
                self.status = Status::Closed;
                self.flush();
                true
            }
            Err(_) if self.quiet => {
                self.flush();
                true
            }
            Err(error) => {
                self.set_status(Status::CloseUncertain(Arc::clone(error.message())));
                false
            }
        }
    }

    // -- establishing -----------------------------------------------------

    /// Awaits `future` while keeping the task's other duties: commands are
    /// taken (a close waits for the answer, so a shell that is being
    /// started is not missed), a cancel ends it. `None` means the task is
    /// over.
    async fn wait<T>(&mut self, mut future: BoxFuture<'static, T>) -> Option<T> {
        loop {
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => return None,
                done = &mut future => return Some(done),
                command = self.commands.recv() => match command {
                    None => return None,
                    Some(command) => { self.command(command); }
                },
                result = poll_close(&mut self.close) => {
                    if self.closed(result) { return None; }
                }
                () = self.pace.fired() => { if self.dirty { self.flush(); } }
            }
        }
    }

    /// Takes the latest size the view asked for.
    fn take_size(&mut self) {
        self.measured |= self.sizes.has_changed().unwrap_or(false);
        self.wanted = self.sizes.borrow_and_update().clamped();
    }

    async fn connect(&mut self) -> Flow {
        self.take_size();
        self.set_status_connecting();
        let Some(source) = self.source.clone() else {
            self.set_lost("no terminal source");
            return Flow::Idle;
        };
        let (session, id) = (self.session.clone(), Arc::clone(&self.id));
        let started_with = self.wanted;
        let started_here = self.create && !self.known;
        let first: BoxFuture<'static, Result<super::source::Info, TerminalError>> =
            if self.create && !self.known {
                source.start(&session, &id, self.wanted.wire(), appearance(self.dark))
            } else {
                source.info(&session, &id)
            };
        let Some(info) = self.wait(first).await else {
            return Flow::End;
        };
        match info {
            Ok(info) => {
                // the server started the shell at the size it was asked for
                self.set_known(&info.cwd);
            }
            Err(error) => {
                self.set_lost(error.message());
                return Flow::Idle;
            }
        }
        if self.close.is_some() {
            // closed while connecting: no attachment is worth making
            return Flow::Idle;
        }
        let attach = source.attach(&session, &id, appearance(self.dark));
        let Some(attached) = self.wait(attach).await else {
            return Flow::End;
        };
        match attached {
            Ok(attachment) => {
                // each attachment is told the size, but for a shell started
                // just now at that size, and a view that is not on screen
                // yet: its shell keeps the size it runs at
                self.told = (started_here || !self.measured).then_some(started_with);
                Flow::Attached(attachment)
            }
            Err(error) => {
                self.set_lost(error.message());
                Flow::Idle
            }
        }
    }

    fn set_status_connecting(&mut self) {
        if matches!(self.status, Status::Lost(_)) {
            self.status = Status::Connecting;
            self.touch(true);
        }
    }

    // -- attached ---------------------------------------------------------

    async fn live(&mut self, attachment: Attachment) -> Flow {
        let Attachment {
            input,
            frames,
            guard: _guard,
        } = attachment;
        self.input = Some(input);
        // a close started while attaching keeps its status; the screen
        // still follows so a restored tab shows it
        let mut resized = false;
        loop {
            // let other ready work go first after each resize, without
            // waiting for it if the size is the only thing changing
            let give_turn = std::mem::take(&mut resized);
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => return Flow::End,
                changed = self.sizes.changed(), if !give_turn => {
                    if changed.is_err() { return Flow::End; }
                    self.measured = true;
                    self.wanted = self.sizes.borrow_and_update().clamped();
                    self.sync_size();
                    resized = true;
                }
                command = self.commands.recv() => match command {
                    None => return Flow::End,
                    Some(command) => { self.command(command); }
                },
                result = poll_close(&mut self.close) => {
                    if self.closed(result) { return Flow::End; }
                }
                frame = frames.recv() => match frame {
                    Ok(Ok(Frame::State(state))) => {
                        self.state(state);
                        self.since_yield += 1;
                        if self.since_yield >= 4 {
                            self.since_yield = 0;
                            // an always-ready channel must not hold a worker
                            tokio::task::yield_now().await;
                        }
                    }
                    Ok(Ok(Frame::Exit { code })) => {
                        if self.exited(code) {
                            return Flow::Idle;
                        }
                    }
                    Ok(Ok(Frame::Error(error)) | Err(error)) => {
                        self.set_lost(&error);
                        return Flow::Idle;
                    }
                    Err(_) => {
                        self.set_lost(
                            "terminal detached or controller replaced; pending input is uncertain and was not replayed",
                        );
                        return Flow::Idle;
                    }
                },
                () = self.pace.fired() => { if self.dirty { self.flush(); } }
                () = std::future::ready(()), if give_turn => {}
            }
        }
    }

    fn state(&mut self, state: wire::State) {
        let title = state.title.clone();
        if !self.replica.apply(state) {
            // the replica kept what it had: ask for a baseline
            if let Err(error) = self.send_internal(WireInput::Resync) {
                self.internal_error =
                    Some(format!("Terminal size/synchronization update failed: {error}").into());
                self.touch(true);
            }
            return;
        }
        if &*self.program_title != title.as_str() {
            self.program_title = title.into();
            self.retitle();
        }
        let first = matches!(self.status, Status::Connecting);
        if first {
            self.status = Status::Live;
        }
        // the state brings the size the server holds; the view's size wins
        self.sync_size();
        // a terminal being closed is gone from the window: what it prints
        // meanwhile is not published, or a closed `yes` would drive frames
        // until the server answers. The snapshot after the answer has it.
        if self.close.is_none() {
            self.touch(first);
        }
    }

    fn send_internal(&self, input: WireInput) -> Result<(), String> {
        match &self.input {
            Some(sink) => sink.send(input),
            None => Err(NOT_READY.to_owned()),
        }
    }

    /// The shell ended. A status closes the tab and releases the server's
    /// record in the background; a signal keeps the screen. True when the
    /// task goes idle.
    fn exited(&mut self, code: Option<i32>) -> bool {
        if code.is_some() {
            self.begin_close(true);
            // the quiet close ends the task when it answers
            false
        } else {
            self.set_status(Status::Exited);
            true
        }
    }

    // -- not attached -----------------------------------------------------

    /// Waits for the reader. True to connect again, false when the task
    /// is over.
    async fn idle(&mut self) -> bool {
        loop {
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => return false,
                command = self.commands.recv() => match command {
                    None => return false,
                    Some(command) => {
                        if self.command(command) {
                            return true;
                        }
                    }
                },
                result = poll_close(&mut self.close) => {
                    if self.closed(result) { return false; }
                }
                () = self.pace.fired() => { if self.dirty { self.flush(); } }
            }
        }
    }
}

/// Resolves with the answer of a close in flight; never when none is.
async fn poll_close(
    close: &mut Option<BoxFuture<'static, Result<(), TerminalError>>>,
) -> Result<(), TerminalError> {
    match close {
        Some(future) => future.await,
        None => std::future::pending().await,
    }
}

pub(crate) fn appearance(dark: bool) -> wire::Appearance {
    if dark {
        wire::Appearance::Dark
    } else {
        wire::Appearance::Light
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use crate::slot::Wakes;

    const FINAL_COLS: u16 = 108;

    struct ResizeStorm {
        sizes: watch::Sender<Size>,
        slot: Slot<TerminalSnap>,
        cancel: CancellationToken,
        key_sent: AtomicBool,
    }

    impl InputSink for ResizeStorm {
        fn send(&self, input: WireInput) -> Result<(), String> {
            match input {
                WireInput::Key(_) => self.key_sent.store(true, Ordering::Relaxed),
                WireInput::Resize(size) if size.cols == FINAL_COLS => {
                    assert_eq!(
                        (
                            self.key_sent.load(Ordering::Relaxed),
                            &*self.slot.load().title
                        ),
                        (true, "shell output"),
                        "the key and output must progress before the resize storm ends"
                    );
                    self.cancel.cancel();
                }
                WireInput::Resize(size) => {
                    self.sizes.send(Size::new(size.cols + 1, 1)).unwrap();
                }
                _ => {}
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_resize_storm_does_not_starve_keyboard_or_shell_output() {
        let size = Size::new(80, 1);
        let slot = Slot::new(
            Arc::new(TerminalSnap::connecting(
                "id".into(),
                "".into(),
                "terminal".into(),
                size,
            )),
            &Wakes::new(|| {}),
        );
        let cancel = CancellationToken::new();
        let (commands, receiver) = mpsc::channel(1);
        let (sizes, latest_size) = watch::channel(size);
        let mut task = Task::new(Params {
            source: None,
            session: SessionKey::new("host", "session"),
            id: "id".into(),
            create: false,
            size,
            dark: false,
            scrollback: 1,
            slot: slot.clone(),
            commands: receiver,
            sizes: latest_size,
            cancel: cancel.clone(),
            interval: Duration::ZERO,
        });
        task.status = Status::Live;
        let (output, frames) = async_channel::bounded(1);
        output
            .try_send(Ok(Frame::State(wire::State {
                attachment: 1,
                epoch: 1,
                revision: 1,
                base: 0,
                size: size.wire(),
                history_drop: 0,
                history_add: vec![],
                live: vec![1],
                rows: vec![wire::Row {
                    id: 1,
                    width: size.cols,
                    ..wire::Row::default()
                }],
                cursor: wire::Cursor {
                    row: 0,
                    col: 0,
                    shape: 0,
                },
                title: "shell output".into(),
                reverse: false,
                colors: vec![0; 259],
            })))
            .unwrap();
        commands
            .try_send(Command::Key {
                name: "x".into(),
                text: "x".into(),
                modifiers: 0,
            })
            .ok()
            .unwrap();
        sizes.send(Size::new(100, 1)).unwrap();
        let attachment = Attachment {
            input: Arc::new(ResizeStorm {
                sizes,
                slot,
                cancel: cancel.clone(),
                key_sent: AtomicBool::new(false),
            }),
            frames,
            guard: Box::new(()),
        };
        tokio::time::timeout(Duration::from_secs(2), task.live(attachment))
            .await
            .unwrap();
        assert!(cancel.is_cancelled(), "the final size reached the sink");
    }
}
