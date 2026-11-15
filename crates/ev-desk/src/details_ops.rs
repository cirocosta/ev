//! What the reader's actions in the Details tab do to the window: the
//! clipboard, the saves of a title or a description, and the answers the
//! data plane sends back.

use std::sync::Arc;

use ev_live::{Command, Fate, GoalCommand, RequestId, SessionKey};
use ev_ui::Ui;

use crate::app::Desk;
use crate::chrome::details::{Details, Field, GoalAct, Out};
use crate::wiring::{Mail, Remember};

/// A save that was sent and has not come back.
pub(crate) struct Save {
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
        if let Some((field, text, generation)) = out.save.take() {
            self.save_field(key, field, text, generation);
        }
        if let Some(act) = out.goal.take() {
            let goal = match act {
                GoalAct::Pause => GoalCommand::Pause,
                GoalAct::Resume => GoalCommand::Resume,
                GoalAct::Clear => GoalCommand::Clear,
            };
            // one change at a time: the buttons are off while it is out
            if !self.details.get(key).is_some_and(Details::goal_busy) {
                let request = self.wiring.hub().request(key, Command::Goal(goal));
                if let Some(d) = self.details.get_mut(key) {
                    d.set_goal(true, None);
                }
                self.goal_sent.push(GoalSent {
                    key: key.clone(),
                    request,
                });
                self.again = true;
            }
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
        self.settle_goals();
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
    /// server's metadata, a goal's new objective, or a fact for memory.
    fn save_field(&mut self, key: &SessionKey, field: Field, text: String, generation: u64) {
        let hub = self.wiring.hub();
        let command = match field {
            Field::Title => Command::SetMeta {
                title: Some(text.clone()),
                description: None,
                expect_title: None,
            },
            Field::Description => Command::SetMeta {
                title: None,
                description: Some(text.clone()),
                expect_title: None,
            },
            Field::Goal => Command::Goal(GoalCommand::Edit {
                objective: text.clone(),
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
                let reply = Remember {
                    key: key.clone(),
                    generation,
                    sent: draft.text.clone(),
                };
                hub.add_fact(&key.machine, draft, move |answer| {
                    let answer = answer.map(drop).map_err(|e| e.to_string());
                    inbox.push(Mail::Remembered(reply, answer), &waker);
                });
                // "Saving" shows on the next frame
                self.again = true;
                return;
            }
        };
        let request = hub.request(key, command);
        self.details_saves.push(Save {
            key: key.clone(),
            request,
            field,
            generation,
            sent: text,
        });
        self.again = true;
    }

    /// The store's answer to a fact the reader asked to remember. It acts
    /// on the editor that sent it and on no other: a later editor holds
    /// text the answer knows nothing about. In the same editor, an
    /// accepted fact closes it only when the text is still what was sent.
    pub(crate) fn remembered(&mut self, asked: &Remember, answer: Result<(), String>) {
        let Remember {
            key,
            generation,
            sent,
        } = asked;
        let generation = *generation;
        let edit = self
            .details
            .get_mut(key)
            .and_then(|d| d.edit.open.as_mut())
            .filter(|e| e.field == Field::Remember && e.generation == generation);
        let told = match (answer, edit) {
            (Ok(()), Some(edit)) => {
                if edit.state.text().trim() == sent {
                    if let Some(d) = self.details.get_mut(key) {
                        d.edit.open = None;
                    }
                } else {
                    edit.saving = false;
                }
                "Remembered for this session".to_owned()
            }
            (Ok(()), None) => "Remembered for this session".to_owned(),
            (Err(why), Some(edit)) => {
                edit.saving = false;
                edit.error = Some(format!("Could not remember: {why}"));
                String::new()
            }
            (Err(why), None) => format!("Could not remember {}: {why}", quoted(sent)),
        };
        if !told.is_empty() {
            self.notify(told);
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
            match (fate, edit) {
                (Fate::Waiting, _) => return true,
                (Fate::Accepted, Some(edit)) => {
                    if edit.state.text().trim() == save.sent {
                        if let Some(d) = details.get_mut(&save.key) {
                            d.edit.open = None;
                        }
                    } else {
                        edit.saving = false;
                    }
                }
                (Fate::Accepted, None) => {}
                (Fate::Failed(error), Some(edit)) => {
                    edit.saving = false;
                    edit.error = Some(format!("Could not save: {error}"));
                }
                (Fate::Failed(error), None) if save.generation == 0 => {
                    told.push(format!("Could not save: {error}"));
                }
                (Fate::Failed(error), None) => {
                    told.push(format!("Could not save {}: {error}", quoted(&save.sent)));
                }
                (Fate::Unknown, Some(edit)) => {
                    edit.saving = false;
                    edit.error = Some(UNKNOWN.to_owned());
                }
                (Fate::Unknown, None) => told.push(UNKNOWN.to_owned()),
            }
            // an outcome dropped unread is not there to acknowledge
            if fate != Fate::Unknown {
                hub.acknowledge(&save.key, save.request);
            }
            false
        });
        for line in told {
            self.notify(line);
        }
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
