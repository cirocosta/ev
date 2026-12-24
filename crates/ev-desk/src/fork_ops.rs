//! The fork outbox belongs to the workbench, not to a tab or its focus.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ev_live::{ForkImage, ForkInput, ForkRequest, Forked, RequestError, SessionKey};
use ev_protocol::Attachment;
use ev_ui::{Edges, Id, Role, Sizing, Style, Ui};

use crate::app::{Desk, NoticeHost};
use crate::chrome::composer::{conversation_column, conversation_frame};
use crate::panes::Resource;
use crate::record::workbench::SavedChip;
use crate::record::{Drafts, ForkIntent, atomic};
use crate::theme::bleed;
use crate::wiring::Mail;

#[derive(Default)]
pub(crate) struct Forks {
    directory: Option<PathBuf>,
    loading: bool,
    saved: Vec<ForkIntent>,
    active: Option<Attempt>,
    removed: bool,
    discard_confirm: Option<String>,
    open: Option<Placement>,
    // only the original in-memory capture proves draft identity; matching
    // saved contents could identify a later edit with the same bytes.
    captures: Vec<(String, Capture)>,
    /// The serial of the tab whose message's Fork asks where to cut: the
    /// one fork slot is taken from the click. The hub always answers, and
    /// nothing else frees it, so the serial alone names the ask.
    looking: Option<u64>,
}

struct Capture {
    serial: u64,
    revision: u64,
    images: Vec<crate::chrome::attach::ReadyImage>,
}

struct Attempt {
    source: SessionKey,
    target: String,
    discard: bool,
    source_binding: Option<ev_live::SubmitBinding>,
    focus: Option<ForkFocus>,
}

#[derive(Clone, Copy)]
struct ForkFocus {
    serial: u64,
    pane: crate::panes::PaneId,
    field: Id,
    revision: (u64, u64),
    placed: Option<crate::panes::PaneId>,
}

struct Placement {
    source: SessionKey,
    target: SessionKey,
    focus: Option<ForkFocus>,
}

/// What a press on a saved fork's row asks for.
#[derive(Clone, Copy)]
enum Saved {
    Restore,
    Review,
    Retry,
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
    /// Where a message's Fork button cuts its session, for the tab of
    /// that serial.
    Point(u64, Result<u64, String>),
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
        source_incarnation: intent.source_incarnation.clone(),
        source_binding: None,
        incarnation: intent.incarnation.clone(),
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

    /// `/fork`: forks after the latest message, with the composer's
    /// prompt and images as the fork's first input.
    pub(crate) fn start_fork(&mut self, index: usize, text: &str, revision: u64) {
        let words = text.to_owned();
        if self.tab_leaves(index, move |desk, at| {
            let Some(tab) = desk.tabs.get_mut(at) else {
                return;
            };
            // the words came along, unless the box there had its own
            let composer = &mut tab.data.composer;
            if composer.field.text() != words {
                composer.say(
                    "The fork did not start: one of the two boxes has something that is not sent yet.",
                );
                return;
            }
            let revision = composer.field.revision();
            desk.start_fork(at, &words, revision);
        }) {
            return;
        }
        let Some(prompt) = crate::slash::fork_prompt(text) else {
            return;
        };
        let prompt = prompt.to_owned();
        self.begin_fork(index, &prompt, None, Some(revision));
    }

    /// A message's Fork button: asks where the message cuts the session,
    /// then forks there with no first input; the composer is left alone.
    pub(crate) fn fork_message(&mut self, index: usize, row: u64) {
        if self.tab_leaves(index, move |desk, at| desk.fork_message(at, row)) {
            return;
        }
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        let (key, serial) = (tab.key.clone(), tab.serial);
        // what refuses now refuses before the slot is held for an answer
        if let Some(why) = self.fork_refusal(&key) {
            if let Some(tab) = self.tabs.get_mut(index) {
                tab.data.composer.say(why);
            }
            return;
        }
        self.forks.looking = Some(serial);
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        self.wiring
            .hub()
            .fork_point(&key, ev_live::RowId(row), move |answer| {
                let answer = answer.map_err(|e| e.to_string());
                inbox.push(Mail::Fork(Event::Point(serial, answer)), &waker);
            });
    }

    /// Why a fork of `source` cannot start now, if it cannot: no place to
    /// save its intent, another fork holds the slot, or a saved intent of
    /// this source waits for Retry.
    fn fork_refusal(&self, source: &SessionKey) -> Option<&'static str> {
        if self.forks.directory.is_none() {
            Some("Forking needs a writable viewer state directory.")
        } else if self.fork_busy() {
            Some("Wait for the fork operation to finish.")
        } else if self
            .forks
            .saved
            .iter()
            .any(|intent| source_of(intent) == *source)
        {
            Some("Review or retry the saved fork before starting another.")
        } else {
            None
        }
    }

    /// Forks the session of tab `index` after message `at`, or after
    /// its latest message. `draft` is the composer's revision when the
    /// composer's text and images are the fork's input.
    #[allow(clippy::too_many_lines)] // one fork's checks and its preparation
    fn begin_fork(&mut self, index: usize, prompt: &str, at: Option<u64>, draft: Option<u64>) {
        let Some(source) = self.tabs.get(index).map(|tab| tab.key.clone()) else {
            return;
        };
        let refusal = self.fork_refusal(&source);
        let binding = self.wiring.hub().submit_binding(&source);
        let source_incarnation = binding.incarnation().map(str::to_owned);
        let directory = self.forks.directory.clone();
        let pane = self.panes.command();
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        let serial = tab.serial;
        let seq = at.or(tab.data.facts().fork_seq());
        let composer = &mut tab.data.composer;
        if let Some(why) = refusal {
            composer.say(why);
            return;
        }
        let Some(dir) = directory else {
            return;
        };
        if draft.is_some() && (composer.sending() || composer.sends_behind()) {
            composer.say("Wait for the current send to finish before forking.");
            return;
        }
        let Some(source_incarnation) = source_incarnation else {
            composer.say("The source session identity is unavailable; wait for it to reconnect before forking.");
            return;
        };
        let Some(seq) = seq else {
            composer.say("Nothing to fork from yet. Wait for a recorded message.");
            return;
        };
        if prompt.len() > ev_protocol::MAX_INPUT_TEXT {
            composer.say("The fork prompt exceeds the input limit.");
            return;
        }
        let (attachments, images) = if draft.is_some() {
            let chips = composer.attach.ready_ids();
            let attachments = match composer.attach.ready_of(&chips, &binding) {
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
        intent.source_incarnation = Some(source_incarnation);
        let reviews = dir
            .parent()
            .expect("fork directory has state parent")
            .join("view-reviews");
        let focus = draft
            .zip(composer.field_id)
            .map(|(revision, field)| ForkFocus {
                serial,
                pane,
                field,
                revision: (revision, composer.attach.content_revision()),
                placed: None,
            });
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
                intent.creation_attempted = true;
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
                self.forks.active = Some(Attempt {
                    source,
                    target,
                    discard: false,
                    source_binding: Some(binding),
                    focus,
                });
            }
            Err(error) => self.fork_notice(&source, format!("Could not prepare fork: {error}")),
        }
    }

    /// The fork of this tab at work, or the saved ones it can take up
    /// again, on the column of the composer below.
    pub(crate) fn fork_controls(&mut self, ui: &mut Ui, index: usize, inset: f32) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        let forks = &self.forks;
        let working = (forks.active.as_ref()).is_some_and(|active| active.source == tab.key);
        // a saved Retry takes the one fork slot too: not while a row's
        // fork asks where to cut, nor while the outbox loads
        let dir = (forks.directory.as_deref()).filter(|_| !self.fork_busy());
        let ours = |intent: &ForkIntent| {
            dir.is_some() && intent.machine == *tab.key.machine && intent.source == *tab.key.id
        };
        if !working && !forks.saved.iter().any(ours) {
            return;
        }
        let style = &self.styles.label;
        let mut pressed = None;
        let mut frame = conversation_frame(inset);
        frame.padding.bottom = 0.0;
        ui.container(Id::new("fork-controls"), &frame, |ui| {
            let column = conversation_column().padding(Edges::xy(bleed::READING, 0.0));
            ui.container(Id::new("column"), &column, |ui| {
                if working {
                    let text = "Creating or finishing fork…";
                    ui.label(Id::new("fork-working"), text, style, false);
                }
                for (index, intent) in forks.saved.iter().enumerate() {
                    if !ours(intent) {
                        continue;
                    }
                    let unresolved = intent.unresolved();
                    let reviewing =
                        unresolved && forks.discard_confirm.as_deref() == Some(&intent.target);
                    let mut button = |name: &'static str, label: &'static str, act: Saved| {
                        let row = Style::row().size(Sizing::GROW, Sizing::FIT);
                        let id = Id::new(name).with(index as u64);
                        let clicked = ui
                            .clickable(id, Role::Button, label, &row, |ui, _| {
                                ui.label(Id::new("label"), label, style, false);
                            })
                            .clicked();
                        if clicked {
                            pressed = Some((index, act));
                        }
                    };
                    if reviewing && intent.input.is_some() {
                        button("restore-fork", "Restore saved draft", Saved::Restore);
                    }
                    let (label, act) = if reviewing {
                        ("Discard saved fork", Saved::Review)
                    } else if unresolved {
                        ("Review unresolved fork", Saved::Review)
                    } else if intent.created {
                        ("Retry saved fork input", Saved::Retry)
                    } else {
                        ("Retry saved fork", Saved::Retry)
                    };
                    button("retry-fork", label, act);
                }
            });
        });
        // clone the path only for a chosen action
        let Some(((index, act), dir)) = pressed.zip(dir.map(Path::to_path_buf)) else {
            return;
        };
        match act {
            Saved::Restore => self.restore_fork(index, &dir),
            Saved::Review => self.review_fork(index, dir),
            Saved::Retry => self.retry_fork(index, dir),
        }
    }

    /// File checks are local. Only an explicit retry starts an upload.
    fn restore_fork(&mut self, index: usize, dir: &Path) {
        let Some(intent) = self.forks.saved.get(index).cloned() else {
            return;
        };
        let source = source_of(&intent);
        let Some(tab_index) = self.tabs.find(&source) else {
            return;
        };
        let Some(tab) = self.tabs.get(tab_index) else {
            return;
        };
        if self.command_resource() != Some(Resource::Session(tab.serial)) {
            self.fork_notice(
                &source,
                "Select the source session before restoring the saved draft.".into(),
            );
            return;
        }
        let binding = self.wiring.hub().submit_binding(&source);
        if intent
            .source_incarnation
            .as_deref()
            .is_none_or(|expected| !binding.matches_live_incarnation(expected))
        {
            self.fork_notice(&source, "The source session identity is unavailable or changed. The saved draft remains in the outbox.".into());
            return;
        }
        let mut chips = Vec::with_capacity(intent.attachments.len());
        for (image, value) in intent.attachments.iter().enumerate() {
            let Ok(attachment) = serde_json::from_value::<Attachment>(value.clone()) else {
                self.fork_notice(&source, "A saved image description is unreadable. The saved draft remains in the outbox.".into());
                return;
            };
            let path = image_path(dir, &intent.target, image);
            let Some(path) = path.to_str() else {
                self.fork_notice(
                    &source,
                    "A saved image path cannot be restored. The saved draft remains in the outbox."
                        .into(),
                );
                return;
            };
            chips.push(SavedChip {
                name: attachment.name,
                attachment: None,
                incarnation: None,
                path: Some(path.to_owned()),
            });
        }
        let tab = self.tabs.get_mut(tab_index).expect("source tab");
        let composer = &mut tab.data.composer;
        if !composer.field.text().is_empty()
            || composer.has_local_work()
            || composer.retry_id().is_some()
        {
            composer
                .say("The composer already has a draft. Clear it before restoring the saved fork.");
            return;
        }
        composer.field.set_text(&intent.prompt);
        composer.attach.restore(&chips);
        composer.say(if chips.is_empty() {
            "Saved draft restored. Review it before sending."
        } else {
            "Saved draft restored. Retry each image before sending."
        });
        self.start_checks(&source);
        self.again = true;
    }

    fn review_fork(&mut self, index: usize, dir: PathBuf) {
        let Some(intent) = self.forks.saved.get(index).cloned() else {
            return;
        };
        let source = source_of(&intent);
        if self.forks.discard_confirm.as_deref() != Some(&intent.target) {
            self.forks.discard_confirm = Some(intent.target.clone());
            self.again = true;
            self.fork_notice(&source, "The fork may have been created. Check the session list first. Discard saved fork deletes the local copy.".into());
            return;
        }
        if self
            .tabs
            .find(&source)
            .and_then(|at| self.tabs.get(at))
            .is_some_and(|tab| {
                let saved = tab.data.composer.attach.saved();
                saved
                    .iter()
                    .filter_map(|chip| chip.path.as_deref())
                    .any(|path| {
                        intent.attachments.iter().enumerate().any(|(index, _)| {
                            image_path(&dir, &intent.target, index) == Path::new(path)
                        })
                    })
            })
        {
            self.fork_notice(
                &source,
                "Retry or remove the restored photos before discarding their saved files.".into(),
            );
            return;
        }
        self.forks.discard_confirm = None;
        let target = intent.target.clone();
        let result = self.fork_worker(move || {
            Event::Removed((|| {
                let current: ForkIntent = atomic::read_json(&intent.path(&dir))
                    .ok_or("The saved fork is no longer readable.")?;
                if current != intent {
                    return Err("The saved fork changed; reopen the viewer.".into());
                }
                intent.remove(&dir).map_err(|e| e.to_string())?;
                let _ = std::fs::remove_dir_all(dir.join(&intent.target));
                Ok(())
            })())
        });
        match result {
            Ok(()) => {
                self.forks.active = Some(Attempt {
                    source,
                    target,
                    discard: true,
                    source_binding: None,
                    focus: None,
                });
            }
            Err(error) => {
                self.fork_notice(&source, format!("Could not discard saved fork: {error}"));
            }
        }
    }

    /// Prepares the saved intent `index` again from its record, as it was
    /// saved: a record that changed or went is said, not sent.
    fn retry_fork(&mut self, index: usize, dir: PathBuf) {
        let Some(intent) = self.forks.saved.get(index) else {
            return;
        };
        let source = source_of(intent);
        if intent.unresolved() {
            self.fork_notice(
                &source,
                "The fork identity is unconfirmed. Review unresolved fork before continuing."
                    .into(),
            );
            return;
        }
        let target = intent.target.clone();
        let path = intent.path(&dir);
        let expected = intent.clone();
        let result = self.fork_worker(move || {
            Event::Prepared((|| {
                let mut intent: ForkIntent = atomic::read_json(&path)
                    .ok_or("The saved fork is no longer readable or pending.")?;
                intent.validate().map_err(str::to_owned)?;
                if intent != expected {
                    return Err("The saved fork changed. Reopen the viewer to reload it.".into());
                }
                let images = read_images(&dir, &intent)?;
                if !intent.created {
                    intent.creation_attempted = true;
                    intent.save(&dir).map_err(|e| e.to_string())?;
                }
                let request = request(&intent, images);
                Ok((intent, request))
            })())
        });
        match result {
            Ok(()) => {
                self.forks.active = Some(Attempt {
                    source,
                    target,
                    discard: false,
                    source_binding: None,
                    focus: None,
                });
            }
            Err(error) => {
                self.fork_notice(&source, format!("Could not recover fork: {error}"));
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
        match event {
            Event::Loaded(saved, invalid) => {
                self.forks.loading = false;
                self.forks.saved = saved;
                if invalid {
                    self.notify(
                        "Some saved forks could not be read; their records were left in place."
                            .into(),
                    );
                }
            }
            Event::Point(serial, answer) => self.fork_point_answered(serial, answer),
            Event::Prepared(_) | Event::Sent(_) | Event::Removed(_) => self.outbox_reply(event),
        }
    }

    /// Where a message's fork cuts arrived: the slot is freed, and the
    /// fork starts there if its tab is still the one that asked.
    fn fork_point_answered(&mut self, serial: u64, answer: Result<u64, String>) {
        // a tab closed and opened again under the same session has another
        // serial, and gets nothing
        if self.forks.looking != Some(serial) {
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
    }

    /// A step of the active fork's outbox finished: prepared, sent or
    /// removed. A failure frees the slot and says why.
    #[allow(clippy::too_many_lines)] // one outbox's replies, in order
    fn outbox_reply(&mut self, event: Event) {
        let Some(active) = &mut self.forks.active else {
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
            // fork_event takes these itself
            Event::Loaded(..) | Event::Point(..) => return,
            Event::Prepared(Ok((intent, mut request))) => {
                self.forks.saved.retain(|old| old.target != target);
                let created = intent.created;
                self.forks.saved.push(intent);
                if !created {
                    request.source_binding.clone_from(&active.source_binding);
                }
                // validate before splitting off the create request: that request
                // no longer carries the frozen input for the transport to check.
                if let Some(input) = &request.input
                    && let Err(error) = input.validate()
                {
                    if created {
                        self.forks.open = Some(Placement {
                            source: source.clone(),
                            target: SessionKey::new(&source.machine, &target),
                            focus: None,
                        });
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
                format!("Fork creation was not confirmed: {error}. Use Review unresolved fork.")
            }
            Event::Sent(Ok(forked)) => {
                let intent = self
                    .forks
                    .saved
                    .iter()
                    .find(|intent| intent.target == target)
                    .cloned();
                let needs_input = intent
                    .as_ref()
                    .is_some_and(|intent| !intent.created && intent.input.is_some());
                // A create-only acknowledgement places the tab, but does not
                // consume the handoff while its frozen input is still pending.
                let focus = if !needs_input && intent.is_some() && forked.first_input.is_ok() {
                    active.focus.take()
                } else {
                    None
                };
                self.forks.open = Some(Placement {
                    source: source.clone(),
                    target: forked.target,
                    focus,
                });
                // without its saved request the slot would stay held for good
                let Some(mut intent) = intent else {
                    return self.fork_failed(
                        &source,
                        &target,
                        "Fork created, but its saved request went missing.".into(),
                    );
                };
                if let Err(error) = forked.first_input {
                    format!(
                        "Fork created, but its first input was not confirmed: {error}. Use Retry saved fork input."
                    )
                } else if needs_input {
                    intent.created = true;
                    intent.incarnation = forked.incarnation;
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
        self.fork_failed(&source, &target, fail);
    }

    /// Ends the active fork with `why`: the slot is free, and the draft's
    /// capture goes with a target no saved intent keeps.
    fn fork_failed(&mut self, source: &SessionKey, target: &str, why: String) {
        if !self
            .forks
            .saved
            .iter()
            .any(|intent| intent.target == target)
        {
            self.forks.captures.retain(|(id, _)| id != target);
        }
        self.forks.active = None;
        self.fork_notice(source, why);
    }

    /// Whether a fork is being prepared, created or finished: another
    /// waits for it.
    pub fn fork_busy(&self) -> bool {
        self.forks.loading || self.forks.active.is_some() || self.forks.looking.is_some()
    }

    fn keeps_fork_focus(&self, focus: ForkFocus, focused: Option<Id>) -> bool {
        focused == Some(focus.field)
            && self.panes.command() == focus.pane
            && self.command_resource() == Some(Resource::Session(focus.serial))
            && !self.covered()
            && !self.expansion.blocked()
            && self
                .tabs
                .find_serial(focus.serial)
                .and_then(|at| self.tabs.get(at))
                .is_some_and(|tab| {
                    let composer = &tab.data.composer;
                    composer.field_id == Some(focus.field)
                        && composer.draft_revision() == focus.revision
                })
    }

    pub(crate) fn place_completed_fork(&mut self, focused: Option<Id>) {
        // Once the reader leaves the box, returning to it does not re-arm the handoff.
        if let Some(focus) = self.forks.active.as_ref().and_then(|active| active.focus)
            && !self.keeps_fork_focus(focus, focused)
        {
            self.forks.active.as_mut().unwrap().focus = None;
        }
        if let Some(Placement {
            source,
            target,
            focus,
        }) = self.forks.open.take()
        {
            let source = self
                .tabs
                .find(&source)
                .and_then(|i| self.tabs.get(i))
                .map(|tab| Resource::Session(tab.serial));
            let resource = self.ensure_tab(&target);
            let previous = self.panes.placement(resource);
            let handoff = focus.is_some_and(|focus| {
                self.keeps_fork_focus(focus, focused) && focus.placed == previous
            });
            self.panes.open_fork(source, resource);
            let beside = self
                .panes
                .placement(resource)
                .filter(|&pane| pane != self.panes.command());
            // Only the background placement made by this attempt can later
            // receive its handoff. Leave a previously open tab alone.
            if let Some(active) = &mut self.forks.active
                && let Some(focus) = &mut active.focus
            {
                if let (None, Some(pane)) = (previous, beside) {
                    focus.placed = Some(pane);
                } else {
                    active.focus = None;
                }
            }
            let activate = handoff && beside.is_some() && self.panes.select(resource);
            self.tabs_changed();
            if activate {
                self.focus_selected();
            }
        }
    }

    /// Apply a successful completion only after queued field and chip edits.
    pub(crate) fn settle_fork_draft(&mut self) {
        // Place first if both replies landed together: clearing the submitted
        // draft now would look like an edit and disarm the focus handoff.
        if self.forks.open.is_some() || !std::mem::take(&mut self.forks.removed) {
            return;
        }
        let Some(Attempt {
            source,
            target,
            discard,
            ..
        }) = self.forks.active.take()
        else {
            return;
        };
        self.forks.saved.retain(|intent| intent.target != target);
        if let Some(i) = self.forks.captures.iter().position(|(id, _)| *id == target) {
            let (_, capture) = self.forks.captures.swap_remove(i);
            if !discard
                && let Some(tab) = self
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
