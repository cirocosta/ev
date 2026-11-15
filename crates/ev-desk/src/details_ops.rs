//! What the reader's actions in the Details tab do to the window: the
//! clipboard, the saves of a title or a description, and the answers the
//! data plane sends back.

use std::sync::Arc;

use ev_live::{Command, GoalCommand, Outcome, RequestId, SessionKey};
use ev_ui::Ui;

use crate::app::Desk;
use crate::chrome::details::{Field, GoalAct, Out};
use crate::wiring::Mail;

/// A save that was sent and has not come back.
pub(crate) struct Save {
    pub key: SessionKey,
    pub request: RequestId,
    pub field: Field,
}

impl Desk {
    /// Applies what the tab reported for the session `key`.
    pub(crate) fn details_out(&mut self, ui: &mut Ui, key: &SessionKey, out: &mut Out) {
        if let Some(text) = out.copy.take() {
            ui.clipboard_set(&text);
        }
        if std::mem::take(&mut out.journal) {
            let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
            self.wiring.hub().journal_path(key, move |answer| {
                let answer = answer.map_err(|e| e.to_string());
                inbox.push(Mail::Journal(answer), &waker);
            });
        }
        if let Some((field, text)) = out.save.take() {
            self.save_field(key, field, text);
        }
        if let Some(act) = out.goal.take() {
            let goal = match act {
                GoalAct::Pause => GoalCommand::Pause,
                GoalAct::Resume => GoalCommand::Resume,
                GoalAct::Clear => GoalCommand::Clear,
            };
            self.wiring.hub().request(key, Command::Goal(goal));
        }
        if std::mem::take(&mut out.refresh) {
            self.refresh_label(key);
        }
        if std::mem::take(&mut out.instructions) {
            self.open_instructions(key);
        }
        if let Some(child) = out.child.take() {
            self.open_child(&child.machine, &child.id);
        }
        self.settle_saves();
    }

    /// Sends the text of an editor: a title or description to the
    /// server's metadata, a goal's new objective, or a fact for memory.
    fn save_field(&mut self, key: &SessionKey, field: Field, text: String) {
        let hub = self.wiring.hub();
        let command = match field {
            Field::Title => Command::SetMeta {
                title: Some(text),
                description: None,
                expect_title: None,
            },
            Field::Description => Command::SetMeta {
                title: None,
                description: Some(text),
                expect_title: None,
            },
            Field::Goal => Command::Goal(GoalCommand::Edit {
                objective: text,
                budget: 0,
            }),
            Field::Remember => {
                let draft = ev_live::FactDraft {
                    level: ev_protocol::LEVEL_SESSION.into(),
                    scope: key.id.to_string(),
                    text,
                    pinned: false,
                };
                let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
                let reply = key.clone();
                hub.add_fact(&key.machine, draft, move |answer| {
                    let answer = answer.map(drop).map_err(|e| e.to_string());
                    inbox.push(Mail::Remembered(reply, answer), &waker);
                });
                return;
            }
        };
        let request = hub.request(key, command);
        self.details_saves.push(Save {
            key: key.clone(),
            request,
            field,
        });
        self.again = true;
    }

    /// The store's answer to a fact the reader asked to remember.
    pub(crate) fn remembered(&mut self, key: &SessionKey, answer: Result<(), String>) {
        let edit = self
            .details
            .get_mut(key)
            .and_then(|d| d.edit.as_mut())
            .filter(|e| e.field == Field::Remember);
        match (answer, edit) {
            (Ok(()), Some(_)) => {
                if let Some(d) = self.details.get_mut(key) {
                    d.edit = None;
                }
                self.notify("Remembered for this session".to_owned());
            }
            (Ok(()), None) => self.notify("Remembered for this session".to_owned()),
            (Err(why), Some(edit)) => {
                edit.saving = false;
                edit.error = Some(format!("Could not remember: {why}"));
            }
            (Err(why), None) => self.notify(format!("Could not remember: {why}")),
        }
        self.again = true;
    }

    /// Asks the server to write the AI title and summary again. A title
    /// the reader set is kept.
    fn refresh_label(&mut self, key: &SessionKey) {
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        if let Some(d) = self.details.get_mut(key) {
            d.set_refreshing(true);
        }
        let reply = key.clone();
        self.wiring.hub().refresh_label(key, None, move |answer| {
            let answer = answer.map(drop).map_err(|e| e.to_string());
            inbox.push(Mail::Refreshed(reply, answer), &waker);
        });
        self.again = true;
    }

    /// The server's answer to a refresh of the label: the new label
    /// shows in the facts when its event arrives.
    pub(crate) fn refreshed(&mut self, key: &SessionKey, answer: Result<(), String>) {
        if let Some(d) = self.details.get_mut(key) {
            d.set_refreshing(false);
        }
        if let Err(why) = answer {
            self.notify(format!("Could not refresh the AI title and summary: {why}"));
        }
        self.again = true;
    }

    /// Opens the prompt inspector on the sources of the session's first
    /// turn, as the old viewer's "Inspect loaded context and prompt".
    fn open_instructions(&mut self, key: &SessionKey) {
        let turn = self.tabs.active_tab().and_then(|tab| {
            tab.data
                .snapshot()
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
    fn settle_saves(&mut self) {
        if self.details_saves.is_empty() {
            return;
        }
        let hub = self.wiring.hub();
        let requests = Arc::clone(&self.requests);
        let details = &mut self.details;
        self.details_saves.retain(|save| {
            let outcome = requests.outcome(&save.key, save.request);
            let Some(outcome) = outcome else {
                return !requests.evicted(&save.key, save.request);
            };
            let edit = details
                .get_mut(&save.key)
                .and_then(|d| d.edit.as_mut())
                .filter(|e| e.field == save.field);
            match outcome {
                Outcome::Pending => return true,
                Outcome::Accepted => {
                    if edit.is_some()
                        && let Some(d) = details.get_mut(&save.key)
                    {
                        d.edit = None;
                    }
                }
                Outcome::Failed(error) => {
                    if let Some(edit) = edit {
                        edit.saving = false;
                        edit.error = Some(format!("Could not save: {error}"));
                    }
                }
            }
            hub.acknowledge(&save.key, save.request);
            false
        });
        self.again = true;
    }

    /// Shows the panel on its Details tab, docked when it fits: a
    /// screenshot's pose.
    pub fn show_details(&mut self) {
        self.inspector_tab = crate::chrome::inspector::Tab::Details;
        if self.panel_fits() {
            self.inspector_open = true;
        } else {
            self.inspector_overlay = true;
        }
        self.again = true;
    }

    /// Shows the panel on its Files tab and opens the folders along
    /// `path`: a screenshot's pose. Their listings are asked for.
    pub fn show_files(&mut self, path: &[&str]) {
        self.show_details();
        self.inspector_tab = crate::chrome::inspector::Tab::Files;
        let Some(key) = self.tabs.active_tab().map(|t| t.key.clone()) else {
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

    /// Where the journal is: the file editor does not exist in this
    /// viewer yet, so the path is named instead of opened.
    pub(crate) fn journal_answer(&mut self, answer: Result<String, String>) {
        match answer {
            Ok(path) => self.notify(format!(
                "The session journal is {path} (the file editor is not built yet)"
            )),
            Err(why) => self.notify(format!("Could not find the journal: {why}")),
        }
    }
}
