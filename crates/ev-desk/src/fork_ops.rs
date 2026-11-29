//! The fork outbox belongs to the workbench, not to a tab or its focus.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ev_live::{ForkImage, ForkInput, ForkRequest, Forked, RequestError, SessionKey};
use ev_protocol::Attachment;
use ev_ui::{Id, Role, Sizing, Style, Ui};

use crate::app::{Desk, NoticeHost};
use crate::panes::Resource;
use crate::record::{Drafts, ForkIntent, atomic};
use crate::wiring::Mail;

#[derive(Default)]
pub(crate) struct Forks {
    directory: Option<PathBuf>,
    loading: bool,
    saved: Vec<ForkIntent>,
    active: Option<Attempt>,
    removed: bool,
    open: Option<(SessionKey, SessionKey)>,
    // only the original in-memory capture proves draft identity; matching
    // saved contents could identify a later edit with the same bytes.
    captures: Vec<(String, Capture)>,
    /// A message's Fork asked where to cut: the one fork slot is taken
    /// from the click, for that tab and that ask alone.
    looking: Option<(u64, u64)>,
    asks: u64,
}

struct Capture {
    serial: u64,
    revision: u64,
    images: Vec<crate::chrome::attach::ReadyImage>,
}

struct Attempt {
    source: SessionKey,
    target: String,
}

/// Replies travel even if the source tab or pane has closed.
#[derive(Clone, Debug, PartialEq)]
// keep the prepared request inline to avoid allocating on handoff
#[allow(clippy::large_enum_variant)]
pub enum Event {
    Loaded(Vec<ForkIntent>, bool),
    Prepared(Result<(ForkIntent, ForkRequest), String>),
    Sent(Result<Forked, RequestError>),
    Removed(Result<(), String>),
    /// Where a message's Fork button cuts its session: for the tab of
    /// that serial, answering that ask.
    Point(u64, u64, Result<u64, String>),
}

fn source_of(intent: &ForkIntent) -> SessionKey {
    SessionKey::new(&intent.machine, &intent.source)
}

fn image_path(dir: &Path, target: &str, index: usize) -> PathBuf {
    dir.join(target).join(format!("{index}.blob"))
}

fn request(intent: &ForkIntent, images: Vec<ForkImage>) -> ForkRequest {
    ForkRequest {
        target: intent.target.clone(),
        seq: intent.seq,
        created: intent.created,
        input: intent.input.as_ref().map(|id| ForkInput {
            id: id.clone(),
            text: intent.prompt.clone(),
            images,
        }),
    }
}

fn read_images(dir: &Path, intent: &ForkIntent) -> Result<Vec<ForkImage>, String> {
    use std::io::Read as _;
    intent
        .attachments
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let attachment: Attachment =
                serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
            let path = image_path(dir, &intent.target, index);
            let mut bytes = Vec::new();
            std::fs::File::open(path)
                .and_then(|file| {
                    file.take(attachment.size.min(crate::chrome::attach::MAX_FILE) + 1)
                        .read_to_end(&mut bytes)
                })
                .map_err(|e| format!("Could not read staged image {}: {e}", attachment.name))?;
            if bytes.len() as u64 != attachment.size {
                return Err(format!(
                    "Staged image {} has the wrong size",
                    attachment.name
                ));
            }
            Ok(ForkImage {
                attachment,
                bytes: bytes.into(),
            })
        })
        .collect()
}

impl Desk {
    fn fork_worker(&self, work: impl FnOnce() -> Event + Send + 'static) -> std::io::Result<()> {
        let inbox = Arc::clone(&self.inbox);
        let waker = self.cx.waker.clone();
        std::thread::Builder::new()
            .name("fork-outbox".into())
            .spawn(move || {
                inbox.push(Mail::Fork(work()), &waker);
            })
            .map(drop)
    }

    pub(crate) fn load_forks(&mut self) {
        let Some(persist) = &self.persist else { return };
        let dir = persist.fork_directory();
        self.forks.directory = Some(dir.clone());
        self.forks.loading = true;
        if let Err(error) = self.fork_worker(move || {
            let mut saved = Vec::new();
            let mut invalid = false;
            for (path, entry) in ForkIntent::load_all(&dir) {
                match entry {
                    Ok(intent) if intent.path(&dir) == path => saved.push(intent),
                    _ => invalid = true,
                }
            }
            Event::Loaded(saved, invalid)
        }) {
            self.forks.loading = false;
            self.forks.directory = None;
            self.notify(format!("Could not load saved forks: {error}"));
        }
    }

    // keep validation and capture ordered before starting work
    #[allow(clippy::too_many_lines)]
    /// `/fork`: forks after the latest message, with the composer's
    /// prompt and images as the fork's first input.
    pub(crate) fn start_fork(&mut self, index: usize, text: &str, revision: u64) {
        let Some(prompt) = crate::slash::fork_prompt(text) else {
            return;
        };
        let prompt = prompt.to_owned();
        self.begin_fork(index, &prompt, None, Some(revision));
    }

    /// A message's Fork button: asks where the message cuts the session,
    /// then forks there with no first input; the composer is left alone.
    pub(crate) fn fork_message(&mut self, index: usize, row: u64) {
        let busy = self.fork_busy();
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        if busy {
            tab.data
                .composer
                .say("Wait for the fork operation to finish.");
            return;
        }
        let (key, serial) = (tab.key.clone(), tab.serial);
        self.forks.asks += 1;
        let ask = self.forks.asks;
        self.forks.looking = Some((serial, ask));
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        self.wiring
            .hub()
            .fork_point(&key, ev_live::RowId(row), move |answer| {
                let answer = answer.map_err(|e| e.to_string());
                inbox.push(Mail::Fork(Event::Point(serial, ask, answer)), &waker);
            });
    }

    /// Forks the session of tab `index` after message `at`, or after
    /// its latest message. `draft` is the composer's revision when the
    /// composer's text and images are the fork's input.
    #[allow(clippy::too_many_lines)] // one fork's checks and its preparation
    fn begin_fork(&mut self, index: usize, prompt: &str, at: Option<u64>, draft: Option<u64>) {
        let directory = self.forks.directory.clone();
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        let source = tab.key.clone();
        let serial = tab.serial;
        let seq = at.or(tab.data.facts().fork_seq());
        let composer = &mut tab.data.composer;
        if draft.is_some() {
            composer.cancel_initial();
        }
        let Some(dir) = directory else {
            composer.say("Forking needs a writable viewer state directory.");
            return;
        };
        if self.forks.loading || self.forks.active.is_some() || self.forks.looking.is_some() {
            composer.say("Wait for the fork operation to finish.");
            return;
        }
        if self
            .forks
            .saved
            .iter()
            .any(|intent| source_of(intent) == source)
        {
            composer.say("Use Retry saved fork to resume the existing request.");
            return;
        }
        if draft.is_some() && composer.sending() {
            composer.say("Wait for the current send to finish before forking.");
            return;
        }
        let Some(seq) = seq else {
            composer.say("Nothing to fork from yet. Wait for a recorded message.");
            return;
        };
        if prompt.len() > ev_protocol::MAX_INPUT_TEXT {
            composer.say("The fork prompt exceeds the input limit.");
            return;
        }
        let (attachments, images) = if draft.is_some() {
            let attachments = match composer.attach.ready() {
                Ok(attachments) => attachments,
                Err(why) => {
                    composer.say(why);
                    return;
                }
            };
            let images = composer
                .attach
                .ready_ids()
                .into_iter()
                .filter_map(|id| composer.attach.ready_image(id).map(|(_, image)| image))
                .collect();
            (attachments, images)
        } else {
            (Vec::new(), Vec::new())
        };
        let target = ev_client::new_input_id();
        let input = (!prompt.is_empty() || !attachments.is_empty()).then(ev_client::new_input_id);
        let mut intent = ForkIntent::new(
            &source.machine,
            &source.id,
            seq,
            &target,
            input.as_deref(),
            prompt,
        );
        let reviews = dir
            .parent()
            .expect("fork directory has state parent")
            .join("view-reviews");
        let blobs = self.wiring.hub().blobs();
        let worker_source = source.clone();
        let result = self.fork_worker(move || {
            let staging = dir.join(&intent.target);
            let result = (|| {
                let path = Drafts::path(&reviews, &worker_source.machine, &worker_source.id);
                if path.try_exists().map_err(|e| e.to_string())? {
                    let drafts: Drafts =
                        atomic::read_json(&path).ok_or("Could not check saved review comments.")?;
                    if !drafts.comments.is_empty() {
                        return Err(
                            "Remove review comments before forking. They remain with this session."
                                .into(),
                        );
                    }
                }
                let mut images = Vec::new();
                for (index, attachment) in attachments.into_iter().enumerate() {
                    let (send, receive) = std::sync::mpsc::channel();
                    blobs.load(&worker_source, &attachment.reference, move |answer| {
                        let _ = send.send(answer);
                    });
                    let bytes = receive
                        .recv()
                        .map_err(|e| e.to_string())?
                        .map_err(|e| e.to_string())?;
                    if bytes.len() as u64 != attachment.size {
                        return Err(format!(
                            "Could not freeze image {}: size changed",
                            attachment.name
                        ));
                    }
                    atomic::write(&image_path(&dir, &intent.target, index), &bytes)
                        .map_err(|e| e.to_string())?;
                    intent
                        .attachments
                        .push(serde_json::to_value(&attachment).map_err(|e| e.to_string())?);
                    images.push(ForkImage { attachment, bytes });
                }
                intent.save(&dir).map_err(|e| e.to_string())?;
                let request = request(&intent, images);
                Ok((intent, request))
            })();
            if result.is_err() {
                let _ = std::fs::remove_dir_all(staging);
            }
            Event::Prepared(result)
        });
        match result {
            Ok(()) => {
                if let Some(revision) = draft {
                    self.forks.captures.push((
                        target.clone(),
                        Capture {
                            serial,
                            revision,
                            images,
                        },
                    ));
                }
                self.forks.active = Some(Attempt { source, target });
            }
            Err(error) => self.fork_notice(&source, format!("Could not prepare fork: {error}")),
        }
    }

    pub(crate) fn fork_controls(&mut self, ui: &mut Ui, index: usize) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        if self
            .forks
            .active
            .as_ref()
            .is_some_and(|active| active.source == tab.key)
        {
            ui.label(
                Id::new("fork-working"),
                "Creating or finishing fork…",
                &self.styles.label,
                false,
            );
        }
        // a saved Retry takes the one fork slot too: not while a row's
        // fork asks where to cut, nor while the outbox loads
        if self.fork_busy() {
            return;
        }
        let source = tab.key.clone();
        let Some(dir) = self.forks.directory.clone() else {
            return;
        };
        for (index, intent) in self.forks.saved.iter().enumerate() {
            if source_of(intent) != source {
                continue;
            }
            let label = if intent.created {
                "Retry saved fork input"
            } else {
                "Retry saved fork"
            };
            let id = Id::new("retry-fork").with(index as u64);
            let style = Style::row().size(Sizing::GROW, Sizing::FIT);
            if ui
                .clickable(id, Role::Button, label, &style, |ui, _| {
                    ui.label(Id::new("label"), label, &self.styles.label, false);
                })
                .clicked()
            {
                let target = intent.target.clone();
                let path = intent.path(&dir);
                let expected = intent.clone();
                let result = self.fork_worker(move || {
                    Event::Prepared((|| {
                        let intent: ForkIntent = atomic::read_json(&path)
                            .ok_or("The saved fork is no longer readable or pending.")?;
                        intent.validate().map_err(str::to_owned)?;
                        if intent != expected {
                            return Err(
                                "The saved fork changed. Reopen the viewer to reload it.".into()
                            );
                        }
                        let images = read_images(&dir, &intent)?;
                        let request = request(&intent, images);
                        Ok((intent, request))
                    })())
                });
                match result {
                    Ok(()) => {
                        self.forks.active = Some(Attempt { source, target });
                    }
                    Err(error) => {
                        self.fork_notice(&source, format!("Could not recover fork: {error}"));
                    }
                }
                break;
            }
        }
    }

    fn fork_notice(&mut self, source: &SessionKey, text: String) {
        if let Some(tab) = self.tabs.find(source).and_then(|i| self.tabs.get_mut(i)) {
            tab.data.composer.say(text);
        } else {
            self.notify_at(NoticeHost::Window, text);
        }
    }

    // reconcile worker replies against the same pending fork state
    #[allow(clippy::too_many_lines)]
    pub(crate) fn fork_event(&mut self, event: Event) {
        self.again = true;
        if let Event::Loaded(saved, invalid) = event {
            self.forks.loading = false;
            self.forks.saved = saved;
            if invalid {
                self.notify(
                    "Some saved forks could not be read; their records were left in place.".into(),
                );
            }
            return;
        }
        if let Event::Point(serial, ask, answer) = event {
            // only the ask that holds the slot, for the tab that asked: a
            // tab closed and opened again under the same session is another
            if self.forks.looking != Some((serial, ask)) {
                return;
            }
            self.forks.looking = None;
            let Some(index) = self.tabs.find_serial(serial) else {
                return;
            };
            match answer {
                Ok(seq) => self.begin_fork(index, "", Some(seq), None),
                Err(error) => {
                    if let Some(tab) = self.tabs.get_mut(index) {
                        tab.data.composer.say(format!("Could not fork: {error}"));
                    }
                }
            }
            return;
        }
        let Some(active) = &self.forks.active else {
            return;
        };
        let source = active.source.clone();
        let target = active.target.clone();
        let dir = self
            .forks
            .directory
            .clone()
            .expect("active fork has an outbox directory");
        let fail = match event {
            Event::Loaded(..) | Event::Point(..) => unreachable!(),
            Event::Prepared(Ok((intent, mut request))) => {
                self.forks.saved.retain(|old| old.target != target);
                let created = intent.created;
                self.forks.saved.push(intent);
                // validate before splitting off the create request: that request
                // no longer carries the frozen input for the transport to check.
                if let Some(input) = &request.input
                    && let Err(error) = input.validate()
                {
                    if created {
                        self.forks.open =
                            Some((source.clone(), SessionKey::new(&source.machine, &target)));
                        format!("Fork created, but its saved first input is invalid: {error}.")
                    } else {
                        format!("Could not create fork: {error}.")
                    }
                } else {
                    // checkpoint creation before sending the first input. A crash
                    // never changes either id.
                    if !created {
                        request.input = None;
                    }
                    let inbox = Arc::clone(&self.inbox);
                    let waker = self.cx.waker.clone();
                    self.wiring.hub().fork(&source, request, move |answer| {
                        inbox.push(Mail::Fork(Event::Sent(answer)), &waker);
                    });
                    return;
                }
            }
            Event::Prepared(Err(error)) => format!("Could not prepare saved fork: {error}"),
            Event::Sent(Err(error)) => {
                format!("Fork creation was not confirmed: {error}. Use Retry saved fork.")
            }
            Event::Sent(Ok(forked)) => {
                self.forks.open = Some((source.clone(), forked.target));
                let Some(mut intent) = self
                    .forks
                    .saved
                    .iter()
                    .find(|intent| intent.target == target)
                    .cloned()
                else {
                    return;
                };
                if let Err(error) = forked.first_input {
                    format!(
                        "Fork created, but its first input was not confirmed: {error}. Use Retry saved fork input."
                    )
                } else if !intent.created && intent.input.is_some() {
                    intent.created = true;
                    match self.fork_worker(move || {
                        Event::Prepared((|| {
                            let images = read_images(&dir, &intent)?;
                            intent.save(&dir).map_err(|e| e.to_string())?;
                            let request = request(&intent, images);
                            Ok((intent, request))
                        })())
                    }) {
                        Ok(()) => return,
                        Err(error) => {
                            format!("Fork created, but could not save its recovery state: {error}")
                        }
                    }
                } else {
                    match self.fork_worker(move || {
                        Event::Removed((|| {
                            intent.remove(&dir).map_err(|e| e.to_string())?;
                            if let Ok(directory) = std::fs::File::open(&dir) {
                                let _ = directory.sync_all();
                            }
                            let _ = std::fs::remove_dir_all(dir.join(&intent.target));
                            Ok(())
                        })())
                    }) {
                        Ok(()) => return,
                        Err(error) => format!(
                            "Fork finished, but could not remove its saved request: {error}"
                        ),
                    }
                }
            }
            Event::Removed(Err(error)) => {
                format!("Fork finished, but could not remove its saved request: {error}")
            }
            Event::Removed(Ok(())) => {
                self.forks.removed = true;
                return;
            }
        };
        if !self
            .forks
            .saved
            .iter()
            .any(|intent| intent.target == target)
        {
            self.forks.captures.retain(|(id, _)| *id != target);
        }
        self.forks.active = None;
        self.fork_notice(&source, fail);
    }

    /// Whether a fork is being prepared, created or finished: another
    /// waits for it.
    pub fn fork_busy(&self) -> bool {
        self.forks.loading || self.forks.active.is_some() || self.forks.looking.is_some()
    }

    pub(crate) fn place_completed_fork(&mut self) {
        if let Some((source, target)) = self.forks.open.take() {
            let source = self
                .tabs
                .find(&source)
                .and_then(|i| self.tabs.get(i))
                .map(|tab| Resource::Session(tab.serial));
            let resource = self.ensure_tab(&target);
            self.panes.open_fork(source, resource);
            self.tabs_changed();
        }
    }

    /// Apply a successful completion only after queued field and chip edits.
    pub(crate) fn settle_fork_draft(&mut self) {
        if !std::mem::take(&mut self.forks.removed) {
            return;
        }
        let Some(Attempt { source, target, .. }) = self.forks.active.take() else {
            return;
        };
        self.forks.saved.retain(|intent| intent.target != target);
        if let Some(i) = self.forks.captures.iter().position(|(id, _)| *id == target) {
            let (_, capture) = self.forks.captures.swap_remove(i);
            if let Some(tab) = self
                .tabs
                .find(&source)
                .and_then(|i| self.tabs.get_mut(i))
                .filter(|tab| tab.serial == capture.serial)
            {
                let composer = &mut tab.data.composer;
                if composer.field.revision() == capture.revision {
                    composer.clear_box();
                }
                for image in capture.images {
                    if composer.attach.still_ready(&image) {
                        composer.remove_chip(image.id);
                    }
                }
            }
        }
        self.forget_icons();
        self.again = true;
    }
}
