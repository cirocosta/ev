//! The data plane's handle in the window: the hub, the slots the window
//! shows, and how wakes reach the UI thread.
//!
//! A published slot wakes the UI only while it is watched, and then with
//! one coalesced wake into the host's `Waker`. The window watches exactly
//! the slots on screen: the directory, the active tab's session, the
//! commands' outcomes, and the project catalog (the menus, the search and
//! Home's picker show it; it is published once per machine that answers). `Wiring::take_wake` clears the pending flag first
//! in `App::wake` (without it a second wake would never be signalled).
//!
//! Second launches arrive on a thread of the instance listener; they are
//! queued in an [`Inbox`] and the UI thread is woken, so the request is
//! handled with the window's own state and never from another thread.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use ev_host::Waker;
use ev_live::{
    Config, DirectorySnap, Hub, RequestError, Requests, SessionKey, Slot, Source, Wakes,
};

use crate::app::NoticeHost;
use crate::instance::Request;

/// The hub and the slots of the window.
pub struct Wiring {
    hub: Hub,
    wakes: Wakes,
    directory: Slot<DirectorySnap>,
    requests: Slot<Requests>,
}

impl Wiring {
    /// Starts a hub over `source`. Its slots wake the UI through `waker`.
    pub fn new(source: Arc<dyn Source>, waker: Waker, config: Config) -> Self {
        let signal = Wakes::new(move || waker.wake());
        let hub = Hub::new(source, signal.clone(), config);
        let directory = hub.directory();
        let requests = hub.requests();
        // the directory and the outcomes are on screen from the start; a
        // catalog that arrives on a quiet window must wake it, or the
        // menus and the picker show it only at the next unrelated frame
        directory.watch(true);
        requests.watch(true);
        hub.projects().watch(true);
        // asked for by Home only, and rare: one answer per machine asked
        hub.server_defaults().watch(true);
        Self {
            hub,
            wakes: signal,
            directory,
            requests,
        }
    }

    /// The hub.
    pub fn hub(&self) -> &Hub {
        &self.hub
    }

    pub(crate) fn slot<T>(&self, initial: T) -> Slot<T> {
        Slot::new(Arc::new(initial), &self.wakes)
    }

    /// The directory's slot.
    pub fn directory(&self) -> &Slot<DirectorySnap> {
        &self.directory
    }

    /// The outcomes of commands.
    pub fn requests(&self) -> &Slot<Requests> {
        &self.requests
    }

    /// Clears the wake flag: the first thing `App::wake` does, so the
    /// next publish signals again.
    pub fn take_wake(&self) -> bool {
        self.wakes.take()
    }
}

/// Whose request an answer is, so that a stale one is told from the
/// current: the session and the number the session's tree gave the
/// request ([`Tree::ask`](crate::chrome::files::Tree::ask)). A folder
/// listed twice can be answered out of order.
#[derive(Clone, Debug, PartialEq)]
pub struct Asked {
    pub key: SessionKey,
    pub ticket: u64,
}

/// A failed copy keeps the resource that asked for the transcript.
pub type ShellCopy = Result<String, (NoticeHost, String)>;

/// A Details transcript lookup, settled after this frame's input.
pub struct TranscriptRead {
    pub(crate) witness: crate::chrome::details::TranscriptWitness,
    pub(crate) registration: ev_live::DirectoryRoute,
    pub(crate) key: SessionKey,
    pub(crate) ticket: u64,
    pub(crate) answer: Result<String, RequestError>,
}

/// What waits for the UI thread besides slots.
pub enum Mail {
    /// Fork outbox progress, independent of which pane is visible.
    Fork(crate::fork_ops::Event),
    /// Nonblocking question card progress, whichever tab shows the card.
    Question(crate::question_ops::Event),
    /// A bounded per-tab control channel has an event for the window.
    BrowserWake,
    /// A second launch asked for something.
    Request(Request),
    /// A search of the directory (made off the UI thread) found these
    /// sessions for the captured request tickets, preserving unmatched positions.
    Found(Vec<(u64, SessionKey)>),
    /// The models and efforts a machine's server offers, for the pickers
    /// of the composers of its sessions.
    Models(String, Arc<ev_live::Models>),
    /// Lines of a session's journal, for its Transcript page.
    Journal(Box<crate::transcript_ops::Read>),
    /// The row that shows a journal line, for a page that asked to go to it.
    JournalRow(SessionKey, u64, Result<Option<ev_live::RowId>, String>),
    /// What a copy of a shell call puts on the clipboard, or why it
    /// cannot be made.
    ShellCopy(ev_ui::ClipboardRequest, ShellCopy),
    TranscriptRead(TranscriptRead),
    /// Ordinary mail interleaved with label hints in the mailbox fixture.
    #[cfg(any(test, feature = "probe"))]
    ProbeCopy(String),
    /// How a change of a memory panel ended: the panel, the ticket of the
    /// change, and the end.
    Memory(
        crate::memory_ops::Owner,
        crate::chrome::memory::Ticket,
        ev_live::MemoryDone,
    ),
    /// The server's answer to a refresh of the AI title and summary.
    Refreshed(u64, SessionKey, Result<(), String>),
    /// The listing of a folder of a session's workspace, or why there
    /// is none.
    Listing(Asked, String, ev_live::FolderRead),
    /// The server's answer to a request to start a session: the request's
    /// id, the session or why not.
    Created(String, Result<ev_live::CreatedSession, RequestError>),
    /// Whether a machine's server has an assistant.
    HasAssistant(Arc<str>, u64, Result<bool, RequestError>),
    /// The machine's assistant, and why it was asked for.
    Assistant(
        Arc<str>,
        crate::assistant_ops::Ask,
        Result<ev_live::CreatedSession, RequestError>,
    ),
    /// The saved payload read for this tab's one restore request.
    DraftRead(u64, std::io::Result<String>),
    StartProgress(u64, String),
    /// A session could not be asked to prepare its sources again.
    SourcesRetry(crate::app::NoticeHost, String),
    HomeDirectories(u64, crate::directory_picker::Reply),
    /// The endpoint of a cached Home listing moved.
    HomeRouteMoved,
    /// The git status of the names of a folder.
    Status(
        Asked,
        String,
        ev_live::FolderRead<Arc<ev_live::DirectoryStatus>>,
    ),
    /// A server's answer to a request of the notification inbox.
    Noticed(crate::inbox::Ask, crate::inbox::Answer),
    /// What a file tab's adapter answered: the tab's serial, the
    /// request's ticket and the answer.
    Document(u64, u64, crate::document::Answer),
    /// A step of an image above the composer's box ended: the session, the
    /// ticket of the step, and how it ended.
    Attach(Asked, crate::attach_ops::Step),
    HomeAttach(u64, u64, crate::attach_ops::Step),
    /// Export or upload of a drawing associated with one open canvas.
    Canvas(u64, crate::canvas_ops::Answer),
    /// What a draft editor's adapter answered: the session tab's serial,
    /// the request's ticket and the answer.
    Draft(u64, u64, crate::document::Answer),
    /// A read or write of the Settings page finished.
    Settings(crate::settings::Answer),
    /// What a read of a session's plan draft found: the session, the
    /// generation that asked, and the draft.
    Plan(SessionKey, u64, ev_live::PlanDraft),
    /// The data plane's answer to a request of the Archives page: the
    /// ticket of the deletion that asked, and the answer.
    Archives(u64, crate::archives_ops::Answer),
    /// How many targets of the deletion with this ticket were dealt with.
    ArchivesStep(u64, usize),
    /// How an archive of a session ended, with the session's name as the
    /// notices say it.
    Archived(NoticeHost, SessionKey, String, ev_live::ArchiveReport),
    /// A machine's providers, for Home's model picker to tell which can
    /// run a turn: the machine, the providers or why there are none.
    Credentials(String, Result<Arc<ev_live::Providers>, String>),
    Review(
        u64,
        u64,
        Result<crate::review::Received, ev_live::RequestError>,
    ),
    Pulls(u64, u64, Box<PullsAnswer>),
    /// The repositories of a project's sessions, for the project page
    /// that asked with this ticket.
    ProjectRepos(u64, Arc<[ev_live::ProjectRepo]>),
    /// The document a file tab's preview asked for: the tab's serial and
    /// the answer, with the preview and the revision it is for.
    MdPreview(u64, Box<crate::md_preview::Answer>),
    JsonPreviewReady,
    TablePreview(Box<crate::table_preview::Answer>),
    MdPreviewImage(u64, crate::md_preview::RasterAnswer),
    HtmlPreview(u64, String),
    /// A weak hint that a Timeline glyph owner's current answer is available.
    TimelineLabels(crate::timeline::labels::Hint),
}

/// The answer to one read of a pull request's conversation: the reply, and
/// the bodies the reader shows, already derived. Boxed into [`Mail::Pulls`]
/// so every message of the mailbox stays small.
pub struct PullsAnswer {
    pub reply: Result<Arc<ev_live::github_pulls::Reply>, RequestError>,
    /// The Summary of a conversation reply, built.
    pub overview: Option<Box<crate::review::summary::Overview>>,
    /// A bounded patch per changed file, prepared beside the decode.
    pub(crate) files: Vec<Option<crate::review::pull::PullPatch>>,
}

impl PullsAnswer {
    /// Derives the conversation's bodies. Call this on the worker that
    /// decoded the reply, never in a frame: it parses up to 128 KiB of
    /// Markdown into one document per body, which is what opening a long
    /// conversation would otherwise spend inside the frame that adopts it.
    pub fn prepare(reply: Result<Arc<ev_live::github_pulls::Reply>, RequestError>) -> PullsAnswer {
        let overview = match reply.as_deref() {
            Ok(ev_live::github_pulls::Reply::Conversation(conversation)) => {
                Some(Box::new(crate::review::summary::Overview::new(
                    conversation,
                    crate::review::summary::now_ms(),
                )))
            }
            _ => None,
        };
        let files = match reply.as_deref() {
            Ok(ev_live::github_pulls::Reply::Files(files)) if files.items.len() <= 20 => files
                .items
                .iter()
                .map(crate::review::pull::PullPatch::prepare)
                .collect(),
            _ => Vec::new(),
        };
        PullsAnswer {
            reply,
            overview,
            files,
        }
    }
}

/// Mail for the UI thread, from any thread.
#[derive(Default)]
pub struct Inbox {
    queue: Mutex<InboxQueue>,
    any: AtomicBool,
    #[cfg(feature = "probe")]
    pushed: tokio::sync::Notify,
}

#[derive(Default)]
struct InboxQueue {
    mail: VecDeque<Mail>,
    closed: bool,
}

/// Only the Labels wake pump can consume a hint ahead of the mail frame.
pub(crate) enum LabelFront {
    Hint(crate::timeline::labels::Hint),
    Ordinary,
    Empty,
}

impl Inbox {
    /// Inspect only the front. Ordinary mail stays in its original position.
    pub(crate) fn pop_front_label(&self) -> LabelFront {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        match queue.mail.front() {
            Some(Mail::TimelineLabels(_)) => {
                let Some(Mail::TimelineLabels(hint)) = queue.mail.pop_front() else {
                    unreachable!("front inspected under the same lock")
                };
                if queue.mail.is_empty() {
                    self.any.store(false, Ordering::Release);
                }
                LabelFront::Hint(hint)
            }
            Some(_) => LabelFront::Ordinary,
            None => LabelFront::Empty,
        }
    }

    /// A Labels continuation never scans or skips the ordered tail.
    pub(crate) fn front_is_label(&self) -> Option<bool> {
        let queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        queue
            .mail
            .front()
            .map(|mail| matches!(mail, Mail::TimelineLabels(_)))
    }

    /// Queues mail and wakes the UI thread.
    pub fn push(&self, mail: Mail, waker: &Waker) {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        if queue.closed {
            // a rejected payload may be large: release the lock first,
            // then the producer that made it drops it
            drop(queue);
            return;
        }
        queue.mail.push_back(mail);
        self.any.store(true, Ordering::Release);
        drop(queue);
        #[cfg(feature = "probe")]
        self.pushed.notify_waiters();
        waker.wake();
    }

    /// Stops producers and transfers every queued payload to the owner
    /// in one step. Later posts are dropped on their producer's thread.
    pub(crate) fn close(&self) -> VecDeque<Mail> {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        queue.closed = true;
        self.any.store(false, Ordering::Release);
        std::mem::take(&mut queue.mail)
    }

    /// A deterministic test barrier: register before checking state so
    /// a push between registration and waiting cannot be lost.
    #[cfg(feature = "probe")]
    pub async fn wait_for_mail(&self) {
        let mut wait = std::pin::pin!(self.pushed.notified());
        wait.as_mut().enable();
        if !self.waiting() {
            wait.await;
        }
    }

    /// Whether mail waits; a flag read, no lock.
    pub fn waiting(&self) -> bool {
        self.any.load(Ordering::Acquire)
    }

    /// The oldest mail.
    pub fn pop(&self) -> Option<Mail> {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        let mail = queue.mail.pop_front();
        if queue.mail.is_empty() {
            self.any.store(false, Ordering::Release);
        }
        mail
    }

    pub(crate) fn requeue_front(&self, mail: Mail) {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        if !queue.closed {
            queue.mail.push_front(mail);
            self.any.store(true, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod inbox_close;

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    #[test]
    fn the_inbox_keeps_order_and_wakes_the_ui() {
        let signals = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&signals);
        let waker = Waker::new(
            Arc::new(AtomicBool::new(false)),
            Arc::new(move || {
                seen.fetch_add(1, Ordering::SeqCst);
            }),
        );
        let inbox = Inbox::default();
        assert!(!inbox.waiting());
        inbox.push(Mail::Request(Request::Activate), &waker);
        inbox.push(Mail::Request(Request::Settings), &waker);
        assert!(inbox.waiting());
        assert_eq!(
            signals.load(Ordering::SeqCst),
            1,
            "the waker coalesces until the UI takes the wake"
        );
        assert!(matches!(
            inbox.pop(),
            Some(Mail::Request(Request::Activate))
        ));
        assert!(inbox.waiting());
        assert!(matches!(
            inbox.pop(),
            Some(Mail::Request(Request::Settings))
        ));
        assert!(!inbox.waiting());
        assert!(inbox.pop().is_none());
    }
}
