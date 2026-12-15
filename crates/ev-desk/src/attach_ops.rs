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
use ev_ui::Id;

use crate::app::Desk;
use crate::chrome::attach::{MAX_FILE, NOT_IMAGES, Source, Work};
use crate::wiring::{Asked, Inbox, Mail};

/// An answer to a step of a chip.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Prepared(Result<Arc<Prepared>, String>),
    /// Whether the file of a restored chip is still there.
    Checked(bool),
    /// The percent of the image sent.
    Progress(u8),
    Uploaded(Result<ev_protocol::Attachment, ev_live::UploadError>),
}

/// An image waiting for the worker.
pub(crate) struct Job {
    owner: Owner,
    task: Task,
    cancel: Arc<AtomicBool>,
    inbox: Arc<Inbox>,
    waker: Waker,
}

enum Owner {
    Session(Asked),
    Home(u64, u64),
}

pub(crate) fn home_owner() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// What the worker does for a job.
enum Task {
    Prepare(Source),
    /// Look for the file of a restored chip.
    Check(PathBuf),
}

/// The threads that looked for a restored chip's file, by path: a test
/// reads them to prove no frame did.
#[cfg(feature = "probe")]
static CHECKED_ON: std::sync::Mutex<Vec<(PathBuf, std::thread::ThreadId)>> =
    std::sync::Mutex::new(Vec::new());

/// The threads that looked for `path`, as restored chips ask.
#[cfg(feature = "probe")]
pub fn checked_on(path: &std::path::Path) -> Vec<std::thread::ThreadId> {
    let log = CHECKED_ON
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    log.iter()
        .filter(|(p, _)| p == path)
        .map(|(_, id)| *id)
        .collect()
}

/// Looks for a file: what the worker does for a check.
fn check(path: &std::path::Path) -> bool {
    #[cfg(feature = "probe")]
    CHECKED_ON
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push((path.to_owned(), std::thread::current().id()));
    path.is_file()
}

/// The key of a chip's thumbnail in the image store.
pub fn icon_key(chip: u64) -> ImageKey {
    ImageKey::of(b"composer-attachment").derive(&[chip])
}

/// Reads and prepares one image: what the worker does for a job.
fn make(source: &Source) -> Result<Arc<Prepared>, String> {
    let raw = match source {
        Source::Bytes(bytes) => Arc::clone(bytes),
        // the copy out of the pasteboard's data happens here, on the worker
        Source::Pasted(image) => {
            // the size is known before the copy
            if image.len() as u64 > MAX_FILE {
                return Err(prepare::TOO_LARGE.to_owned());
            }
            Arc::new(image.to_vec())
        }
        Source::Lost => return Err("There is nothing to read it from".to_owned()),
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
                let step = match &job.task {
                    Task::Prepare(source) => Step::Prepared(make(source)),
                    Task::Check(path) => Step::Checked(check(path)),
                };
                let mail = match job.owner {
                    Owner::Session(asked) => Mail::Attach(asked, step),
                    Owner::Home(owner, ticket) => Mail::HomeAttach(owner, ticket, step),
                };
                job.inbox.push(mail, &job.waker);
            }
        })
        .ok()?;
    Some(tx)
}

impl Desk {
    pub(crate) fn home_visible(&self) -> bool {
        self.home_shown
            && self
                .start
                .as_ref()
                .is_some_and(|s| s.kind == crate::start::Kind::Home)
    }

    pub(crate) fn home_work(&mut self, work: Work) {
        self.local_attachment_work(self.home_owner, work);
    }

    pub(crate) fn local_attachment_work(&mut self, owner: u64, work: Work) {
        let Work::Prepare {
            ticket,
            source,
            cancel,
        } = work
        else {
            return;
        };
        let job = Job {
            owner: Owner::Home(owner, ticket),
            task: Task::Prepare(source),
            cancel,
            inbox: Arc::clone(&self.inbox),
            waker: self.cx.waker.clone(),
        };
        if !self.attach_send(job) {
            self.home_attached(
                owner,
                ticket,
                Step::Prepared(Err("Could not start the image worker".into())),
            );
        }
        self.again = true;
    }

    pub(crate) fn files_dropped(
        &mut self,
        geometry: ev_ui::Geometry<'_>,
        target: Option<Id>,
        position: (f32, f32),
        paths: &[PathBuf],
    ) {
        if self.covered() {
            return;
        }
        let resource = self.resource_in(geometry, target).or_else(|| {
            self.presented_resource_at(geometry, ev_draw::geom::Point::new(position.0, position.1))
        });
        if let Some(resource) = resource {
            if let crate::panes::Resource::Page(serial) = resource
                && self.pages.kind(serial) == Some(crate::pages::Page::Home)
            {
                self.home_files(paths);
            } else if let crate::panes::Resource::Page(serial) = resource
                && let Some(pending) = self.pending_starts.get_mut(&serial)
            {
                if pending.confirming_discard() {
                    return;
                }
                let owner = pending.owner;
                let (work, skipped) = pending.images.drop_files(paths);
                for work in work {
                    self.local_attachment_work(owner, work);
                }
                if skipped {
                    self.notify(NOT_IMAGES.to_owned());
                }
            } else if let Some(index) = self
                .resource_owner(resource)
                .and_then(|key| self.tabs.find(key))
            {
                self.attach_files_at(index, paths);
            }
        }
    }

    fn home_files(&mut self, paths: &[PathBuf]) {
        if self.start.as_ref().is_some_and(crate::start::Start::busy) {
            return;
        }
        let (work, skipped) = self.home_images.drop_files(paths);
        self.home_image_notice = skipped.then(|| NOT_IMAGES.to_owned());
        for work in work {
            self.home_work(work);
        }
    }

    pub(crate) fn home_attached(&mut self, owner: u64, ticket: u64, step: Step) {
        self.attach_consumed += 1;
        if owner != self.home_owner {
            if let Some(pending) = self.pending_starts.values_mut().find(|p| p.owner == owner) {
                if let Step::Prepared(answer) = step {
                    let reply = pending.images.prepared(ticket, answer);
                    if let Some((chip, icon)) = reply.icon {
                        let _ = self.pictures.store().insert_rgba(
                            icon_key(chip),
                            icon.width,
                            icon.height,
                            icon.rgba,
                        );
                    }
                    self.again = true;
                }
                return;
            }
            let key = self
                .tabs
                .iter()
                .find(|tab| {
                    tab.data
                        .composer
                        .attach
                        .chips()
                        .iter()
                        .any(|c| c.ticket() == ticket)
                })
                .map(|tab| tab.key.clone());
            if let Some(key) = key {
                self.attached(&Asked { key, ticket }, step);
            }
            return;
        }
        let Step::Prepared(answer) = step else {
            return;
        };
        let reply = self.home_images.prepared(ticket, answer);
        self.home_reply(reply);
    }

    pub(crate) fn home_reply(&mut self, reply: crate::chrome::attach::Reply) {
        if let Some(say) = reply.say {
            self.home_image_notice = Some(say);
        }
        if let Some((chip, icon)) = reply.icon {
            let _ = self.pictures.store().insert_rgba(
                icon_key(chip),
                icon.width,
                icon.height,
                icon.rgba,
            );
        }
        self.again = true;
    }

    /// An image was pasted into the box of the active session.
    pub(crate) fn attach_paste_at(&mut self, tab_index: usize, image: ev_host::ClipboardImage) {
        let Some(tab) = self.tabs.get_mut(tab_index) else {
            return;
        };
        let work = tab.data.composer.attach.paste(image);
        let key = tab.key.clone();
        tab.data.composer.dismiss();
        self.attach_start(&key, work);
        self.again = true;
    }

    /// Files were dropped on the window: the images among them attach to
    /// the active session; the rest are skipped, and the box says so.
    pub(crate) fn attach_files_at(&mut self, tab_index: usize, paths: &[PathBuf]) {
        // a page over the conversation hides the session's box
        if self.covered() {
            return;
        }
        let Some(tab) = self.tabs.get_mut(tab_index) else {
            return;
        };
        if tab.data.facts().closed {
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

    /// Carries out what the reader did with images in a frame.
    pub(crate) fn chips_outcome_at(
        &mut self,
        tab_index: usize,
        out: &crate::chrome::composer::Outcome,
    ) {
        for image in &out.pasted {
            self.attach_paste_at(tab_index, image.clone());
        }
        if let Some(chip) = out.chips.retry {
            self.retry_attachment_at(tab_index, chip);
        }
        if let Some(chip) = out.chips.remove {
            self.remove_attachment_at(tab_index, chip);
        }
        if let Some(chip) = out.chips.annotate {
            self.begin_attachment_canvas(tab_index, chip);
        }
    }

    /// Tries a failed image of the active session again.
    pub fn retry_attachment(&mut self, chip: u64) {
        let Some(tab_index) = self.tabs.active() else {
            return;
        };
        self.retry_attachment_at(tab_index, chip);
    }

    pub(crate) fn retry_attachment_at(&mut self, tab_index: usize, chip: u64) {
        let Some(tab) = self.tabs.get_mut(tab_index) else {
            return;
        };
        let key = tab.key.clone();
        if let Some(work) = tab.data.composer.retry_chip(chip) {
            tab.data.composer.dismiss();
            self.attach_start(&key, work);
        }
        self.again = true;
    }

    /// Removes an image of the active session from above the box.
    pub fn remove_attachment(&mut self, chip: u64) {
        let Some(tab_index) = self.tabs.active() else {
            return;
        };
        self.remove_attachment_at(tab_index, chip);
    }

    pub(crate) fn remove_attachment_at(&mut self, tab_index: usize, chip: u64) {
        let Some(tab) = self.tabs.get_mut(tab_index) else {
            return;
        };
        tab.data.composer.remove_chip(chip);
        tab.data.composer.dismiss();
        self.forget_icons();
        self.again = true;
    }

    /// Puts chips in the active session's box without any work behind
    /// them (a showcase pose, a steady state for the allocation test):
    /// each has a name, a state and whether it has a picture, a gradient
    /// made here.
    pub fn stage_chips(&mut self, chips: &[(&str, crate::chrome::attach::State, bool)]) {
        let owner = self
            .tabs
            .active_tab()
            .map(|tab| self.wiring.hub().submit_binding(&tab.key));
        let Some(tab) = self.tabs.active_tab_mut() else {
            return;
        };
        let mut pictures = Vec::new();
        for (at, (name, state, icon)) in chips.iter().enumerate() {
            let id = tab.data.composer.attach.stage(name, state.clone(), *icon);
            if let Some(owner) = &owner {
                tab.data.composer.attach.bind_staged(id, owner.clone());
            }
            if *icon {
                pictures.push((id, at));
            }
        }
        for (id, at) in pictures {
            let shade = u8::try_from(60 + at * 50).unwrap_or(255);
            let rgba: Vec<u8> = (0..40u32 * 40)
                .flat_map(|p| {
                    let (x, y) = (p % 40, p / 40);
                    [
                        u8::try_from(x * 6).unwrap_or(255),
                        u8::try_from(y * 6).unwrap_or(255),
                        shade,
                        255,
                    ]
                })
                .collect();
            let _ = self
                .pictures
                .store()
                .insert_rgba(icon_key(id), 40, 40, rgba);
        }
        self.again = true;
    }

    /// A tab's box goes away: its chips' work is cancelled and their
    /// thumbnails leave the image store.
    pub(crate) fn drop_chips(&mut self, tab: &mut crate::feed::FeedTab) {
        tab.composer.attach.dispose();
        for chip in tab.composer.attach.take_gone() {
            self.pictures.store().remove(icon_key(chip));
        }
    }

    pub(crate) fn drop_pending_chips(&self, images: &mut crate::chrome::attach::Attachments) {
        images.dispose();
        for chip in images.take_gone() {
            self.pictures.store().remove(icon_key(chip));
        }
    }

    /// Takes the thumbnails of the chips that went out of the image store.
    pub(crate) fn forget_icons(&mut self) {
        for pending in self.pending_starts.values_mut() {
            for chip in pending.images.take_gone() {
                self.pictures.store().remove(icon_key(chip));
            }
        }
        for chip in self.home_images.take_gone() {
            self.pictures.store().remove(icon_key(chip));
        }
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
    pub(crate) fn attach_start(&mut self, key: &SessionKey, work: Work) {
        let binding = self.wiring.hub().submit_binding(key);
        self.attach_start_bound(key, work, binding);
    }

    /// Uses the owner already selected by a create handoff.
    pub(crate) fn attach_start_bound(
        &mut self,
        key: &SessionKey,
        work: Work,
        binding: ev_live::SubmitBinding,
    ) {
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        match work {
            Work::Prepare {
                ticket,
                source,
                cancel,
            } => {
                if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.key == *key) {
                    tab.data
                        .composer
                        .attach
                        .bind_upload(ticket, binding.clone());
                }
                let job = Job {
                    owner: Owner::Session(Asked {
                        key: key.clone(),
                        ticket,
                    }),
                    task: Task::Prepare(source),
                    cancel,
                    inbox: Arc::clone(&inbox),
                    waker: waker.clone(),
                };
                if !self.attach_send(job) {
                    // no worker (a thread could not start): the chip fails
                    // and says so, and a retry tries again
                    let asked = Asked {
                        key: key.clone(),
                        ticket,
                    };
                    let why = "Could not start the image worker".to_owned();
                    inbox.push(Mail::Attach(asked, Step::Prepared(Err(why))), &waker);
                }
            }
            Work::Check {
                ticket,
                path,
                cancel,
            } => {
                let job = Job {
                    owner: Owner::Session(Asked {
                        key: key.clone(),
                        ticket,
                    }),
                    task: Task::Check(path),
                    cancel,
                    inbox: Arc::clone(&inbox),
                    waker: waker.clone(),
                };
                if !self.attach_send(job) {
                    // no worker: the file is unknown, so the chip keeps
                    // what it can be tried with, and a retry reads it
                    let asked = Asked {
                        key: key.clone(),
                        ticket,
                    };
                    inbox.push(Mail::Attach(asked, Step::Checked(true)), &waker);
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
                if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.key == *key) {
                    tab.data
                        .composer
                        .attach
                        .bind_upload(ticket, binding.clone());
                }
                self.wiring.hub().upload_bound(
                    key,
                    image,
                    binding,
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

    /// Hands a job to the worker, starting it when needed. Whether it
    /// took the job.
    fn attach_send(&mut self, job: Job) -> bool {
        if self.attach_worker.is_none() {
            self.attach_worker = spawn_worker();
        }
        let sent = self.attach_worker.as_ref().map(|tx| tx.send(job));
        if !matches!(sent, Some(Ok(()))) {
            self.attach_worker = None;
            return false;
        }
        true
    }

    /// Starts the file checks of the chips a tab was opened with.
    pub(crate) fn start_checks(&mut self, key: &SessionKey) {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.key == *key) else {
            return;
        };
        let checks = tab.data.composer.attach.take_checks();
        for work in checks {
            self.attach_start(key, work);
        }
    }

    /// An answer came back for a chip of `asked.key`'s composer.
    pub(crate) fn attached(&mut self, asked: &Asked, step: Step) {
        self.attach_consumed += 1;
        let Some(at) = self.tabs.iter().position(|tab| tab.key == asked.key) else {
            return;
        };
        let owner = self.wiring.hub().submit_binding(&asked.key);
        let tab = self.tabs.iter_mut().nth(at).expect("a tab at its position");
        let chips = &mut tab.data.composer.attach;
        let mut preparation_binding = None;
        let reply = match step {
            Step::Prepared(answer) => {
                let (reply, binding) = chips.prepared_for_owner(asked.ticket, answer, &owner);
                preparation_binding = binding;
                reply
            }
            Step::Checked(readable) => chips.checked(asked.ticket, readable),
            Step::Progress(percent) => {
                chips.progress(asked.ticket, percent);
                self.again = true;
                return;
            }
            Step::Uploaded(answer) => {
                let answer = match answer {
                    Ok(attachment) if !chips.upload_owner_matches(asked.ticket, &owner) => {
                        Err(ev_live::UploadError::Failed {
                            name: attachment.name.into(),
                            reason: "The session owner changed; retry the image.".into(),
                        })
                    }
                    other => other,
                };
                chips.uploaded(asked.ticket, answer)
            }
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
        if let Some(work) = reply.work
            && let Some(binding) = preparation_binding
        {
            self.attach_start_bound(&asked.key, work, binding);
        }
        self.again = true;
    }
}

impl Desk {
    pub(crate) fn paint_home_chips(&self, cx: &mut ev_ui::PaintCx) {
        if !self.home_visible() {
            return;
        }
        for thumb in &self.home_thumbs {
            let Some(rect) = cx.rect(thumb.node) else {
                continue;
            };
            let clip = rect.intersect(cx.clip(thumb.node).unwrap_or_default());
            if clip.is_empty() {
                continue;
            }
            let slot = cx.frame().slot(ev_draw::frame::Slot::new(
                ev_draw::geom::Point::default(),
                clip,
                1.0,
            ));
            cx.frame().image(
                ev_draw::image::ImageDraw::new(rect, icon_key(thumb.chip))
                    .radius(crate::chrome::chips::THUMB_RADIUS)
                    .opacity(if thumb.dim { 0.45 } else { 1.0 }),
                slot,
            );
        }
    }

    /// Draws the thumbnails of the active session's chips into the
    /// nodes the frame reserved, dimmed while a chip prepares or uploads.
    pub(crate) fn paint_chips_at(&mut self, cx: &mut ev_ui::PaintCx, tab_index: usize) {
        use ev_draw::frame::Slot;
        use ev_draw::geom::Point;
        use ev_draw::image::ImageDraw;
        if self.covered() {
            return;
        }
        let Some(tab) = self.tabs.get(tab_index) else {
            return;
        };
        let thumbs = &tab.data.composer.thumbs;
        if thumbs.is_empty() {
            return;
        }
        for thumb in thumbs {
            let Some(rect) = cx.rect(thumb.node) else {
                continue;
            };
            let clip = rect.intersect(cx.clip(thumb.node).unwrap_or_default());
            if clip.is_empty() {
                continue;
            }
            let slot = cx.frame().slot(Slot::new(Point::default(), clip, 1.0));
            let draw = ImageDraw::new(rect, icon_key(thumb.chip))
                .radius(crate::chrome::chips::THUMB_RADIUS)
                .opacity(if thumb.dim { 0.45 } else { 1.0 });
            cx.frame().image(draw, slot);
        }
    }
}
