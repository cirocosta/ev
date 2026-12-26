//! The images attached to the next message: the chips above the box.
//!
//! See `docs/desk.md#attachments`. An image comes from a paste
//! (named `Screenshot 1`, `Screenshot 2`, ...) or from a
//! dropped file. It is prepared (decoded, scaled to 2048 pixels on its
//! longer side, encoded to fit 8 MiB: `ev_raster::prepare`), then
//! uploaded to the session's server with its progress, and is ready.
//!
//! This is a model with no thread and no hub: it says what work to do
//! ([`Work`]) and takes the answers ([`Attachments::prepared`],
//! [`Attachments::progress`], [`Attachments::uploaded`]). The window
//! runs the work off the UI thread (`crate::attach_ops`).
//!
//! **Tickets.** Every step of a chip that waits for another thread has a
//! ticket, unique in the process. An answer carries the ticket of the
//! step that asked; a chip that was removed, or that asked again (a
//! retry), no longer has that ticket, and the answer is dropped.
//!
//! **Sending.** [`Attachments::ready`] is the old `ready()`: the
//! attachments of the next message, or why it cannot go yet, in the old
//! viewer's words.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use ev_live::{SubmitBinding, UploadError};
use ev_protocol::Attachment;
use ev_raster::prepare::{self, Prepared};

use crate::feed::paint::fmt;
use crate::record::workbench::SavedChip;

/// What the box says for a file that is not an image.
pub const NOT_IMAGES: &str = "Only images can be attached";

/// The largest file read for an image. The old viewer read any size; a
/// file past this is refused instead of read whole into memory.
pub const MAX_FILE: u64 = 64 << 20;

/// A ticket no other step of any chip has.
fn ticket() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Where an image comes from, kept for a retry.
#[derive(Clone, Debug)]
pub enum Source {
    Bytes(Arc<Vec<u8>>),
    /// The clipboard's data object, copied by the worker.
    Pasted(ev_host::ClipboardImage),
    Path(PathBuf),
    /// Nothing to read again: the image came from a previous run and its
    /// file is gone, or it was pasted.
    Lost,
}

/// How far a chip is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Read, decoded and scaled on a worker.
    Preparing,
    /// A chip of the record whose file the worker is looking for: it
    /// settles to `Failed` with the answer.
    Checking,
    /// Prepared locally; no server holds this image yet.
    Local,
    /// The percent sent.
    Uploading(u8),
    /// The server holds it.
    Ready(Attachment),
    /// Why it is not going.
    Failed(String),
}

/// One image above the box.
#[derive(Debug)]
pub struct Chip {
    /// Names the chip for the window's controls; fixed for its life.
    pub id: u64,
    pub name: String,
    /// The edit button's accessible name, prepared with the visible name.
    pub(super) edit_label: String,
    pub state: State,
    /// What the chip says besides the name: `Preparing`, `37%`, the size,
    /// or `Failed`. Made when the state changes, not every frame.
    pub detail: String,
    /// The chip has a thumbnail in the image store, under `icon_key`.
    pub icon: bool,
    /// The ticket of the step in flight.
    ticket: u64,
    source: Source,
    prepared: Option<Arc<Prepared>>,
    owner: Option<SubmitBinding>,
    saved_incarnation: Option<String>,
    /// Set when the chip goes: a worker that has not begun skips it.
    cancel: Arc<AtomicBool>,
}

/// The ready attachment version a canvas may replace.
pub(crate) struct ReadyImage {
    pub(crate) id: u64,
    ticket: u64,
    reference: String,
}

impl ReadyImage {
    fn matches(&self, chip: &Chip) -> bool {
        chip.id == self.id
            && chip.ticket == self.ticket
            && matches!(&chip.state, State::Ready(attachment) if attachment.reference == self.reference)
    }
}

/// What the window must do off the UI thread.
pub enum Work {
    /// Read, decode, scale and encode `source`, then answer with
    /// [`Attachments::prepared`].
    Prepare {
        ticket: u64,
        source: Source,
        cancel: Arc<AtomicBool>,
    },
    /// Look for the file of a restored chip, then answer with
    /// [`Attachments::checked`].
    Check {
        ticket: u64,
        path: PathBuf,
        cancel: Arc<AtomicBool>,
    },
    /// Upload `prepared`, then answer with [`Attachments::progress`] and
    /// [`Attachments::uploaded`].
    Upload {
        ticket: u64,
        name: String,
        prepared: Arc<Prepared>,
    },
}

/// What an answer changed besides the chip.
#[derive(Default)]
pub struct Reply {
    /// The upload to start now.
    pub work: Option<Work>,
    /// The thumbnail the chip now has: its id and pixels.
    pub icon: Option<(u64, ev_raster::Raster)>,
    /// A line for the box.
    pub say: Option<String>,
}

/// The chips of one composer.
#[derive(Default, Debug)]
pub struct Attachments {
    chips: Vec<Chip>,
    /// Counts pasted images: `Screenshot N`.
    pasted: u32,
    /// Chips that went, whose thumbnails the window forgets.
    gone: Vec<u64>,
    /// File checks of restored chips, not started yet: the window takes
    /// them with [`Attachments::take_checks`].
    checks: Vec<u64>,
    /// Rises when what the record keeps of the chips changes (a chip
    /// added, removed or ready): not with progress or a failure, which
    /// the record does not hold.
    saved_revision: u64,
    /// Last follow publication checked for a matching restored image.
    restore_checked: Option<u64>,
    /// Changes when a reader changes the draft's images, excluding work progress.
    content_revision: u64,
    local: bool,
    /// The draft can move to another session, which has none of these
    /// images: their pixels stay until the chips go.
    keeps_pixels: bool,
}

/// The exact local chip version an annotation may replace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LocalImage {
    pub id: u64,
    ticket: u64,
}

impl Attachments {
    pub(crate) fn local() -> Self {
        Self {
            local: true,
            ..Self::default()
        }
    }

    pub(crate) fn local_image(&self, id: u64) -> Option<(LocalImage, Arc<Prepared>)> {
        let chip = self
            .chips
            .iter()
            .find(|c| c.id == id && c.state == State::Local)?;
        Some((
            LocalImage {
                id,
                ticket: chip.ticket,
            },
            chip.prepared.clone()?,
        ))
    }

    pub(crate) fn still_local(&self, original: &LocalImage) -> bool {
        self.chips
            .iter()
            .any(|c| c.id == original.id && c.ticket == original.ticket && c.state == State::Local)
    }

    pub(crate) fn replace_local(
        &mut self,
        original: &LocalImage,
        prepared: Arc<Prepared>,
    ) -> Reply {
        if !self.still_local(original) {
            return Reply::default();
        }
        let chip = self.chip_mut(original.id);
        chip.name = std::path::Path::new(&chip.name)
            .with_extension("png")
            .to_string_lossy()
            .into_owned();
        chip.edit_label = format!("Edit image {}", chip.name);
        // after a restart the original file cannot restore the annotated pixels
        chip.source = Source::Lost;
        chip.ticket = ticket();
        chip.state = State::Preparing;
        let ticket = chip.ticket;
        let reply = self.prepared(ticket, Ok(prepared));
        self.saved_revision += 1;
        self.content_revision += 1;
        reply
    }

    pub(crate) fn start_uploads(&mut self, binding: &SubmitBinding) -> Vec<Work> {
        let all = self.ready_ids();
        self.start_uploads_of(&all, binding)
    }

    /// Starts the uploads of the chips `ids`; the rest stay on this machine.
    pub(crate) fn start_uploads_of(&mut self, ids: &[u64], binding: &SubmitBinding) -> Vec<Work> {
        self.local = false;
        self.chips
            .iter_mut()
            .filter(|chip| ids.contains(&chip.id))
            .filter_map(|chip| {
                // A Home worker can finish after the composer has moved to the tab.
                if chip.state == State::Preparing
                    && chip
                        .owner
                        .as_ref()
                        .and_then(SubmitBinding::incarnation)
                        .is_none()
                {
                    chip.bind(binding.clone());
                }
                (chip.state == State::Local)
                    .then(|| chip.upload(chip.prepared.clone().expect("local pixels")))
            })
            .collect()
    }

    pub(crate) fn keep_pixels(&mut self) {
        self.keeps_pixels = true;
    }

    /// Forgets the session that holds the images: the box moved to another.
    /// Returns the work that reads again what has to be read.
    pub(crate) fn disown(&mut self) -> Vec<Work> {
        self.local = true;
        self.restore_checked = None;
        let mut work = Vec::new();
        for chip in &mut self.chips {
            // an answer for the old session must not land here
            chip.ticket = ticket();
            chip.owner = None;
            chip.saved_incarnation = None;
            if matches!(chip.state, State::Failed(_)) {
                continue;
            }
            if chip.state == State::Checking {
                self.checks.push(chip.id);
            } else if let Some(prepared) = &chip.prepared {
                chip.detail = fmt::bytes(prepared.bytes.len() as u64);
                chip.state = State::Local;
            } else if matches!(chip.source, Source::Lost) {
                chip.fail(
                    "This image stayed with the earlier session. Remove it and attach it again."
                        .into(),
                );
            } else {
                chip.state = State::Preparing;
                "Preparing".clone_into(&mut chip.detail);
                work.push(Work::Prepare {
                    ticket: chip.ticket,
                    source: chip.source.clone(),
                    cancel: Arc::clone(&chip.cancel),
                });
            }
        }
        self.saved_revision += 1;
        work
    }

    pub fn chips(&self) -> &[Chip] {
        &self.chips
    }

    pub fn is_empty(&self) -> bool {
        self.chips.is_empty()
    }

    /// See `saved_revision`.
    pub fn saved_revision(&self) -> u64 {
        self.saved_revision
    }

    pub(crate) fn has_lost_selection(&self) -> bool {
        self.chips
            .iter()
            .any(|c| matches!(c.source, Source::Lost) && c.prepared.is_none())
    }

    pub(crate) fn content_revision(&self) -> u64 {
        self.content_revision
    }

    pub(crate) fn ready_drawing(&mut self, attachment: Attachment, owner: SubmitBinding) {
        let name = attachment.name.clone();
        let id = self.stage(&name, State::Ready(attachment), false);
        let chip = self.chip_mut(id);
        chip.bind(owner);
    }

    pub(crate) fn ready_image(&self, id: u64) -> Option<(&Attachment, ReadyImage)> {
        let chip = self.chips.iter().find(|chip| chip.id == id)?;
        let attachment = chip.annotatable()?;
        Some((
            attachment,
            ReadyImage {
                id,
                ticket: chip.ticket,
                reference: attachment.reference.clone(),
            },
        ))
    }

    pub(crate) fn still_ready(&self, original: &ReadyImage) -> bool {
        self.chips.iter().any(|chip| original.matches(chip))
    }

    pub(crate) fn replace_image(
        &mut self,
        original: &ReadyImage,
        attachment: Attachment,
        owner: SubmitBinding,
    ) -> Option<&mut Chip> {
        let chip = self.chips.iter_mut().find(|chip| original.matches(chip))?;
        chip.bind(owner);
        chip.detail = fmt::bytes(attachment.size);
        chip.state = State::Ready(attachment);
        chip.ticket = ticket();
        chip.icon = false;
        chip.source = Source::Lost;
        self.saved_revision += 1;
        self.content_revision += 1;
        Some(chip)
    }

    /// Adds a chip in `state` with no work behind it: a pose of the
    /// showcase, and a steady state for the allocation test.
    pub fn stage(&mut self, name: &str, state: State, icon: bool) -> u64 {
        let id = ticket();
        let detail = match &state {
            State::Preparing => "Preparing".to_owned(),
            State::Checking => "Checking".to_owned(),
            State::Local => "Ready to attach".to_owned(),
            State::Uploading(percent) => format!("{percent}%"),
            State::Ready(attachment) => fmt::bytes(attachment.size),
            State::Failed(_) => "Failed".to_owned(),
        };
        self.chips.push(Chip {
            id,
            name: name.to_owned(),
            edit_label: format!("Edit image {name}"),
            state,
            detail,
            icon,
            ticket: ticket(),
            source: Source::Bytes(Arc::default()),
            prepared: None,
            owner: None,
            saved_incarnation: None,
            cancel: Arc::default(),
        });
        self.saved_revision += 1;
        self.content_revision += 1;
        id
    }

    /// Keep a local path for explicit retry. A ready reference is tied to
    /// the session incarnation that accepted it.
    pub fn saved(&self) -> Vec<SavedChip> {
        self.chips
            .iter()
            .map(|chip| {
                let (attachment, incarnation) = match &chip.state {
                    State::Ready(attachment) => {
                        (Some(attachment.clone()), chip.saved_incarnation.clone())
                    }
                    _ => (None, None),
                };
                SavedChip {
                    name: chip.name.clone(),
                    attachment,
                    incarnation,
                    path: match &chip.source {
                        Source::Path(path) => Some(path.to_string_lossy().into_owned()),
                        _ => None,
                    },
                }
            })
            .collect()
    }

    /// Restores chips without uploading. A recorded ready reference is usable
    /// only when its saved incarnation matches the current live owner. Older
    /// records without owner proof need an explicit retry or reattachment.
    /// A chip with a file is `Checking` until the worker, which
    /// the window starts from [`Attachments::take_checks`], says whether
    /// the file is still there ([`Attachments::checked`]): the UI thread
    /// never probes the path. Returns the line for the box naming what
    /// did not come back whole.
    pub fn restore(&mut self, saved: &[SavedChip]) -> String {
        let mut unfinished = Vec::new();
        let mut gone = false;
        for item in saved {
            if let Some(attachment) = &item.attachment {
                if let Some(incarnation) =
                    item.incarnation.as_deref().filter(|s| !s.trim().is_empty())
                {
                    let id = self.stage(&item.name, State::Ready(attachment.clone()), false);
                    self.restore_checked = None;
                    let chip = self.chip_mut(id);
                    chip.saved_incarnation = Some(incarnation.to_owned());
                    chip.source = item
                        .path
                        .as_ref()
                        .map_or(Source::Lost, |path| Source::Path(PathBuf::from(path)));
                    continue;
                }
                if item.path.is_none() {
                    unfinished.push(item.name.as_str());
                    gone = true;
                    let id = self.stage(
                        &item.name,
                        State::Failed(
                            "Saved image has no verified owner. Remove it and attach it again."
                                .into(),
                        ),
                        false,
                    );
                    let chip = self.chip_mut(id);
                    chip.source = Source::Lost;
                    continue;
                }
            }
            unfinished.push(item.name.as_str());
            let Some(path) = item.path.as_deref().map(PathBuf::from) else {
                gone = true;
                let why = "Upload interrupted. Remove this selection and select the file again.";
                let id = self.stage(&item.name, State::Failed(why.to_owned()), false);
                self.chip_mut(id).source = Source::Lost;
                continue;
            };
            let id = self.stage(&item.name, State::Checking, false);
            self.chip_mut(id).source = Source::Path(path);
            self.checks.push(id);
        }
        if unfinished.is_empty() {
            return String::new();
        }
        // the old viewer's words when nothing can be tried again; a file
        // found missing later replaces this line
        let tail = if gone {
            "Select these files again to attach them."
        } else {
            "Retry them or remove them."
        };
        format!("Uploads interrupted: {}. {tail}", unfinished.join(", "))
    }

    fn chip_mut(&mut self, id: u64) -> &mut Chip {
        self.chips
            .iter_mut()
            .find(|c| c.id == id)
            .expect("a chip just staged")
    }

    /// The file checks restore asked for, to start off the UI thread.
    pub fn take_checks(&mut self) -> Vec<Work> {
        std::mem::take(&mut self.checks)
            .into_iter()
            .filter_map(|id| {
                let chip = self.chips.iter().find(|c| c.id == id)?;
                let Source::Path(path) = &chip.source else {
                    return None;
                };
                Some(Work::Check {
                    ticket: chip.ticket,
                    path: path.clone(),
                    cancel: Arc::clone(&chip.cancel),
                })
            })
            .collect()
    }

    /// The worker looked for the file of the step `ticket`. A chip that
    /// was removed no longer has the ticket: the answer is dropped.
    pub fn checked(&mut self, ticket: u64, readable: bool) -> Reply {
        let mut reply = Reply::default();
        let Some(chip) = self.by_ticket(ticket) else {
            return reply;
        };
        if chip.state != State::Checking {
            return reply;
        }
        if readable {
            chip.fail("Upload interrupted. Retry it or remove it.".to_owned());
        } else {
            chip.source = Source::Lost;
            chip.fail(
                "Upload interrupted and its file is gone. Remove this selection and select the file again."
                    .to_owned(),
            );
            reply.say = Some(format!(
                "Uploads interrupted: {}. Select these files again to attach them.",
                chip.name
            ));
        }
        reply
    }

    /// The ids of chips removed since the last call: their thumbnails
    /// leave the image store.
    pub fn take_gone(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.gone)
    }

    fn add(&mut self, name: String, source: Source) -> Work {
        let (id, ticket) = (ticket(), ticket());
        let cancel = Arc::new(AtomicBool::new(false));
        self.chips.push(Chip {
            id,
            edit_label: format!("Edit image {name}"),
            name,
            state: State::Preparing,
            detail: "Preparing".to_owned(),
            icon: false,
            ticket,
            source: source.clone(),
            prepared: None,
            owner: None,
            saved_incarnation: None,
            cancel: Arc::clone(&cancel),
        });
        self.saved_revision += 1;
        self.content_revision += 1;
        Work::Prepare {
            ticket,
            source,
            cancel,
        }
    }

    /// An image from the clipboard: a chip named `Screenshot N`.
    pub fn paste(&mut self, image: ev_host::ClipboardImage) -> Work {
        self.pasted += 1;
        let name = format!("Screenshot {}", self.pasted);
        self.add(name, Source::Pasted(image))
    }

    /// Image files dropped: a chip for each, and whether any was skipped
    /// because it is not an image.
    pub fn drop_files(&mut self, paths: &[PathBuf]) -> (Vec<Work>, bool) {
        let mut skipped = false;
        let mut work = Vec::new();
        for path in paths {
            if !prepare::is_image_path(path) {
                skipped = true;
                continue;
            }
            let name = path
                .file_name()
                .map_or_else(|| "image".to_owned(), |n| n.to_string_lossy().into_owned());
            work.push(self.add(name, Source::Path(path.clone())));
        }
        (work, skipped)
    }

    fn by_ticket(&mut self, ticket: u64) -> Option<&mut Chip> {
        self.chips.iter_mut().find(|c| c.ticket == ticket)
    }

    /// The worker prepared the image of the step `ticket`, or could not.
    pub fn prepared(&mut self, ticket: u64, answer: Result<Arc<Prepared>, String>) -> Reply {
        let mut reply = Reply::default();
        let local = self.local;
        let Some(chip) = self.by_ticket(ticket) else {
            return reply;
        };
        if chip.state != State::Preparing {
            return reply;
        }
        match answer {
            Ok(prepared) => {
                chip.icon = true;
                // what was read is no longer needed: a retry uploads
                // `prepared`. A file's path is kept for the record.
                if !matches!(chip.source, Source::Path(_)) {
                    chip.source = Source::Lost;
                }
                reply.icon = Some((chip.id, prepared.icon.clone()));
                chip.prepared = Some(Arc::clone(&prepared));
                if local {
                    chip.state = State::Local;
                    chip.detail = fmt::bytes(prepared.bytes.len() as u64);
                } else {
                    reply.work = Some(chip.upload(prepared));
                }
            }
            Err(why) => {
                chip.fail(why.clone());
                reply.say = Some(why);
            }
        }
        reply
    }

    pub(crate) fn bind_staged(&mut self, id: u64, owner: SubmitBinding) {
        self.chip_mut(id).bind(owner);
    }

    pub(crate) fn bind_upload(&mut self, ticket: u64, owner: SubmitBinding) {
        if let Some(chip) = self.by_ticket(ticket) {
            chip.bind(owner);
        }
    }

    /// Check once per restore or follow publication, even in hidden tabs.
    /// Unrelated publications need no binding or follow-map lock.
    pub(crate) fn reconcile_restored(
        &mut self,
        hub: &ev_live::Hub,
        key: &ev_live::SessionKey,
        slot: &ev_live::Slot<ev_live::SessionSnap>,
    ) {
        if self.chips.is_empty() {
            return;
        }
        let generation = slot.generation();
        if self.restore_checked == Some(generation) {
            return;
        }
        self.restore_checked = Some(generation);
        let mut waiting = self
            .chips
            .iter_mut()
            .filter(|chip| {
                chip.owner.is_none()
                    && chip.saved_incarnation.is_some()
                    && matches!(chip.state, State::Ready(_))
            })
            .peekable();
        if waiting.peek().is_none() {
            return;
        }
        let snap = slot.load();
        if let Some(life) = snap.live_incarnation() {
            let mut owner = None;
            for chip in waiting.filter(|chip| chip.saved_incarnation.as_deref() == Some(life)) {
                let binding = owner.get_or_insert_with(|| hub.submit_binding(key));
                if !binding.observed(&snap) || !binding.matches_live_incarnation(life) {
                    break;
                }
                chip.owner = Some(binding.clone());
            }
        }
        hub.retire(snap);
    }

    pub(crate) fn prepared_for_owner(
        &mut self,
        ticket: u64,
        answer: Result<Arc<Prepared>, String>,
        current: &SubmitBinding,
    ) -> (Reply, Option<SubmitBinding>) {
        let original = self
            .chips
            .iter()
            .find(|chip| chip.ticket == ticket)
            .and_then(|chip| chip.owner.clone());
        let mut reply = self.prepared(ticket, answer);
        if let Some(Work::Upload { ticket, name, .. }) = &reply.work
            && original
                .as_ref()
                .is_none_or(|binding| !binding.same_owner(current))
        {
            let failed = self.uploaded(
                *ticket,
                Err(UploadError::Failed {
                    name: name.as_str().into(),
                    reason: "The session owner changed; retry the image.".into(),
                }),
            );
            reply.work = None;
            reply.say = failed.say;
            return (reply, None);
        }
        (reply, original)
    }

    pub(crate) fn upload_owner_matches(&self, ticket: u64, owner: &SubmitBinding) -> bool {
        self.chips
            .iter()
            .find(|chip| chip.ticket == ticket)
            .and_then(|chip| chip.owner.as_ref())
            .is_some_and(|binding| binding.same_owner(owner))
    }

    fn verify_owner(chip: &mut Chip, owner: &SubmitBinding) -> Result<(), String> {
        if chip.owner.is_none()
            && let Some(expected) = chip.saved_incarnation.as_deref()
        {
            match owner.incarnation() {
                None => {
                    return Err(
                        "Wait for the session to reconnect before using saved images.".into(),
                    );
                }
                Some(actual) if actual == expected => {
                    if !owner.matches_live_incarnation(expected) {
                        return Err(
                            "Wait for the session to reconnect before using saved images.".into(),
                        );
                    }
                    chip.owner = Some(owner.clone());
                }
                Some(_) => {}
            }
        }
        if chip
            .owner
            .as_ref()
            .is_some_and(|binding| binding.same_owner(owner))
        {
            return Ok(());
        }
        let why = if chip.can_retry() {
            "The session owner changed; retry or remove this image."
        } else {
            "The saved image owner cannot be verified; remove it and attach it again."
        };
        chip.fail(why.into());
        Err(why.into())
    }

    /// The attachments of chips `ids`, all of `owner`, or why they cannot
    /// go yet.
    pub(crate) fn ready_of(
        &mut self,
        ids: &[u64],
        owner: &SubmitBinding,
    ) -> Result<Vec<Attachment>, String> {
        let attachments = Self::ready_among(self.chips.iter().filter(|c| ids.contains(&c.id)))?;
        for chip in self.chips.iter_mut().filter(|c| ids.contains(&c.id)) {
            if let Err(error) = Self::verify_owner(chip, owner) {
                if matches!(chip.state, State::Failed(_)) {
                    self.saved_revision += 1;
                }
                return Err(error);
            }
        }
        Ok(attachments)
    }

    pub(crate) fn verify_ready_image(
        &mut self,
        id: u64,
        owner: &SubmitBinding,
    ) -> Result<(), String> {
        let chip = self
            .chips
            .iter_mut()
            .find(|chip| chip.id == id)
            .ok_or("Image no longer exists.")?;
        if !matches!(chip.state, State::Ready(_)) {
            return Err("Image is not ready.".into());
        }
        let result = Self::verify_owner(chip, owner);
        if result.is_err() && matches!(chip.state, State::Failed(_)) {
            self.saved_revision += 1;
        }
        result
    }

    /// The upload of the step `ticket` sent `percent` of the image.
    pub fn progress(&mut self, ticket: u64, percent: u8) {
        if let Some(chip) = self.by_ticket(ticket)
            && matches!(chip.state, State::Uploading(_))
            && chip.state != State::Uploading(percent)
        {
            chip.state = State::Uploading(percent);
            // written into the text the chip has: no new string
            chip.detail.clear();
            let _ = write!(chip.detail, "{percent}%");
        }
    }

    /// The upload of the step `ticket` ended. Returns the line for the
    /// box when it failed.
    pub fn uploaded(&mut self, ticket: u64, answer: Result<Attachment, UploadError>) -> Reply {
        let mut reply = Reply::default();
        let keeps_pixels = self.keeps_pixels;
        let Some(chip) = self.by_ticket(ticket) else {
            return reply;
        };
        let ready = answer.is_ok();
        match answer {
            Ok(mut attachment) => {
                attachment.name.clone_from(&chip.name);
                chip.detail = fmt::bytes(attachment.size);
                // A completed upload only needs the server reference and thumbnail.
                if !keeps_pixels {
                    chip.prepared = None;
                }
                chip.state = State::Ready(attachment);
            }
            Err(error) => {
                // the old viewer's words (`attaching.rs:640`)
                let why = match &error {
                    UploadError::Unsupported { .. } => {
                        "this server takes no images; update ev there".to_owned()
                    }
                    UploadError::Failed { reason, .. } => reason.to_string(),
                };
                reply.say = Some(format!("Could not upload {}: {why}", chip.name));
                chip.fail(why);
            }
        }
        if ready {
            // the record keeps the attachment of a ready chip
            self.saved_revision += 1;
        }
        reply
    }

    /// Tries a failed chip again: from the upload when it was prepared,
    /// else from the start.
    pub fn retry(&mut self, id: u64) -> Option<Work> {
        let chip = self.chips.iter_mut().find(|c| c.id == id)?;
        if !matches!(chip.state, State::Failed(_)) || !chip.can_retry() {
            return None;
        }
        let work = if let Some(prepared) = chip.prepared.clone() {
            chip.upload(prepared)
        } else {
            chip.ticket = ticket();
            chip.state = State::Preparing;
            "Preparing".clone_into(&mut chip.detail);
            chip.cancel = Arc::new(AtomicBool::new(false));
            Work::Prepare {
                ticket: chip.ticket,
                source: chip.source.clone(),
                cancel: Arc::clone(&chip.cancel),
            }
        };
        // a retry may read a file whose contents have changed
        self.content_revision += 1;
        Some(work)
    }

    /// Removes a chip; what it waits for is dropped when it answers.
    pub fn remove(&mut self, id: u64) {
        if let Some(at) = self.chips.iter().position(|c| c.id == id) {
            let chip = self.chips.remove(at);
            chip.cancel.store(true, Ordering::Relaxed);
            self.gone.push(chip.id);
            self.saved_revision += 1;
            self.content_revision += 1;
        }
    }

    /// The session's box is going away (its tab closed, the data plane
    /// restarted): every chip's work is cancelled and its thumbnail is
    /// left for [`Attachments::take_gone`].
    pub fn dispose(&mut self) {
        for chip in self.chips.drain(..) {
            chip.cancel.store(true, Ordering::Relaxed);
            self.gone.push(chip.id);
        }
        self.saved_revision += 1;
        self.content_revision += 1;
    }

    /// Removes the chips of a message the server accepted. Chips added
    /// since stay.
    pub fn remove_sent(&mut self, ids: &[u64]) {
        for id in ids {
            self.remove(*id);
        }
    }

    /// The attachments of the next message, or why it cannot go yet, in
    /// the old viewer's words (`attaching.rs:246`).
    /// Why a message cannot take the chips `ids`: one failed, and only the
    /// reader can say what to do about it.
    pub(crate) fn refused(&self, ids: &[u64]) -> Option<String> {
        self.chips.iter().find_map(|chip| match &chip.state {
            State::Failed(why) if ids.contains(&chip.id) => Some(format!("{}: {why}", chip.name)),
            _ => None,
        })
    }

    pub fn ready(&self) -> Result<Vec<Attachment>, String> {
        Self::ready_among(self.chips.iter())
    }

    fn ready_among<'a>(chips: impl Iterator<Item = &'a Chip>) -> Result<Vec<Attachment>, String> {
        let mut ready = Vec::new();
        for chip in chips {
            match &chip.state {
                State::Ready(attachment) => ready.push(attachment.clone()),
                State::Failed(why) => {
                    if !chip.can_retry() {
                        return Err(format!("{}: {why}", chip.name));
                    }
                    return Err(format!(
                        "{} did not upload. Retry it or remove it.",
                        chip.name
                    ));
                }
                State::Local | State::Preparing | State::Uploading(_) => {
                    return Err(format!("{} is still uploading", chip.name));
                }
                State::Checking => {
                    return Err(format!("{} is still being checked", chip.name));
                }
            }
        }
        Ok(ready)
    }

    /// The ids of the chips `ready` would send.
    pub fn ready_ids(&self) -> Vec<u64> {
        self.chips.iter().map(|c| c.id).collect()
    }
}

impl Chip {
    // Remember the incarnation before the route can retire. Restoring a
    // saved reference still requires a matching live owner.
    fn bind(&mut self, owner: SubmitBinding) {
        self.saved_incarnation = owner.incarnation().map(str::to_owned);
        self.owner = Some(owner);
    }

    pub(crate) fn editable_image(&self) -> bool {
        matches!(&self.state, State::Ready(attachment)
            if matches!(attachment.mime.as_str(), "image/png" | "image/jpeg")
                && !attachment.reference.is_empty())
    }

    pub(crate) fn annotatable(&self) -> Option<&Attachment> {
        let State::Ready(attachment) = &self.state else {
            return None;
        };
        self.owner.as_ref().and_then(SubmitBinding::incarnation)?;
        self.editable_image().then_some(attachment)
    }

    /// The ticket of the step in flight: the answer to it carries this.
    pub fn ticket(&self) -> u64 {
        self.ticket
    }

    /// Whether trying again has anything to read from.
    pub fn can_retry(&self) -> bool {
        self.prepared.is_some() || !matches!(self.source, Source::Lost)
    }

    fn upload(&mut self, prepared: Arc<Prepared>) -> Work {
        self.ticket = ticket();
        self.state = State::Uploading(0);
        "0%".clone_into(&mut self.detail);
        Work::Upload {
            ticket: self.ticket,
            name: self.name.clone(),
            prepared,
        }
    }

    fn fail(&mut self, why: String) {
        self.state = State::Failed(why);
        "Failed".clone_into(&mut self.detail);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepared() -> Arc<Prepared> {
        Arc::new(Prepared {
            bytes: vec![1; 10].into(),
            mime: "image/png",
            icon: ev_raster::Raster {
                width: 1,
                height: 1,
                rgba: vec![0; 4],
                premultiplied: false,
            },
            width: 4,
            height: 3,
        })
    }

    fn attachment(size: u64) -> Attachment {
        Attachment {
            reference: "r".into(),
            name: "stored".into(),
            mime: "image/png".into(),
            size,
            width: 4,
            height: 3,
        }
    }

    fn ticket_of(work: &Work) -> u64 {
        match work {
            Work::Prepare { ticket, .. }
            | Work::Check { ticket, .. }
            | Work::Upload { ticket, .. } => *ticket,
        }
    }

    fn interrupted(name: &str, path: &str) -> SavedChip {
        SavedChip {
            name: name.to_owned(),
            attachment: None,
            path: Some(path.to_owned()),
            incarnation: None,
        }
    }

    #[test]
    fn legacy_ready_chips_require_explicit_recovery() {
        let mut chips = Attachments::default();
        let old = SavedChip {
            name: "lost.png".into(),
            attachment: Some(attachment(10)),
            path: None,
            incarnation: None,
        };
        let with_file = SavedChip {
            name: "file.png".into(),
            attachment: Some(attachment(10)),
            path: Some("/tmp/file.png".into()),
            incarnation: None,
        };
        chips.restore(&[old, with_file]);
        assert!(
            matches!(&chips.chips()[0].state, State::Failed(why) if why.contains("no verified owner"))
        );
        assert!(!chips.chips()[0].can_retry());
        assert_eq!(chips.chips()[1].state, State::Checking);
        let work = chips.take_checks();
        chips.checked(ticket_of(&work[0]), true);
        assert!(matches!(chips.chips()[1].state, State::Failed(_)));
        assert!(chips.chips()[1].can_retry());
    }

    #[test]
    fn saved_incarnation_survives_a_restore_before_first_use() {
        let mut chips = Attachments::default();
        let saved = SavedChip {
            name: "ready.png".into(),
            attachment: Some(attachment(10)),
            path: None,
            incarnation: Some("original".into()),
        };
        chips.restore(std::slice::from_ref(&saved));
        assert_eq!(chips.saved(), vec![saved]);
    }

    #[test]
    fn a_restored_file_chip_waits_for_the_worker_instead_of_probing() {
        // the manifest exists, the other path does not: both wait alike,
        // so nothing was read to tell them apart
        let here = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        let mut chips = Attachments::default();
        chips.restore(&[
            interrupted("here", here),
            interrupted("gone", "/no/such/file"),
        ]);
        assert!(chips.chips().iter().all(|c| c.state == State::Checking));
        let checks = chips.take_checks();
        assert_eq!(checks.len(), 2);
        assert!(chips.take_checks().is_empty());
        // the worker's answers settle them
        let (here_ticket, gone_ticket) = (ticket_of(&checks[0]), ticket_of(&checks[1]));
        assert!(chips.checked(here_ticket, true).say.is_none());
        let reply = chips.checked(gone_ticket, false);
        assert!(
            reply
                .say
                .is_some_and(|s| s.contains("Select these files again"))
        );
        let states: Vec<_> = chips
            .chips()
            .iter()
            .map(|c| (c.can_retry(), &c.state))
            .collect();
        assert!(matches!(states[0], (true, State::Failed(w)) if w.contains("Retry it")));
        assert!(matches!(states[1], (false, State::Failed(w)) if w.contains("is gone")));
    }

    #[test]
    fn the_answer_of_a_chip_that_was_removed_is_dropped() {
        let mut chips = Attachments::default();
        chips.restore(&[interrupted("a", "/x/a.png"), interrupted("b", "/x/b.png")]);
        let checks = chips.take_checks();
        let (a, b) = (ticket_of(&checks[0]), ticket_of(&checks[1]));
        let id = chips.chips()[0].id;
        chips.remove(id);
        let reply = chips.checked(a, false);
        assert!(reply.say.is_none(), "no line for a chip that is gone");
        // the chip that stayed is untouched by it, and has its own answer
        assert_eq!(chips.chips().len(), 1);
        assert_eq!(chips.chips()[0].state, State::Checking);
        // an answer that comes twice changes nothing the second time
        assert!(chips.checked(b, true).say.is_none());
        let after = chips.chips()[0].state.clone();
        assert!(chips.checked(b, false).say.is_none());
        assert_eq!(chips.chips()[0].state, after);
    }

    #[test]
    fn a_retry_supersedes_the_answer_of_the_step_before_it() {
        let mut chips = Attachments::default();
        let first = chips.paste(ev_host::ClipboardImage::from_bytes(vec![0]));
        let reply = chips.prepared(ticket_of(&first), Ok(prepared()));
        let upload = reply.work.expect("an upload");
        chips.uploaded(
            ticket_of(&upload),
            Err(UploadError::Failed {
                name: "x".into(),
                reason: "down".into(),
            }),
        );
        let retried = chips.retry(chips.chips()[0].id).expect("work");
        assert_ne!(ticket_of(&retried), ticket_of(&upload));
        // the first attempt answers late: it is not the step in flight
        chips.uploaded(ticket_of(&upload), Ok(attachment(10)));
        assert_eq!(chips.chips()[0].state, State::Uploading(0));
        chips.uploaded(ticket_of(&retried), Ok(attachment(10)));
        assert!(matches!(chips.chips()[0].state, State::Ready(_)));
    }

    /// An image source that says when it is dropped.
    struct Watched(Arc<AtomicBool>);

    impl ev_host::ImageSource for Watched {
        fn size(&self) -> usize {
            0
        }

        fn to_vec(&self) -> Vec<u8> {
            Vec::new()
        }
    }

    impl Drop for Watched {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    #[test]
    fn a_ready_chip_holds_neither_the_source_nor_the_prepared_bytes() {
        let dropped = Arc::new(AtomicBool::new(false));
        let mut chips = Attachments::default();
        let work = chips.paste(ev_host::ClipboardImage::new(Watched(Arc::clone(&dropped))));
        let reply = chips.prepared(ticket_of(&work), Ok(prepared()));
        drop(work);
        let upload = reply.work.expect("an upload");
        let Work::Upload { prepared, .. } = &upload else {
            panic!("an upload");
        };
        let weak = Arc::downgrade(prepared);
        chips.uploaded(ticket_of(&upload), Ok(attachment(10)));
        drop(upload);
        assert!(matches!(chips.chips()[0].state, State::Ready(_)));
        assert!(dropped.load(Ordering::Relaxed), "the raw image is gone");
        assert!(weak.upgrade().is_none(), "the prepared bytes are gone");
    }

    #[test]
    fn only_a_change_of_what_the_record_keeps_moves_its_revision() {
        let mut chips = Attachments::default();
        let work = chips.paste(ev_host::ClipboardImage::from_bytes(vec![0]));
        let added = chips.saved_revision();
        let upload = chips
            .prepared(ticket_of(&work), Ok(prepared()))
            .work
            .unwrap();
        chips.progress(ticket_of(&upload), 40);
        chips.uploaded(
            ticket_of(&upload),
            Err(UploadError::Failed {
                name: "x".into(),
                reason: "down".into(),
            }),
        );
        assert_eq!(chips.saved_revision(), added, "progress and failure");
        let again = chips.retry(chips.chips()[0].id).unwrap();
        assert_eq!(chips.saved_revision(), added, "a retry");
        chips.uploaded(ticket_of(&again), Ok(attachment(10)));
        assert_ne!(chips.saved_revision(), added, "ready is kept");
    }

    #[test]
    fn disposing_cancels_the_work_of_every_chip_and_frees_its_thumbnail() {
        let mut chips = Attachments::default();
        let Work::Prepare { cancel, .. } =
            chips.paste(ev_host::ClipboardImage::from_bytes(vec![0]))
        else {
            panic!("a preparation");
        };
        let id = chips.chips()[0].id;
        chips.dispose();
        assert!(cancel.load(Ordering::Relaxed));
        assert_eq!((chips.is_empty(), chips.take_gone()), (true, vec![id]));
    }

    #[test]
    fn what_is_not_ready_names_the_chip_in_the_old_words() {
        let mut chips = Attachments::default();
        let work = chips.paste(ev_host::ClipboardImage::from_bytes(vec![0]));
        assert_eq!(
            chips.ready().unwrap_err(),
            "Screenshot 1 is still uploading"
        );
        chips.prepared(ticket_of(&work), Err("This is not an image".into()));
        assert_eq!(
            chips.ready().unwrap_err(),
            "Screenshot 1 did not upload. Retry it or remove it."
        );
    }

    #[test]
    fn pasted_images_count_up_and_dropped_files_keep_their_names() {
        let mut chips = Attachments::default();
        chips.paste(ev_host::ClipboardImage::from_bytes(vec![0]));
        chips.paste(ev_host::ClipboardImage::from_bytes(vec![0]));
        let (work, skipped) = chips.drop_files(&["/x/a.png".into(), "/x/b.txt".into()]);
        assert_eq!((work.len(), skipped), (1, true));
        let names: Vec<_> = chips.chips().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Screenshot 1", "Screenshot 2", "a.png"]);
    }
}
