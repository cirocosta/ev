//! The document host: one `ev-edit` editor and what it needs from outside,
//! behind an [`Adapter`] that supplies the document.
//!
//! A file tab hosts the editor of a workspace file; the composer's draft
//! (issue 855) will host the same editor with another adapter. The host
//! never assumes a file: it knows a name (for the language and the title),
//! a load, a save and, for a session's file, a claim of control.
//!
//! ```mermaid
//! sequenceDiagram
//!     participant UI as UI thread (Host)
//!     participant A as Adapter
//!     participant W as worker (data plane)
//!     UI->>A: load(Port{ticket})
//!     A->>W: request
//!     W-->>UI: Poster(ticket, Answer) via the inbox
//!     UI->>UI: Host::answer(ticket, ..): stale tickets are dropped
//! ```
//!
//! # Rules
//!
//! - The host does no I/O: the adapter starts a request and returns, and
//!   the answer comes back as `Poster(ticket, Answer)`, which the
//!   application queues for the UI thread and hands to [`Host::answer`].
//! - An answer is tied to the state that asked: a load answer to the load
//!   ticket, a save or claim answer to the ticket of its request. A
//!   superseded answer (an older load, a reply after the host was
//!   replaced) is dropped and [`Host::answer`] says so.
//! - A failed load or save never clears the buffer. A refused save keeps
//!   the text and the editor's notice says why; a version conflict also
//!   keeps the server's file, which "Reload from disk" then shows without
//!   asking again.
//! - Clean or dirty is `ev-edit`'s decision, not a comparison of texts.
//!   A save request carries the editor's `SaveToken`, which names the
//!   buffer's state and revision at the moment it was sent;
//!   `Editor::save_succeeded` marks that token saved. Edits made while
//!   the save was out change the buffer's revision, so the buffer stays
//!   dirty, while the version the answer brought is the base of the
//!   next save. The host sends the text once and keeps only the token,
//!   the generation and the close flag.
//! - A versioned document (the default) is never saved without a version:
//!   a load or save answer that brings none is not taken.
//! - What the reader may do after a failure (reload, claim control) is
//!   the adapter's: [`Adapter::actions`]. The button labels are
//!   `ev-edit`'s.
//! - Highlighting, decoding and the rope stay in `ev-edit`'s own threads.

use std::sync::Arc;

use ev_edit::buffer::SaveToken;
use ev_edit::editor::{EditEnv, Editor, EditorEvent};
use ev_edit::session::{Operation, Recovery, SaveRequest};
use ev_ui::{Id, Ui};
use tokio_util::sync::{CancellationToken, DropGuard};

/// What a refused save for a stale version tells the reader: the old
/// viewer's advice alone, since the buttons are its two actions
/// ("Reload from disk", "Copy draft").
pub const CONFLICT_NOTICE: &str = "The save conflicted with another change or operation. Your draft is kept. Check the disk version; copy the draft before reloading and reconciling.";

/// A document as the adapter read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loaded {
    /// The text.
    pub text: String,
    /// The token a later save names, so that a change in between is
    /// refused.
    pub version: Option<String>,
    /// The text of the document at its baseline (Git `HEAD`), for the
    /// change marks.
    pub head: Option<String>,
}

/// Why a document is not shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadFailure {
    /// The adapter will not give it as text (binary, too large): not an
    /// error to retry. The words are the reader's.
    Unsupported(String),
    /// The adapter will not give it for another reason (a special file,
    /// a path it does not allow): not an error to retry, and the viewer's
    /// limits on text are not the cause.
    Refused(String),
    /// The request failed; a retry may work.
    Failed(String),
}

/// Why a save did not happen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveFailure {
    /// The document changed under the saved version. Nothing was written.
    /// `now` is what the document holds now, when it could be read.
    Conflict { now: Option<Loaded> },
    /// Another client controls the session.
    Control,
    /// The save may have happened (a cut connection, an answer that is
    /// not the server's); it was not sent again.
    Uncertain(String),
    /// The server says it replaced the file and could not confirm it.
    Unconfirmed(String),
    /// Refused, or not sent, with the server's code if it gave one.
    Refused {
        code: Option<String>,
        message: String,
    },
}

/// What the reader may do after a failure, as the adapter allows it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Actions {
    /// Read the document again, dropping the draft after asking.
    pub reload: bool,
    /// Claim control of what the document belongs to, then save.
    pub claim: bool,
}

impl Default for Actions {
    /// What a file offers: reload, and claim control of its session.
    fn default() -> Self {
        Self {
            reload: true,
            claim: true,
        }
    }
}

/// A baseline request that starts only if its text is installed.
pub type HeadLoad = Box<dyn FnOnce(Port, CancellationToken) + Send>;

/// What an adapter answers.
pub enum Answer {
    /// A load ended.
    Loaded(Result<Loaded, LoadFailure>),
    /// Working text with a separate baseline request.
    Working(Loaded, HeadLoad),
    /// The optional Git baseline for an installed load.
    Head(String),
    /// A save ended: the new version or why not.
    Saved(Result<Option<String>, SaveFailure>),
    /// Control was claimed, or why not.
    Claimed(Result<(), String>),
}

/// Where an adapter's answers go: given the request's ticket and the
/// answer, from any thread. The application's closure queues it for the
/// UI thread together with the identity of the host.
pub type Poster = Arc<dyn Fn(u64, Answer) + Send + Sync>;

/// The way back for one request.
pub struct Port {
    ticket: u64,
    post: Poster,
}

impl Port {
    /// Answers the request, once.
    pub fn send(self, answer: Answer) {
        (self.post)(self.ticket, answer);
    }
}

/// What supplies and takes the document.
pub trait Adapter {
    /// The document's name: a path for a file (it picks the language and
    /// titles the tab).
    fn name(&self) -> &str;

    /// Starts reading the document and returns; the answer is
    /// `port.send(Answer::Loaded(..))`.
    fn load(&mut self, port: Port);

    /// Starts saving `text` if the document still has `version`, and
    /// returns; the answer is `port.send(Answer::Saved(..))`.
    fn save(&mut self, port: Port, text: String, version: Option<String>);

    /// Whether the document has versions. A versioned document is saved
    /// only against the version a read or a save last answered: the host
    /// never sends a save without one, and a load or a save answer that
    /// brings none is not taken. A source that has no versions at all
    /// says so here.
    fn versioned(&self) -> bool {
        true
    }

    /// What the reader may do after a failure. The host does what an
    /// action says only when the adapter offers it. The labels of the
    /// buttons are `ev-edit`'s (`FileState::recovery_buttons`), which the
    /// host cannot reword: an adapter that offers neither action has no
    /// use for them, and the draft editor's adapter (issue 855) gets its
    /// own words there.
    fn actions(&self) -> Actions {
        Actions::default()
    }

    /// What a conflicting save tells the reader. The default is the file
    /// editor's advice; the composer's draft has its own words.
    fn conflict_notice(&self) -> &str {
        CONFLICT_NOTICE
    }

    /// Starts claiming control of what the document belongs to. A
    /// document that has no control keeps this default, which refuses.
    fn claim(&mut self, port: Port) {
        port.send(Answer::Claimed(Err("there is no control to claim".into())));
    }
}

/// Where the document is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    /// The first read is out.
    Loading,
    /// The adapter does not give the document as text.
    Unsupported(String),
    /// The adapter does not give the document, for a reason that is not
    /// the kind of text.
    Refused(String),
    /// The first read failed.
    Failed(String),
    /// The editor holds the document.
    Ready,
}

/// What the application does after the host handled something.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Nothing.
    Stay,
    /// The reader or the editor closed the document: drop the host.
    Close,
}

/// Whether an answer counted.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Answered {
    /// It matched the state that asked and was applied.
    Applied(Step),
    /// It was for an older request and was dropped.
    Stale,
}

struct Snapshot {
    file: Loaded,
    head: Option<(u64, HeadLoad)>,
}

/// One document in one editor.
pub struct Host<A: Adapter> {
    adapter: A,
    editor: Editor,
    post: Poster,
    phase: Phase,
    /// Names the load in flight (0: none), and the newest ever asked.
    load: u64,
    tickets: u64,
    /// Tickets at or below this watermark belong to a retired route.
    route_generation: u64,
    save_unresolved: bool,
    /// The save and the claim in flight, by ticket.
    saving: Option<(u64, SaveRequest)>,
    /// The installed load or last acknowledged write, not the current draft.
    saved: Option<(ev_edit::buffer::Snapshot, u64, u64)>,
    /// The editor keeps this outside its rope and preserves it on save.
    saved_eol: &'static str,
    claiming: Option<u64>,
    /// After a refusal for control: whether the save that was refused
    /// closes the tab, for the save a claim that held sends again.
    retry: Option<bool>,
    /// A save's answer closed the document and the editor queued the same
    /// close: the answer reported it, so the next `pump` skips that one.
    save_closed: bool,
    /// What the buffer held when the reload in flight started. The editor
    /// stays editable while it is out: an answer that finds the buffer
    /// changed is offered, never applied over what was typed.
    reload_from: Option<SaveToken>,
    staged_reload: Option<(u64, Answer)>,
    /// The server's file after a conflict, for "Reload from disk".
    conflict: Option<Snapshot>,
    /// The installed load's pending baseline, independent of save tickets.
    head: Option<(u64, DropGuard)>,
    line: usize,
}

impl<A: Adapter> Host<A> {
    /// A host that has not loaded anything; call [`Host::start`].
    pub fn new(adapter: A, id: Id, env: EditEnv, post: Poster) -> Self {
        Self {
            adapter,
            editor: Editor::new(id, env),
            post,
            phase: Phase::Loading,
            load: 0,
            tickets: 0,
            route_generation: 0,
            save_unresolved: false,
            saving: None,
            saved: None,
            saved_eol: "",
            claiming: None,
            retry: None,
            save_closed: false,
            reload_from: None,
            staged_reload: None,
            conflict: None,
            head: None,
            line: 1,
        }
    }

    /// The adapter.
    pub fn adapter(&self) -> &A {
        &self.adapter
    }

    /// The adapter, to change.
    pub fn adapter_mut(&mut self) -> &mut A {
        &mut self.adapter
    }

    /// The editor.
    pub fn editor(&self) -> &Editor {
        &self.editor
    }

    pub(crate) fn saved_snapshot(&self) -> Option<&(ev_edit::buffer::Snapshot, u64, u64)> {
        self.saved.as_ref()
    }

    pub(crate) fn saved_eol(&self) -> &'static str {
        self.saved_eol
    }

    /// The editor, to change.
    pub fn editor_mut(&mut self) -> &mut Editor {
        &mut self.editor
    }

    /// Where the document is.
    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    /// Whether the document has unsaved edits.
    pub fn dirty(&self) -> bool {
        self.phase == Phase::Ready && self.editor.dirty()
    }

    /// Whether a save is in flight.
    pub fn saving(&self) -> bool {
        self.saving.is_some()
    }

    /// Retires the current route without replacing the draft or its version.
    /// A sent save must be reconciled on the route that sent it.
    pub(crate) fn change_route(&mut self) -> bool {
        if self.saving() || self.save_unresolved {
            return false;
        }
        self.tickets += 1;
        self.route_generation = self.tickets;
        self.load = 0;
        self.claiming = None;
        self.retry = None;
        self.reload_from = None;
        self.conflict = None;
        self.head = None;
        self.editor.files.route_changed();
        true
    }

    /// The ticket of the newest request: what a staged answer names.
    pub fn newest_ticket(&self) -> u64 {
        self.tickets
    }

    /// The line the document opens on (from 1).
    pub fn set_line(&mut self, line: usize) {
        self.line = line.max(1);
    }

    fn port(&mut self) -> Port {
        self.tickets += 1;
        Port {
            ticket: self.tickets,
            post: Arc::clone(&self.post),
        }
    }

    /// Completes a synthetic first load without asking the adapter.
    pub(crate) fn stage_load(&mut self, result: Result<Loaded, LoadFailure>) {
        debug_assert_eq!(self.tickets, 0, "staging requires a fresh host");
        self.tickets = 1;
        self.loaded(result, None);
    }

    /// Reads the document: the first time, a retry after a failure, or a
    /// reload. The load in flight, if any, is superseded.
    pub fn start(&mut self) {
        let port = self.port();
        self.load = port.ticket;
        self.conflict = None;
        self.reload_from = None;
        if self.phase == Phase::Ready {
            self.editor.files.begin_load();
            self.reload_from = Some(self.editor.document().save_token());
        } else {
            self.phase = Phase::Loading;
        }
        self.adapter.load(port);
    }

    /// Holds a replacement only if it could overtake input for this editor.
    pub(crate) fn stage_reload(
        &mut self,
        ui: &Ui,
        ticket: u64,
        answer: Answer,
    ) -> Result<(), Answer> {
        if !matches!(&answer, Answer::Loaded(Ok(_)) | Answer::Working(..))
            || self.reload_from.is_none()
            || ticket <= self.route_generation
            || ticket != self.load
            || !ui.events().any(|event| {
                event.target == Some(self.editor.node())
                    && !event.consumed()
                    && matches!(
                        &event.event,
                        ev_host::Event::Key(_) | ev_host::Event::Text(..)
                    )
            })
        {
            return Err(answer);
        }
        self.staged_reload = Some((ticket, answer));
        Ok(())
    }

    /// Applies an answer to the request `ticket`.
    pub fn answer(&mut self, ticket: u64, answer: Answer) -> Answered {
        if ticket <= self.route_generation {
            return Answered::Stale;
        }
        match answer {
            Answer::Loaded(result) => self.finish_load(ticket, result, None),
            Answer::Working(file, head) => self.finish_load(ticket, Ok(file), Some(head)),
            Answer::Head(head) => {
                if self.head.take_if(|(asked, _)| *asked == ticket).is_none() {
                    return Answered::Stale;
                }
                self.editor.set_git_head(Some(&head));
                Answered::Applied(Step::Stay)
            }
            Answer::Saved(result) => {
                let Some((asked, request)) = self.saving.take_if(|(asked, _)| *asked == ticket)
                else {
                    return Answered::Stale;
                };
                debug_assert_eq!(asked, ticket);
                Answered::Applied(self.saved(&request, result))
            }
            Answer::Claimed(result) => {
                if self.claiming != Some(ticket) {
                    return Answered::Stale;
                }
                self.claiming = None;
                match result {
                    Ok(()) => {
                        self.editor.claimed();
                        // the refused save goes again with the buffer and
                        // the version it had
                        if let Some(close) = self.retry.take() {
                            self.editor.save(close);
                        }
                    }
                    Err(error) => {
                        self.editor.files.operation = Operation::Idle;
                        self.editor.files.notice = error;
                    }
                }
                Answered::Applied(Step::Stay)
            }
        }
    }

    fn finish_load(
        &mut self,
        ticket: u64,
        result: Result<Loaded, LoadFailure>,
        head: Option<HeadLoad>,
    ) -> Answered {
        if ticket != self.load {
            return Answered::Stale;
        }
        self.load = 0;
        self.loaded(result, head.map(|head| (ticket, head)));
        Answered::Applied(Step::Stay)
    }

    fn loaded(&mut self, result: Result<Loaded, LoadFailure>, head: Option<(u64, HeadLoad)>) {
        let result = match result {
            Ok(file) if self.adapter.versioned() && file.version.is_none() => Err(
                LoadFailure::Failed("no version was given to save against".into()),
            ),
            other => other,
        };
        let typed = self
            .reload_from
            .take()
            .is_some_and(|base| base != self.editor.document().save_token());
        match result {
            Ok(file) if typed && self.phase == Phase::Ready => {
                // typed while it was out: the draft stays, the file read
                // is what "Reload from disk" shows after asking
                self.conflict = Some(Snapshot { file, head });
                let files = &mut self.editor.files;
                files.operation = Operation::Idle;
                files.recovery = Recovery::Available;
                files.notice = "The file was read again while you were typing. Your draft is kept; Reload from disk replaces it with the file.".into();
            }
            Ok(file) => {
                self.apply(Snapshot { file, head });
                self.phase = Phase::Ready;
            }
            Err(failure) if self.phase == Phase::Ready => {
                // the buffer stays; the notice says why the reload failed
                let name = self.adapter.name().to_owned();
                let words = match failure {
                    LoadFailure::Unsupported(words)
                    | LoadFailure::Refused(words)
                    | LoadFailure::Failed(words) => words,
                };
                self.editor.files.load_failed(&name, &words);
            }
            Err(LoadFailure::Unsupported(words)) => self.phase = Phase::Unsupported(words),
            Err(LoadFailure::Refused(words)) => self.phase = Phase::Refused(words),
            Err(LoadFailure::Failed(words)) => self.phase = Phase::Failed(words),
        }
    }

    fn apply(&mut self, Snapshot { file, head }: Snapshot) {
        self.head = None;
        self.retry = None;
        self.save_unresolved = false;
        // the file is replaced: what was out was for the old one, and its
        // answer is dropped as stale instead of waiting for it
        self.saving = None;
        self.claiming = None;
        // a reload keeps the line the cursor was on (the document clamps
        // it to the new text); the first load goes to the line asked for
        let line = if self.phase == Phase::Ready {
            self.editor.document().line() + 1
        } else {
            self.line
        };
        self.saved_eol = if file.text.ends_with("\r\n") {
            "\r\n"
        } else if file.text.ends_with('\n') {
            "\n"
        } else {
            ""
        };
        self.editor
            .open(self.adapter.name(), &file.text, file.version, line);
        let buffer = self.editor.document().buffer();
        self.saved = Some((
            buffer.snapshot(),
            self.editor.files.generation,
            buffer.revision(),
        ));
        self.editor.set_git_head(file.head.as_deref());
        if let Some((ticket, start)) = head {
            let cancel = CancellationToken::new();
            self.head = Some((ticket, cancel.clone().drop_guard()));
            start(
                Port {
                    ticket,
                    post: Arc::clone(&self.post),
                },
                cancel,
            );
        }
        self.line = 1;
    }

    fn saved(
        &mut self,
        request: &SaveRequest,
        result: Result<Option<String>, SaveFailure>,
    ) -> Step {
        let result = match result {
            // taking it would let the next save name no version
            Ok(None) if self.adapter.versioned() => Err(SaveFailure::Uncertain(
                "the save was accepted but no new version was given; reload before saving again"
                    .into(),
            )),
            other => other,
        };
        match result {
            Ok(version) => {
                self.save_unresolved = false;
                if request.generation == self.editor.files.generation {
                    self.saved = Some((
                        request.snapshot.clone(),
                        request.generation,
                        request.revision,
                    ));
                }
                if self.editor.save_succeeded(request, version) {
                    self.save_closed = true;
                    return Step::Close;
                }
            }
            Err(failure) => {
                let (code, message) = match failure {
                    SaveFailure::Conflict { now } => {
                        self.conflict = now.map(|file| Snapshot { file, head: None });
                        (
                            Some("conflict".to_owned()),
                            "the document changed since it was loaded".to_owned(),
                        )
                    }
                    SaveFailure::Control => (
                        Some("not_controller".to_owned()),
                        "another client has control".to_owned(),
                    ),
                    // no code: the editor then says the outcome is unknown
                    SaveFailure::Uncertain(message) => (None, message),
                    SaveFailure::Unconfirmed(message) => {
                        (Some("saved_uncertain".to_owned()), message)
                    }
                    SaveFailure::Refused { code, message } => (code, message),
                };
                self.save_unresolved |= matches!(code.as_deref(), None | Some("saved_uncertain"));
                self.retry = (code.as_deref() == Some("not_controller")).then_some(request.close);
                self.editor.save_failed(request, code.as_deref(), &message);
                if code.as_deref() == Some("conflict")
                    && request.generation == self.editor.files.generation
                {
                    // the editor's text would say it twice: what the
                    // server found, then the same advice
                    self.editor.files.notice = self.adapter.conflict_notice().into();
                }
                if !self.adapter.actions().claim && self.editor.files.recovery == Recovery::Control
                {
                    self.editor.files.recovery = Recovery::Available;
                }
            }
        }
        Step::Stay
    }

    /// Carries out what the editor asked since the last call: a save, a
    /// reload, a claim, a close. Call it after the editor handled input.
    pub fn pump(&mut self) -> Step {
        let mut step = Step::Stay;
        for event in self.editor.take_events() {
            match event {
                EditorEvent::Changed => {}
                EditorEvent::Save(request) => self.send(request),
                EditorEvent::Close if std::mem::take(&mut self.save_closed) => {}
                EditorEvent::Close => step = Step::Close,
                EditorEvent::Reload if !self.adapter.actions().reload => {
                    self.editor.files.notice = "This document cannot be reloaded.".into();
                }
                EditorEvent::Reload => match self.conflict.take() {
                    // the server's file is already in hand
                    Some(file) => {
                        self.load = 0;
                        self.apply(file);
                    }
                    None => self.start(),
                },
                EditorEvent::TakeControl if !self.adapter.actions().claim => {
                    // not offered: nothing is claimed and the draft stays
                    self.editor.files.recovery = Recovery::Available;
                }
                EditorEvent::TakeControl => {
                    let port = self.port();
                    self.claiming = Some(port.ticket);
                    self.editor.files.operation = Operation::Claim;
                    self.adapter.claim(port);
                }
            }
        }
        step
    }

    fn send(&mut self, mut request: SaveRequest) {
        // the editor starts one save at a time; a second `:w` while one is
        // out never reaches here, and this keeps it so.
        if self.saving.is_some() {
            // never silence: the editor waits for an answer to this one
            self.editor.save_failed(
                &request,
                Some("save failed"),
                "another save of this file is still out",
            );
            return;
        }
        if request.version.is_none() && self.adapter.versioned() {
            // never an overwrite: the document had a version when it was
            // loaded, so a save without one has lost its base
            self.editor.save_failed(
                &request,
                Some("save failed"),
                "the document has no version to save against",
            );
            return;
        }
        // what a conflict held is the file as of an older save
        self.conflict = None;
        let port = self.port();
        // the text moves to the adapter; keep the COW snapshot until acknowledgment
        let text = std::mem::take(&mut request.text);
        let version = request.version.clone();
        self.saving = Some((port.ticket, request));
        self.adapter.save(port, text, version);
    }

    /// Declares the editor in the frame and carries out what it asks.
    pub fn show(&mut self, ui: &mut Ui) -> Step {
        if let Some((ticket, answer)) = self.staged_reload.take() {
            let input = self.editor.begin_reload_frame(ui);
            self.answer(ticket, answer);
            self.editor.finish_frame(ui, input);
        } else {
            self.editor.show(ui);
        }
        self.pump()
    }

    /// A pane can hide in the reply frame without declaring its editor.
    pub(crate) fn settle_hidden_reload(&mut self, ui: &mut Ui) -> Step {
        let Some((ticket, answer)) = self.staged_reload.take() else {
            return Step::Stay;
        };
        let input = self.editor.begin_reload_frame(ui);
        self.answer(ticket, answer);
        self.editor.finish_hidden_frame(input);
        self.pump()
    }

    /// [`Host::show`] with the find bar in the window's look, its icons
    /// noted in `marks` for the bar's float.
    pub fn show_dressed(
        &mut self,
        ui: &mut Ui,
        styles: &crate::theme::Styles,
        marks: &mut crate::icons::FloatMarks,
    ) -> Step {
        let look = crate::chrome::search::editor_look(ui, styles);
        self.editor.set_find_look(look);
        let step = self.show(ui);
        crate::chrome::search::editor_icons(&self.editor, marks);
        step
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_draw::arena::{Arena, HeapBlocks};
    use ev_draw::atlas::Atlas;
    use ev_draw::text::{FixedShaper, Shaper};
    use ev_edit::doc::Cx;
    use ev_edit::session::Control;
    use ev_host::{Key, KeyEvent, KeyState, TextEvent};
    use std::sync::Mutex;

    /// What a test adapter was asked, and what it keeps to answer later.
    #[derive(Default)]
    struct Log {
        loads: Vec<Port>,
        saves: Vec<(Port, String, Option<String>)>,
        claims: Vec<Port>,
    }

    struct Test(Arc<Mutex<Log>>);

    impl Adapter for Test {
        fn name(&self) -> &'static str {
            "notes.txt"
        }
        fn load(&mut self, port: Port) {
            self.0.lock().unwrap().loads.push(port);
        }
        fn save(&mut self, port: Port, text: String, version: Option<String>) {
            self.0.lock().unwrap().saves.push((port, text, version));
        }
        fn claim(&mut self, port: Port) {
            self.0.lock().unwrap().claims.push(port);
        }
    }

    type Posted = Arc<Mutex<Vec<(u64, Answer)>>>;

    fn host() -> (Host<Test>, Arc<Mutex<Log>>, Posted) {
        let heap = Arc::new(HeapBlocks::new());
        let env = EditEnv {
            shaper: Arc::new(FixedShaper) as Arc<dyn Shaper>,
            atlas: Atlas::default(),
            arena: Arena::new(heap, 1 << 16),
            waker: None,
        };
        let log = Arc::new(Mutex::new(Log::default()));
        let posted: Posted = Arc::default();
        let sink = Arc::clone(&posted);
        let post: Poster =
            Arc::new(move |ticket, answer| sink.lock().unwrap().push((ticket, answer)));
        let mut host = Host::new(Test(Arc::clone(&log)), Id::new("doc"), env, post);
        host.start();
        (host, log, posted)
    }

    fn text(host: &Host<Test>) -> String {
        host.editor().text()
    }

    fn file(text: &str, version: &str) -> Loaded {
        Loaded {
            text: text.into(),
            version: Some(version.into()),
            head: None,
        }
    }

    /// Answers the newest load.
    fn loaded(log: &Arc<Mutex<Log>>, answer: Result<Loaded, LoadFailure>) {
        let port = log.lock().unwrap().loads.pop().expect("a load was asked");
        port.send(Answer::Loaded(answer));
    }

    /// Types `typed` at the start of the document, in insert mode.
    fn type_text(host: &mut Host<Test>, typed: &str) {
        type_text_in(host.editor_mut(), typed);
    }

    fn type_text_in(editor: &mut Editor, typed: &str) {
        let cx = Cx::default();
        let key = KeyEvent::new(KeyState::Down, Key::char('i')).with_text("i");
        editor.document_mut().key(&key, &cx);
        editor
            .document_mut()
            .text_event(&TextEvent::Commit(typed.into()), &cx);
    }

    fn deliver(host: &mut Host<Test>, posted: &Posted) -> Vec<Answered> {
        let all: Vec<_> = posted.lock().unwrap().drain(..).collect();
        all.into_iter()
            .map(|(ticket, answer)| host.answer(ticket, answer))
            .collect()
    }

    fn ready(text: &str) -> (Host<Test>, Arc<Mutex<Log>>, Posted) {
        let (mut host, log, posted) = host();
        loaded(&log, Ok(file(text, "v1")));
        assert_eq!(deliver(&mut host, &posted), [Answered::Applied(Step::Stay)]);
        (host, log, posted)
    }

    #[test]
    fn a_load_shows_the_document_and_a_failed_one_says_why() {
        let (mut host, log, posted) = host();
        assert_eq!(host.phase(), &Phase::Loading);
        loaded(&log, Err(LoadFailure::Failed("no route".into())));
        deliver(&mut host, &posted);
        assert_eq!(host.phase(), &Phase::Failed("no route".into()));
        host.start();
        loaded(&log, Ok(file("hello\n", "v1")));
        deliver(&mut host, &posted);
        assert_eq!(host.phase(), &Phase::Ready);
        assert_eq!(text(&host), "hello\n");
        assert!(!host.dirty());
        assert_eq!(host.editor().files.version.as_deref(), Some("v1"));
    }

    #[test]
    fn baseline_follows_the_installed_load_not_the_save_version() {
        let (mut host, _, _) = host();
        let install = |host: &mut Host<Test>, text| {
            let ticket = host.newest_ticket();
            let (started, request) = std::sync::mpsc::channel();
            let head = Box::new(move |port, cancel| started.send((port, cancel)).unwrap());
            assert_eq!(
                host.answer(ticket, Answer::Working(file(text, "v1"), head)),
                Answered::Applied(Step::Stay)
            );
            (ticket, request.try_recv().unwrap().1)
        };
        let (old, retired) = install(&mut host, "same text");
        host.start();
        let (new, current) = install(&mut host, "same text");
        assert!(retired.is_cancelled());
        type_text(&mut host, "draft ");
        let cursor = host.editor().document().cursor();
        // a completed save can advance the version without replacing the load
        host.editor_mut().files.version = Some("v2".into());
        assert_eq!(
            host.answer(new, Answer::Head(String::new())),
            Answered::Applied(Step::Stay)
        );
        assert!(current.is_cancelled());
        assert_eq!(
            host.answer(old, Answer::Head("old HEAD".into())),
            Answered::Stale
        );
        assert_eq!(host.editor().files.version.as_deref(), Some("v2"));
        assert_eq!(host.editor().document().cursor(), cursor);
        assert_eq!(text(&host), "draft same text");
        assert!(host.dirty());
    }

    #[test]
    fn a_staged_reload_defers_its_baseline_until_adoption() {
        let (mut host, _, _) = ready("original");
        host.start();
        type_text(&mut host, "draft ");
        let ticket = host.newest_ticket();
        let (started, request) = std::sync::mpsc::channel();
        let head = Box::new(move |port: Port, _| started.send(port.ticket).unwrap());
        assert_eq!(
            host.answer(ticket, Answer::Working(file("replacement", "v2"), head)),
            Answered::Applied(Step::Stay)
        );
        assert!(request.try_recv().is_err());
        assert_eq!(text(&host), "draft original");
        host.editor_mut().apply(Control::ReloadFromDisk);
        host.editor_mut().apply(Control::Discard);
        host.pump();
        assert_eq!(text(&host), "replacement");
        assert_eq!(request.try_recv().unwrap(), ticket);
        assert!(host.change_route());
        assert_eq!(
            host.answer(ticket, Answer::Head("retired".into())),
            Answered::Stale
        );
    }

    #[test]
    fn a_text_the_adapter_will_not_give_is_not_a_failure_to_retry() {
        let (mut host, log, posted) = host();
        loaded(&log, Err(LoadFailure::Unsupported("binary".into())));
        deliver(&mut host, &posted);
        assert_eq!(host.phase(), &Phase::Unsupported("binary".into()));
    }

    #[test]
    fn a_superseded_load_answer_is_dropped() {
        let (mut host, log, posted) = host();
        host.start();
        let (old, new) = {
            let mut log = log.lock().unwrap();
            let new = log.loads.pop().unwrap();
            (log.loads.pop().unwrap(), new)
        };
        old.send(Answer::Loaded(Ok(file("old", "v0"))));
        assert_eq!(deliver(&mut host, &posted), [Answered::Stale]);
        assert_eq!(
            host.phase(),
            &Phase::Loading,
            "the old answer changed nothing"
        );
        new.send(Answer::Loaded(Ok(file("new", "v2"))));
        assert_eq!(deliver(&mut host, &posted), [Answered::Applied(Step::Stay)]);
        assert_eq!(text(&host), "new");
    }

    #[test]
    fn typing_makes_it_dirty_and_a_save_sends_the_text_with_the_version() {
        let (mut host, log, posted) = ready("abc\n");
        type_text(&mut host, "X");
        assert!(host.dirty());
        host.editor_mut().apply(Control::SaveAndClose);
        assert_eq!(host.pump(), Step::Stay);
        assert!(host.saving());
        {
            let log = log.lock().unwrap();
            assert_eq!(log.saves.len(), 1);
            assert_eq!(log.saves[0].1, "Xabc\n");
            assert_eq!(log.saves[0].2.as_deref(), Some("v1"));
        }
        let (port, ..) = log.lock().unwrap().saves.pop().unwrap();
        port.send(Answer::Saved(Ok(Some("v2".into()))));
        assert_eq!(
            deliver(&mut host, &posted),
            [Answered::Applied(Step::Close)]
        );
        assert!(!host.dirty());
        assert_eq!(host.editor().files.version.as_deref(), Some("v2"));
    }

    #[test]
    fn the_host_keeps_no_copy_of_the_text_it_sent() {
        let (mut host, log, _posted) = ready("abc\n");
        type_text(&mut host, "X");
        host.editor_mut().apply(Control::SaveAndClose);
        host.pump();
        let (_, kept) = host.saving.as_ref().expect("a save is out");
        assert!(kept.text.is_empty(), "the text went to the adapter once");
        assert_eq!(log.lock().unwrap().saves[0].1, "Xabc\n");
    }

    #[test]
    fn a_versioned_document_is_never_saved_without_its_version() {
        let (mut host, log, posted) = ready("abc\n");
        type_text(&mut host, "X");
        host.editor_mut().apply(Control::SaveAndClose);
        host.pump();
        let (port, ..) = log.lock().unwrap().saves.pop().unwrap();
        // a save that answers no version is not taken as a base
        port.send(Answer::Saved(Ok(None)));
        deliver(&mut host, &posted);
        assert!(host.dirty(), "the draft is kept");
        assert_eq!(host.editor().files.version.as_deref(), Some("v1"));
        assert!(host.editor().files.notice.contains("no new version"));
        host.editor_mut().apply(Control::SaveAndClose);
        host.pump();
        let log = log.lock().unwrap();
        assert_eq!(log.saves.len(), 1);
        assert_eq!(log.saves[0].2.as_deref(), Some("v1"), "the old base still");
    }

    #[test]
    fn a_load_without_a_version_is_refused_for_a_versioned_document() {
        let (mut host, log, posted) = host();
        let unversioned = Loaded {
            version: None,
            ..file("abc\n", "")
        };
        loaded(&log, Ok(unversioned));
        deliver(&mut host, &posted);
        assert!(matches!(host.phase(), Phase::Failed(why) if why.contains("no version")));
    }

    #[test]
    fn a_document_without_versions_saves_without_one() {
        struct Plain(Arc<Mutex<Log>>);
        impl Adapter for Plain {
            fn name(&self) -> &'static str {
                "draft"
            }
            fn load(&mut self, port: Port) {
                self.0.lock().unwrap().loads.push(port);
            }
            fn save(&mut self, port: Port, text: String, version: Option<String>) {
                self.0.lock().unwrap().saves.push((port, text, version));
            }
            fn versioned(&self) -> bool {
                false
            }
        }
        let heap = Arc::new(HeapBlocks::new());
        let env = EditEnv {
            shaper: Arc::new(FixedShaper) as Arc<dyn Shaper>,
            atlas: Atlas::default(),
            arena: Arena::new(heap, 1 << 16),
            waker: None,
        };
        let log = Arc::new(Mutex::new(Log::default()));
        let sink: Poster = Arc::new(|_, _| {});
        let mut host = Host::new(Plain(Arc::clone(&log)), Id::new("doc"), env, sink);
        host.start();
        let port = log.lock().unwrap().loads.pop().unwrap();
        let ticket = port.ticket;
        drop(port);
        let none = Loaded {
            text: "abc\n".into(),
            version: None,
            head: None,
        };
        host.answer(ticket, Answer::Loaded(Ok(none)));
        assert_eq!(host.phase(), &Phase::Ready);
        type_text_in(host.editor_mut(), "X");
        host.editor_mut().apply(Control::SaveAndClose);
        host.pump();
        assert_eq!(log.lock().unwrap().saves[0].2, None);
    }

    #[test]
    fn a_second_save_while_one_is_out_sends_nothing() {
        let (mut host, log, _posted) = ready("abc\n");
        type_text(&mut host, "X");
        host.editor_mut().apply(Control::SaveAndClose);
        host.pump();
        host.editor_mut().apply(Control::SaveAndClose);
        host.pump();
        assert_eq!(log.lock().unwrap().saves.len(), 1);
    }

    #[test]
    fn typing_while_a_save_is_out_stays_dirty_and_the_next_save_has_the_new_base() {
        let (mut host, log, posted) = ready("abc\n");
        type_text(&mut host, "X");
        host.editor_mut().apply(Control::SaveAndClose);
        host.pump();
        // typed after the save was sent
        let cx = Cx::default();
        host.editor_mut()
            .document_mut()
            .text_event(&TextEvent::Commit("Y".into()), &cx);
        let (port, sent, _) = log.lock().unwrap().saves.pop().unwrap();
        assert_eq!(sent, "Xabc\n", "the save carries the text of its moment");
        port.send(Answer::Saved(Ok(Some("v2".into()))));
        // not a save-and-close with nothing newer: the document stays open
        assert_eq!(deliver(&mut host, &posted), [Answered::Applied(Step::Stay)]);
        assert!(host.dirty(), "the saved text is not the buffer's");
        assert_eq!(text(&host), "XYabc\n", "nothing typed was lost");
        assert_eq!(host.editor().files.version.as_deref(), Some("v2"));
        host.editor_mut().apply(Control::SaveAndClose);
        host.pump();
        let log = log.lock().unwrap();
        assert_eq!(log.saves.len(), 1);
        assert_eq!(log.saves[0].1, "XYabc\n");
        assert_eq!(log.saves[0].2.as_deref(), Some("v2"));
    }

    #[test]
    fn a_refused_save_keeps_the_text_and_says_why() {
        let (mut host, log, posted) = ready("abc\n");
        type_text(&mut host, "X");
        host.editor_mut().apply(Control::SaveAndClose);
        host.pump();
        let (port, ..) = log.lock().unwrap().saves.pop().unwrap();
        port.send(Answer::Saved(Err(SaveFailure::Refused {
            code: Some("invalid".into()),
            message: "file content must be UTF-8 text".into(),
        })));
        deliver(&mut host, &posted);
        assert_eq!(text(&host), "Xabc\n");
        assert!(host.dirty());
        assert!(!host.saving());
        let notice = &host.editor().files.notice;
        assert!(notice.contains("must be UTF-8 text"), "{notice}");
        assert!(host.editor().files.recovery_buttons().len() >= 2);
    }

    #[test]
    fn a_conflict_keeps_the_draft_and_reload_shows_the_servers_file() {
        let (mut host, log, posted) = ready("abc\n");
        type_text(&mut host, "X");
        host.editor_mut().apply(Control::SaveAndClose);
        host.pump();
        let (port, ..) = log.lock().unwrap().saves.pop().unwrap();
        port.send(Answer::Saved(Err(SaveFailure::Conflict {
            now: Some(file("agent\n", "v9")),
        })));
        deliver(&mut host, &posted);
        assert_eq!(text(&host), "Xabc\n", "the draft is never lost");
        assert!(host.dirty());
        // "Reload from disk" asks before it discards the draft
        host.editor_mut().apply(Control::ReloadFromDisk);
        assert_eq!(text(&host), "Xabc\n");
        host.editor_mut().apply(Control::KeepEditing);
        assert_eq!(text(&host), "Xabc\n");
        host.editor_mut().apply(Control::ReloadFromDisk);
        host.editor_mut().apply(Control::Discard);
        host.pump();
        assert_eq!(text(&host), "agent\n");
        assert_eq!(host.editor().files.version.as_deref(), Some("v9"));
        assert!(log.lock().unwrap().loads.is_empty(), "no second read");
    }

    #[test]
    fn a_save_answer_for_a_replaced_document_is_dropped() {
        let (mut host, log, posted) = ready("abc\n");
        type_text(&mut host, "X");
        host.editor_mut().apply(Control::SaveAndClose);
        host.pump();
        let (port, ..) = log.lock().unwrap().saves.pop().unwrap();
        // a reload supersedes the file and the save's generation
        host.start();
        loaded(&log, Ok(file("other\n", "v5")));
        deliver(&mut host, &posted);
        port.send(Answer::Saved(Ok(Some("v6".into()))));
        let answered = deliver(&mut host, &posted);
        assert_eq!(answered, [Answered::Stale]);
        assert_eq!(text(&host), "other\n");
        assert_eq!(host.editor().files.version.as_deref(), Some("v5"));
    }

    #[test]
    fn a_failed_reload_leaves_the_buffer() {
        let (mut host, log, posted) = ready("abc\n");
        type_text(&mut host, "X");
        host.start();
        loaded(&log, Err(LoadFailure::Failed("offline".into())));
        deliver(&mut host, &posted);
        assert_eq!(host.phase(), &Phase::Ready);
        assert_eq!(text(&host), "Xabc\n");
        assert!(host.editor().files.notice.contains("offline"));
    }

    #[test]
    fn taking_control_claims_through_the_adapter() {
        let (mut host, log, posted) = ready("abc\n");
        type_text(&mut host, "X");
        host.editor_mut().apply(Control::TakeControl);
        host.pump();
        let port = log.lock().unwrap().claims.pop().expect("a claim");
        port.send(Answer::Claimed(Ok(())));
        deliver(&mut host, &posted);
        assert_eq!(host.editor().files.operation, Operation::Idle);
        assert_eq!(text(&host), "Xabc\n");
    }

    #[test]
    fn an_adapter_that_offers_no_claim_never_takes_control() {
        struct NoClaim(Test);
        impl Adapter for NoClaim {
            fn name(&self) -> &'static str {
                "draft"
            }
            fn load(&mut self, port: Port) {
                self.0.load(port);
            }
            fn save(&mut self, port: Port, text: String, version: Option<String>) {
                self.0.save(port, text, version);
            }
            fn claim(&mut self, port: Port) {
                self.0.claim(port);
            }
            fn actions(&self) -> Actions {
                Actions {
                    claim: false,
                    ..Actions::default()
                }
            }
        }
        let heap = Arc::new(HeapBlocks::new());
        let env = EditEnv {
            shaper: Arc::new(FixedShaper) as Arc<dyn Shaper>,
            atlas: Atlas::default(),
            arena: Arena::new(heap, 1 << 16),
            waker: None,
        };
        let log = Arc::new(Mutex::new(Log::default()));
        let posted: Posted = Arc::default();
        let sink = Arc::clone(&posted);
        let reply: Poster =
            Arc::new(move |ticket, answer| sink.lock().unwrap().push((ticket, answer)));
        let mut host = Host::new(NoClaim(Test(Arc::clone(&log))), Id::new("doc"), env, reply);
        host.start();
        let port = log.lock().unwrap().loads.pop().unwrap();
        port.send(Answer::Loaded(Ok(file("abc\n", "v1"))));
        let all: Vec<_> = posted.lock().unwrap().drain(..).collect();
        for (ticket, answer) in all {
            host.answer(ticket, answer);
        }
        type_text_in(host.editor_mut(), "X");
        host.editor_mut().apply(Control::SaveAndClose);
        host.pump();
        let (port, ..) = log.lock().unwrap().saves.pop().unwrap();
        port.send(Answer::Saved(Err(SaveFailure::Control)));
        let all: Vec<_> = posted.lock().unwrap().drain(..).collect();
        for (ticket, answer) in all {
            host.answer(ticket, answer);
        }
        let labels: Vec<_> = host
            .editor()
            .files
            .recovery_buttons()
            .into_iter()
            .map(|(_, control)| control)
            .collect();
        assert!(!labels.contains(&Control::TakeControl), "{labels:?}");
        host.editor_mut().apply(Control::TakeControl);
        assert_eq!(host.pump(), Step::Stay);
        assert!(log.lock().unwrap().claims.is_empty(), "nothing was claimed");
        assert!(host.dirty());
    }

    #[test]
    fn closing_a_clean_document_proceeds_and_a_dirty_one_asks() {
        let (mut host, ..) = ready("abc\n");
        host.editor_mut().request_close();
        assert_eq!(host.pump(), Step::Close);
        let (mut host, ..) = ready("abc\n");
        type_text(&mut host, "X");
        host.editor_mut().request_close();
        assert_eq!(host.pump(), Step::Stay);
        assert!(host.editor().dialog().is_some());
        host.editor_mut().apply(Control::Discard);
        assert_eq!(host.pump(), Step::Close);
    }

    #[test]
    fn a_reload_while_a_save_is_out_does_not_leave_the_tab_saving_forever() {
        let (mut host, log, posted) = ready("abc\n");
        type_text(&mut host, "X");
        host.editor_mut().apply(Control::SaveAndClose);
        host.pump();
        assert!(host.saving());
        host.start();
        loaded(&log, Ok(file("other\n", "v5")));
        deliver(&mut host, &posted);
        assert!(!host.saving(), "the replaced file has no save out");
        // the old save's answer is for a file that is gone
        let (port, ..) = log.lock().unwrap().saves.pop().unwrap();
        port.send(Answer::Saved(Ok(Some("v6".into()))));
        deliver(&mut host, &posted);
        assert_eq!(host.editor().files.version.as_deref(), Some("v5"));
        type_text(&mut host, "Y");
        host.editor_mut().apply(Control::SaveAndClose);
        host.pump();
        assert_eq!(log.lock().unwrap().saves.len(), 1, "a new save goes out");
    }

    #[test]
    fn a_save_that_cannot_start_answers_with_a_failure_not_silence() {
        let (mut host, log, _posted) = ready("abc\n");
        type_text(&mut host, "X");
        host.editor_mut().apply(Control::SaveAndClose);
        host.pump();
        // the editor thinks nothing is out while the host still holds one
        host.editor_mut().files.operation = Operation::Idle;
        host.editor_mut().apply(Control::SaveAndClose);
        host.pump();
        assert_eq!(log.lock().unwrap().saves.len(), 1);
        assert!(host.editor().files.notice.contains("still out"));
        assert_eq!(host.editor().files.operation, Operation::Idle);
    }

    #[test]
    fn a_conflicts_text_is_not_shown_after_a_later_save_went_out() {
        let (mut host, log, posted) = ready("abc\n");
        type_text(&mut host, "X");
        host.editor_mut().apply(Control::SaveAndClose);
        host.pump();
        let (port, ..) = log.lock().unwrap().saves.pop().unwrap();
        port.send(Answer::Saved(Err(SaveFailure::Conflict {
            now: Some(file("agent\n", "v9")),
        })));
        deliver(&mut host, &posted);
        // the reader saves again instead of reloading, and it is refused
        host.editor_mut().apply(Control::SaveAndClose);
        host.pump();
        let (port, ..) = log.lock().unwrap().saves.pop().unwrap();
        port.send(Answer::Saved(Err(SaveFailure::Refused {
            code: Some("invalid".into()),
            message: "no".into(),
        })));
        deliver(&mut host, &posted);
        host.editor_mut().apply(Control::ReloadFromDisk);
        host.editor_mut().apply(Control::Discard);
        host.pump();
        assert_eq!(text(&host), "Xabc\n", "the old server text was not applied");
        assert_eq!(log.lock().unwrap().loads.len(), 1, "the file is read again");
    }
}
