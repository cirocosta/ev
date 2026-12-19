//! What the reader's actions in the Details tab do to the window: the
//! clipboard, the saves of a title or a description, and the answers the
//! data plane sends back.

use std::sync::Arc;

use ev_live::{Command, Fate, GoalCommand, Outcome, RequestId, SessionKey, Status};
use ev_protocol::command::{ExpectGoal, ExpectTitle};
use ev_ui::{Id, Ui};

use crate::app::{Desk, NoticeHost};
use crate::chrome::details::{Field, FieldSave, GoalAct, GoalWitness, Out, TranscriptWitness};
use crate::memory_ops::Owner;
use crate::pane_ops::Origin;
use crate::panes::Resource;
use crate::wiring::Mail;

/// A save that was sent and has not come back.
pub(crate) struct Save {
    pub serial: u64,
    pub key: SessionKey,
    pub request: RequestId,
    pub field: Field,
    /// The editor that sent it; 0 for a reset, which has none.
    pub generation: u64,
    /// The text that was sent.
    pub sent: String,
}

/// A change of the goal that was sent and has not come back.
pub(crate) struct GoalSent {
    pub key: SessionKey,
    pub request: RequestId,
}

/// What a person recognizes a save by: the start of its text.
fn quoted(text: &str) -> String {
    const SHOWN: usize = 40;
    let head: String = text.chars().take(SHOWN).collect();
    let more = if text.chars().count() > SHOWN {
        "\u{2026}"
    } else {
        ""
    };
    format!("\u{201c}{head}{more}\u{201d}")
}

/// What the editor says when a save's outcome was dropped unread.
const UNKNOWN: &str = "The result of the save is unknown. Your text is kept; \
                       saving again writes the same text.";
const UNKNOWN_TITLE: &str =
    "The result of the save is unknown. Check the current title before saving again.";

fn goal_target(
    hub: &ev_live::Hub,
    key: &SessionKey,
    shown: &GoalWitness,
) -> Option<(ExpectGoal, ev_live::SubmitBinding)> {
    let goal = shown.goal.as_ref();
    if goal.status == ev_protocol::GOAL_CLEARED {
        return None;
    }
    let binding = hub.submit_binding(key);
    shown
        .binding
        .same_owner(&binding)
        .then(|| (ExpectGoal::from(goal), binding))
}

impl Desk {
    /// Opens the existing Details title editor for an explicit rename.
    pub(crate) fn begin_rename(
        &mut self,
        origin: Origin,
        key: &SessionKey,
        prefill: Option<&str>,
    ) -> bool {
        if self.panes.command() != origin.0 || !self.origin_live(origin) {
            return false;
        }
        if self
            .details
            .get(key)
            .and_then(|details| details.edit.open.as_ref())
            .is_some_and(|edit| edit.field != Field::Title)
        {
            self.notify("Finish the current Details edit before renaming".to_owned());
            return false;
        }
        if self.covered() {
            self.open_session_in(origin, key);
        }
        self.open_rename_details(origin.0, key);
        let Some(serial) = self.views.find_details(key) else {
            return false;
        };
        if self.command_resource() != Some(Resource::View(serial)) {
            return false;
        }
        let Some(tab) = self.tabs.find(key).and_then(|at| self.tabs.get(at)) else {
            return false;
        };
        let session = Resource::Session(tab.serial);
        let return_to = if matches!(origin.1, Some(Resource::Session(_))) {
            origin
        } else {
            (
                self.panes.placement(session).unwrap_or(origin.0),
                Some(session),
            )
        };
        let directory = self.wiring.directory().load();
        let facts = tab.data.facts();
        let title = prefill
            .or_else(|| facts.resolved_title())
            .or_else(|| directory.session(key).map(|summary| summary.title.as_ref()))
            .unwrap_or("");
        self.details.entry(key.clone()).or_default().rename(
            title,
            (facts.status == Status::Live).then(|| ExpectTitle {
                title: facts.facts.meta_title.as_deref().cloned(),
            }),
            prefill.is_none(),
            return_to,
        );
        self.again = true;
        true
    }

    fn return_from_rename(&mut self, (pane, resource): Origin) {
        if let Some(resource) = resource
            && !self.covered()
            && self.panes.placement(resource) == Some(pane)
        {
            self.show_resource(resource);
        }
    }

    /// Applies what the tab reported for the session `key`.
    pub(crate) fn details_out(
        &mut self,
        ui: &mut Ui,
        serial: u64,
        key: &SessionKey,
        snap: &ev_live::SessionSnap,
        out: &mut Out,
    ) {
        if let Some((order, text)) = out.copy.take() {
            ui.clipboard_set_at(&text, order);
        }
        if let Some(order) = out.journal.take()
            && let Some(request) = ui.clipboard_request_at(order)
        {
            let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
            self.wiring.hub().journal_path(key, move |answer| {
                let answer = answer.map_err(|why| {
                    (
                        NoticeHost::Resource(Resource::View(serial)),
                        format!("could not find the journal: {why}"),
                    )
                });
                inbox.push(Mail::ClipboardCopy(request, answer), &waker);
            });
        }
        if let Some(witness) = out.open_transcript.take() {
            self.request_transcript(serial, key, snap, witness);
        }
        if let Some(save) = out.save.take() {
            self.save_field(serial, key, save);
        }
        if let Some(action) = out.goal.take()
            && let Some(details) = self.details.get_mut(key)
            && !details.goal_busy()
        {
            let hub = self.wiring.hub();
            let result = action.and_then(|(act, shown)| {
                let (expect, binding) = goal_target(hub, key, &shown)
                    .ok_or("The goal is unavailable. Review it before acting.")?;
                let goal = match act {
                    GoalAct::Pause => GoalCommand::Pause(expect),
                    GoalAct::Resume => GoalCommand::Resume(expect),
                    GoalAct::Clear => GoalCommand::Clear(expect),
                };
                Ok(hub.request_submit(key, Command::Goal(goal), binding))
            });
            match result {
                Ok(request) => {
                    details.set_goal(true, None);
                    self.goal_sent.push(GoalSent {
                        key: key.clone(),
                        request,
                    });
                }
                Err(message) => details.set_goal(false, Some(message.into())),
            }
            self.again = true;
        }
        if std::mem::take(&mut out.refresh) {
            self.refresh_label(serial, key);
        }
        if std::mem::take(&mut out.instructions) {
            self.open_instructions(key);
        }
        if let Some(child) = out.child.take()
            && let Some(origin) = self.resource_origin(crate::panes::Resource::View(serial))
        {
            self.open_child_in(origin, &child.machine, &child.id);
        }
        if let Some(send) = out.memory.take() {
            self.memory_send(&Owner::Session(key.clone()), send);
        }
        if let Some(origin) = out.rename_return.take()
            && self.command_resource() == Some(Resource::View(serial))
        {
            self.return_from_rename(origin);
        }
        self.settle_goals();
    }

    fn request_transcript(
        &mut self,
        serial: u64,
        key: &SessionKey,
        snap: &ev_live::SessionSnap,
        witness: Result<TranscriptWitness, &'static str>,
    ) {
        let host = NoticeHost::Resource(Resource::View(serial));
        if self.local.is_some() || snap.facts.pod_workspace.is_some() {
            self.notify_at(
                host,
                "Open Transcript requires a session with native file access".into(),
            );
            return;
        }
        let witness = match witness {
            Ok(witness)
                if witness.serial == serial && self.transcript_owner_is_current(key, &witness) =>
            {
                witness
            }
            Ok(_) => {
                self.notify_at(
                    host,
                    "Could not open transcript: the session changed".into(),
                );
                return;
            }
            Err(why) => {
                self.notify_at(host, format!("Could not open transcript: {why}"));
                return;
            }
        };
        let registration = match self
            .wiring
            .hub()
            .transcript_route(&key.machine, &witness.origin)
        {
            Ok(route) => route,
            Err(why) => {
                self.notify_at(host, format!("Could not open transcript: {why}"));
                return;
            }
        };
        let Some(details) = self.details.get_mut(key) else {
            return;
        };
        details.transcript_ticket += 1;
        let ticket = details.transcript_ticket;
        let expected = witness.incarnation.clone();
        let reply_key = key.clone();
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        self.wiring
            .hub()
            .transcript(key, expected, registration.clone(), move |answer| {
                inbox.push(
                    Mail::TranscriptRead(crate::wiring::TranscriptRead {
                        witness,
                        registration,
                        key: reply_key,
                        ticket,
                        answer,
                    }),
                    &waker,
                );
            });
    }

    fn transcript_owner_is_current(&self, key: &SessionKey, witness: &TranscriptWitness) -> bool {
        self.views.find_details(key) == Some(witness.serial)
            && self.local.is_none()
            && self
                .tabs
                .find(key)
                .and_then(|at| self.tabs.get(at))
                .is_some_and(|tab| {
                    let snap = tab.data.slot().load();
                    snap.facts.pod_workspace.is_none()
                        && snap.transcript_owner()
                            == Some((witness.incarnation.as_str(), &witness.origin))
                })
    }

    pub(crate) fn finish_transcript_reads(&mut self) {
        for reply in std::mem::take(&mut self.transcript_reads) {
            let resource = Resource::View(reply.witness.serial);
            let Some((pane, _)) = self.resource_origin(resource) else {
                continue;
            };
            if pane != self.panes.command()
                || !self
                    .details
                    .get(&reply.key)
                    .is_some_and(|d| d.transcript_ticket == reply.ticket)
                || !self.transcript_owner_is_current(&reply.key, &reply.witness)
                || !reply.registration.is_current()
                || self
                    .wiring
                    .hub()
                    .registered_route(&reply.key.machine)
                    .as_ref()
                    != Some(&reply.registration)
            {
                continue;
            }
            let why = match reply.answer {
                Ok(text) => {
                    self.open_transcript_file(pane, &reply.key, text);
                    continue;
                }
                Err(error) => error.to_string(),
            };
            self.notify_at(
                NoticeHost::Resource(resource),
                format!("Could not open transcript: {why}"),
            );
        }
    }

    /// Follows the changes of the goal that were sent: the goal itself
    /// changes when its event arrives in the journal, so an acceptance
    /// only turns the buttons on again. A failure is shown in the Goal
    /// section, and so is an outcome the hub dropped unread.
    fn settle_goals(&mut self) {
        if self.goal_sent.is_empty() {
            return;
        }
        let hub = self.wiring.hub();
        let requests = Arc::clone(&self.requests);
        let details = &mut self.details;
        self.goal_sent.retain(|sent| {
            let (busy, error, acknowledge) = match requests.fate(&sent.key, sent.request) {
                Fate::Waiting => return true,
                Fate::Accepted => (false, None, true),
                // the request left and the server may have acted: not a
                // refusal, and the goal above shows what became of it
                Fate::Failed(error) if error.is_uncertain() => (
                    false,
                    Some(format!(
                        "The goal change may have been applied: {error}. Check the \
                         goal above; the buttons work again."
                    )),
                    true,
                ),
                Fate::Failed(error) => (
                    false,
                    Some(format!("Could not change the goal: {error}")),
                    true,
                ),
                // pause, resume and clear repeat to the same end
                Fate::Unknown => (
                    false,
                    Some(
                        "The result of changing the goal is unknown. Check the goal \
                         above; the buttons work again."
                            .to_owned(),
                    ),
                    false,
                ),
            };
            if let Some(d) = details.get_mut(&sent.key) {
                d.set_goal(busy, error);
            }
            if acknowledge {
                hub.acknowledge(&sent.key, sent.request);
            }
            false
        });
        self.again = true;
    }

    /// Sends the text of an editor: a title or description to the
    /// server's metadata, or a goal's new objective.
    fn save_field(&mut self, serial: u64, key: &SessionKey, save: FieldSave) {
        let FieldSave {
            field,
            text,
            generation,
            expect_title,
            goal_base,
        } = save;
        let hub = self.wiring.hub();
        let request = match field {
            Field::Goal => {
                let Some((expect, binding)) = goal_base
                    .as_ref()
                    .and_then(|base| goal_target(hub, key, base))
                else {
                    if let Some(edit) = self
                        .details
                        .get_mut(key)
                        .and_then(|details| details.edit.open.as_mut())
                        && edit.generation == generation
                    {
                        edit.saving = false;
                        edit.error = Some("The goal is unavailable; your draft is kept.".into());
                    }
                    self.again = true;
                    return;
                };
                hub.request_submit(
                    key,
                    Command::Goal(GoalCommand::Edit {
                        objective: text.clone(),
                        expect,
                    }),
                    binding,
                )
            }
            Field::Title => hub.request(
                key,
                Command::SetMeta {
                    title: Some(text.clone()),
                    description: None,
                    expect_title,
                },
            ),
            Field::Description => hub.request(
                key,
                Command::SetMeta {
                    title: None,
                    description: Some(text.clone()),
                    expect_title: None,
                },
            ),
        };
        self.details_saves.push(Save {
            serial,
            key: key.clone(),
            request,
            field,
            generation,
            sent: text,
        });
        self.again = true;
    }

    /// Asks the server to write the AI title and summary again. A title
    /// the reader set is kept.
    fn refresh_label(&mut self, serial: u64, key: &SessionKey) {
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        if let Some(d) = self.details.get_mut(key) {
            d.set_refreshing(true);
        }
        let reply = key.clone();
        self.wiring.hub().refresh_label(key, None, move |answer| {
            let answer = answer.map(drop).map_err(|e| e.to_string());
            inbox.push(Mail::Refreshed(serial, reply, answer), &waker);
        });
        self.again = true;
    }

    /// The server's answer to a refresh of the label: the new label
    /// shows in the facts when its event arrives.
    pub(crate) fn refreshed(&mut self, serial: u64, key: &SessionKey, answer: Result<(), String>) {
        if let Some(d) = self.details.get_mut(key) {
            d.set_refreshing(false);
        }
        if let Err(why) = answer {
            self.notify_at(
                NoticeHost::Resource(Resource::View(serial)),
                format!("Could not refresh the AI title and summary: {why}"),
            );
        }
        self.again = true;
    }

    /// Opens the prompt inspector on the sources of the session's first
    /// turn, as the old viewer's "Inspect loaded context and prompt".
    fn open_instructions(&mut self, key: &SessionKey) {
        let turn = self.tabs.active_tab().and_then(|tab| {
            tab.data
                .facts()
                .rows
                .iter()
                .find(|r| matches!(&*r.body, ev_live::RowBody::Turn(_)))
                .map(|r| r.id.0)
        });
        match turn {
            Some(turn) => self.open_prompt(key, turn),
            None => self.notify("No turn has run yet: no prompt to inspect".to_owned()),
        }
    }

    /// Closes the editor of a save the server accepted, and shows why one
    /// failed in it. A reset has no editor open: it only waits.
    /// Called after all panes have read their input for this frame.
    pub(crate) fn settle_details_saves(&mut self, focused: Option<Id>) {
        if self.details_saves.is_empty() {
            return;
        }
        let pending = self.details_saves.len();
        let hub = self.wiring.hub();
        let requests = Arc::clone(&self.requests);
        let current = self.command_resource();
        let views = &self.views;
        let details = &mut self.details;
        let mut rename_return = None;
        let mut told = Vec::new();
        self.details_saves.retain(|save| {
            let fate = requests.fate(&save.key, save.request);
            if fate == Fate::Waiting {
                return true;
            }
            // only the editor that sent the save hears of it: a newer one
            // holds text this answer knows nothing about
            let edit = details
                .get_mut(&save.key)
                .and_then(|d| d.edit.open.as_mut())
                .filter(|e| e.field == save.field && e.generation == save.generation);
            let unknown = if save.field == Field::Title {
                UNKNOWN_TITLE
            } else {
                UNKNOWN
            };
            match (fate, edit) {
                (Fate::Waiting, _) => return true,
                (Fate::Accepted, Some(edit)) => {
                    if edit.state.text().trim() == save.sent {
                        if let Some(serial) = views.find_details(&save.key)
                            && current == Some(Resource::View(serial))
                        {
                            rename_return = edit.rename_return(focused);
                        }
                        if let Some(d) = details.get_mut(&save.key) {
                            d.edit.open = None;
                        }
                    } else {
                        edit.saving = false;
                        if let Some(Outcome::TitleSaved(receipt)) =
                            requests.outcome(&save.key, save.request)
                        {
                            edit.title_base = Some(ExpectTitle {
                                title: receipt.title.clone(),
                            });
                            edit.title_through = receipt.seq;
                        }
                    }
                }
                (Fate::Accepted, None) => {}
                (Fate::Failed(error), Some(edit)) => {
                    edit.saving = false;
                    edit.error = Some(if save.field == Field::Title && error.is_uncertain() {
                        UNKNOWN_TITLE.to_owned()
                    } else {
                        format!("Could not save: {error}")
                    });
                }
                (Fate::Failed(error), None)
                    if save.field == Field::Title && error.is_uncertain() =>
                {
                    told.push((save.serial, UNKNOWN_TITLE.to_owned()));
                }
                (Fate::Failed(error), None) if save.generation == 0 => {
                    told.push((save.serial, format!("Could not save: {error}")));
                }
                (Fate::Failed(error), None) => {
                    told.push((
                        save.serial,
                        format!("Could not save {}: {error}", quoted(&save.sent)),
                    ));
                }
                (Fate::Unknown, Some(edit)) => {
                    edit.saving = false;
                    edit.error = Some(unknown.to_owned());
                }
                (Fate::Unknown, None) => told.push((save.serial, unknown.to_owned())),
            }
            // an outcome dropped unread is not there to acknowledge
            if fate != Fate::Unknown {
                hub.acknowledge(&save.key, save.request);
            }
            false
        });
        for (serial, line) in told {
            self.notify_at(NoticeHost::Resource(Resource::View(serial)), line);
        }
        if let Some(origin) = rename_return {
            self.return_from_rename(origin);
        }
        self.again |= self.details_saves.len() != pending;
    }

    /// Shows the Details view of the active session: a screenshot's
    /// pose.
    pub fn show_details(&mut self) {
        self.open_details_view();
    }

    /// Shows the Files view and opens the folders along `path`: a
    /// screenshot's pose. Their listings are asked for.
    pub fn show_files(&mut self, path: &[&str]) {
        self.open_files_view();
        let Some(key) = self.active_key().cloned() else {
            return;
        };
        let tree = self.files.entry(key.clone()).or_default();
        let mut paths = tree.open_along(path);
        paths.insert(0, String::new());
        tree.mark_started();
        for p in paths {
            self.list_folder(&key, &p);
        }
    }

    /// Opens the sections of the active session's Details: a
    /// screenshot's pose.
    pub fn unfold_details(&mut self, titles: &[&str]) {
        let Some(key) = self.tabs.active_tab().map(|t| t.key.clone()) else {
            return;
        };
        let details = self.details.entry(key).or_default();
        for title in titles {
            details.unfold(title);
        }
        self.again = true;
    }
}
