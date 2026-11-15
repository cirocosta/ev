//! What the composer's images ask of other threads and how the answers
//! come back: a worker thread reads, decodes, scales and encodes an image;
//! the data plane uploads it; each answer reaches the window as mail
//! tagged with the ticket of the step that asked
//! ([`crate::chrome::attach`]), and an answer for a chip that is gone or
//! has moved on is dropped.
//!
//! The UI thread only sets chips and starts work: it never reads a file,
//! decodes pixels or copies the bytes of an upload. The one thumbnail a
//! chip has (40 pixels square) is handed to the image store on the UI
//! thread, which the store allows for small images.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc;

use ev_draw::image::ImageKey;
use ev_host::Waker;
use ev_live::{Image, SessionKey};
use ev_raster::prepare::{self, Prepared};

use crate::app::Desk;
use crate::chrome::attach::{MAX_FILE, NOT_IMAGES, Source, Work};
use crate::wiring::{Asked, Inbox, Mail};

/// An answer to a step of a chip.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Prepared(Result<Arc<Prepared>, String>),
    /// The percent of the image sent.
    Progress(u8),
    Uploaded(Result<ev_protocol::Attachment, ev_live::UploadError>),
}

/// An image waiting for the worker.
pub(crate) struct Job {
    asked: Asked,
    source: Source,
    cancel: Arc<AtomicBool>,
    inbox: Arc<Inbox>,
    waker: Waker,
}

/// The key of a chip's thumbnail in the image store.
pub fn icon_key(chip: u64) -> ImageKey {
    ImageKey::of(b"composer-attachment").derive(&[chip])
}

/// Reads and prepares one image: what the worker does for a job.
fn make(source: &Source) -> Result<Arc<Prepared>, String> {
    let raw = match source {
        Source::Bytes(bytes) => Arc::clone(bytes),
        Source::Path(path) => {
            let size = std::fs::metadata(path)
                .map_err(|err| format!("Could not read it: {err}"))?
                .len();
            if size > MAX_FILE {
                return Err(prepare::TOO_LARGE.to_owned());
            }
            Arc::new(std::fs::read(path).map_err(|err| format!("Could not read it: {err}"))?)
        }
    };
    // a codec that panics on a damaged file must not end the worker
    catch_unwind(AssertUnwindSafe(|| prepare::prepare(&raw)))
        .unwrap_or_else(|_| Err("Could not read the image".to_owned()))
        .map(Arc::new)
}

/// The worker: one thread, so a drop of many large images holds one at a
/// time in memory.
fn spawn_worker() -> Option<mpsc::Sender<Job>> {
    let (tx, rx) = mpsc::channel::<Job>();
    std::thread::Builder::new()
        .name("attach-prepare".into())
        .spawn(move || {
            for job in rx {
                if job.cancel.load(Ordering::Relaxed) {
                    continue;
                }
                let answer = make(&job.source);
                job.inbox
                    .push(Mail::Attach(job.asked, Step::Prepared(answer)), &job.waker);
            }
        })
        .ok()?;
    Some(tx)
}

impl Desk {
    /// An image was pasted into the box of the active session.
    pub(crate) fn attach_paste(&mut self, bytes: Vec<u8>) {
        let Some(tab) = self.tabs.active_tab_mut() else {
            return;
        };
        let work = tab.data.composer.attach.paste(bytes);
        let key = tab.key.clone();
        tab.data.composer.dismiss();
        self.attach_start(&key, work);
        self.again = true;
    }

    /// Files were dropped on the window: the images among them attach to
    /// the active session; the rest are skipped, and the box says so.
    pub(crate) fn attach_files(&mut self, paths: &[PathBuf]) {
        let Some(tab) = self.tabs.active_tab_mut() else {
            return;
        };
        if tab.data.snapshot().closed {
            return;
        }
        let (work, skipped) = tab.data.composer.attach.drop_files(paths);
        if skipped {
            tab.data.composer.say(NOT_IMAGES);
        } else if !work.is_empty() {
            tab.data.composer.dismiss();
        }
        let key = tab.key.clone();
        for work in work {
            self.attach_start(&key, work);
        }
        self.again = true;
    }

    /// Tries a failed image of the active session again.
    pub fn retry_attachment(&mut self, chip: u64) {
        let Some(tab) = self.tabs.active_tab_mut() else {
            return;
        };
        let key = tab.key.clone();
        if let Some(work) = tab.data.composer.attach.retry(chip) {
            tab.data.composer.dismiss();
            self.attach_start(&key, work);
        }
        self.again = true;
    }

    /// Removes an image of the active session from above the box.
    pub fn remove_attachment(&mut self, chip: u64) {
        let Some(tab) = self.tabs.active_tab_mut() else {
            return;
        };
        tab.data.composer.attach.remove(chip);
        tab.data.composer.dismiss();
        self.forget_icons();
        self.again = true;
    }

    /// Takes the thumbnails of the chips that went out of the image store.
    pub(crate) fn forget_icons(&mut self) {
        for tab in self.tabs.iter_mut() {
            for chip in tab.data.composer.attach.take_gone() {
                self.pictures.store().remove(icon_key(chip));
            }
        }
    }

    /// How many answers of attachments the window has taken: a barrier
    /// for a test that checks what a late answer did not change.
    pub fn attachments_consumed(&self) -> u64 {
        self.attach_consumed
    }

    /// Starts the step a chip asks for.
    fn attach_start(&mut self, key: &SessionKey, work: Work) {
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        match work {
            Work::Prepare {
                ticket,
                source,
                cancel,
            } => {
                let job = Job {
                    asked: Asked {
                        key: key.clone(),
                        ticket,
                    },
                    source,
                    cancel,
                    inbox: Arc::clone(&inbox),
                    waker: waker.clone(),
                };
                if self.attach_worker.is_none() {
                    self.attach_worker = spawn_worker();
                }
                let sent = self.attach_worker.as_ref().map(|tx| tx.send(job));
                if !matches!(sent, Some(Ok(()))) {
                    // no worker (a thread could not start): the chip fails
                    // and says so, and a retry tries again
                    self.attach_worker = None;
                    let asked = Asked {
                        key: key.clone(),
                        ticket,
                    };
                    let why = "Could not start the image worker".to_owned();
                    inbox.push(Mail::Attach(asked, Step::Prepared(Err(why))), &waker);
                }
            }
            Work::Upload {
                ticket,
                name,
                prepared,
            } => {
                let asked = Asked {
                    key: key.clone(),
                    ticket,
                };
                let image = Image {
                    name,
                    mime: prepared.mime.to_owned(),
                    bytes: Arc::clone(&prepared.bytes),
                };
                let total = prepared.bytes.len().max(1);
                // a few updates, not one per chunk (the old viewer's rule)
                let last = AtomicU8::new(0);
                let (progress_inbox, progress_waker, progress_asked) =
                    (Arc::clone(&inbox), waker.clone(), asked.clone());
                self.wiring.hub().upload(
                    key,
                    image,
                    move |sent| {
                        let percent = u8::try_from(sent * 100 / total).unwrap_or(100);
                        let before = last.load(Ordering::Relaxed);
                        if percent >= before.saturating_add(5) {
                            last.store(percent, Ordering::Relaxed);
                            progress_inbox.push(
                                Mail::Attach(progress_asked.clone(), Step::Progress(percent)),
                                &progress_waker,
                            );
                        }
                    },
                    move |answer| {
                        inbox.push(Mail::Attach(asked, Step::Uploaded(answer)), &waker);
                    },
                );
            }
        }
    }

    /// An answer came back for a chip of `asked.key`'s composer.
    pub(crate) fn attached(&mut self, asked: &Asked, step: Step) {
        self.attach_consumed += 1;
        let Some(at) = self.tabs.iter().position(|tab| tab.key == asked.key) else {
            return;
        };
        let tab = self.tabs.iter_mut().nth(at).expect("a tab at its position");
        let chips = &mut tab.data.composer.attach;
        let reply = match step {
            Step::Prepared(answer) => chips.prepared(asked.ticket, answer),
            Step::Progress(percent) => {
                chips.progress(asked.ticket, percent);
                self.again = true;
                return;
            }
            Step::Uploaded(answer) => chips.uploaded(asked.ticket, answer),
        };
        if let Some(say) = reply.say {
            tab.data.composer.say(say);
        }
        if let Some((chip, icon)) = reply.icon {
            // small, and one per chip: made on this thread
            let _ = self.pictures.store().insert_rgba(
                icon_key(chip),
                icon.width,
                icon.height,
                icon.rgba,
            );
        }
        if let Some(work) = reply.work {
            self.attach_start(&asked.key, work);
        }
        self.again = true;
    }
}
