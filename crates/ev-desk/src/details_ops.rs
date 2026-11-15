//! What the reader's actions in the Details tab do to the window: the
//! clipboard, the saves of a title or a description, and the answers the
//! data plane sends back.

use std::sync::Arc;

use ev_live::{Command, Outcome, RequestId, SessionKey};
use ev_ui::Ui;

use crate::app::Desk;
use crate::chrome::details::{Field, Out};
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
            let (title, description) = match field {
                Field::Title => (Some(text), None),
                Field::Description => (None, Some(text)),
            };
            let request = self.wiring.hub().request(
                key,
                Command::SetMeta {
                    title,
                    description,
                    expect_title: None,
                },
            );
            self.details_saves.push(Save {
                key: key.clone(),
                request,
                field,
            });
            self.again = true;
        }
        self.settle_saves();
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
