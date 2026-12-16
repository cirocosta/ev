//! Search the same client-local inputs that Up and Down recall.
use std::sync::Arc;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthStr as _;

use super::{Draft, Reconnect, Recovery, Ui, commands};

pub(super) const LIMIT: usize = 100;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Entry {
    pub text: String,
    pub goal_target: Option<Arc<GoalTarget>>,
}

impl Entry {
    pub(super) fn plain(text: String) -> Self {
        Self {
            text,
            goal_target: None,
        }
    }
}

// history survives session switches. even identical goals in another
// attachment must not inherit a previous edit or confirmation.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct GoalTarget {
    pub generation: u64,
    pub expect: ev_protocol::command::ExpectGoal,
}

#[derive(Default)]
pub(super) struct Search {
    pub(super) query: Draft,
    // a small window around the match, so streamed redraws never rescan history.
    hit: Option<(usize, Draft)>,
    // a journal update can replace the result while Enter is in the input queue.
    pub(super) accept_since: u64,
}

impl Search {
    fn select(&mut self, ui: &Ui<'_>, indices: impl Iterator<Item = usize>) {
        for index in indices {
            let text = if index == ui.recalled {
                &*ui.draft
            } else {
                ui.edits
                    .get(&index)
                    .map_or(ui.history[index].text.as_str(), |edit| edit)
            };
            if let Some(at) = text.find(&*self.query) {
                self.hit = Some((index, Draft::excerpt(text, at)));
                break;
            }
        }
    }

    fn latest(&mut self, ui: &Ui<'_>) {
        self.hit = None;
        if !self.query.is_empty() {
            self.select(ui, (0..ui.history.len()).rev());
        }
    }

    pub(super) fn status(&self, ui: &Ui<'_>, columns: usize) -> String {
        if let Some(reason) = ui.search_blocked() {
            return format!("{reason} · Esc returns to the prompt");
        }
        let owner = if !ui.controls() {
            "observing · "
        } else if !ui.turn.is_empty() {
            "working · "
        } else {
            ""
        };
        let mut line = if let Some((_, preview)) = &self.hit {
            let budget = columns.saturating_sub(owner.chars().count() + 9);
            let (text, _) = preview.display(budget);
            format!("{owner}match: {text}")
        } else if ui.history.is_empty() {
            format!("{owner}no previous inputs here")
        } else if self.query.is_empty() {
            format!("{owner}type to search")
        } else {
            format!("{owner}no matching input")
        };
        // Never shorten a match to make room for help.
        let keys: &[&str] = if self.hit.is_some() {
            &["Enter to edit", "↑/↓ browse", "Esc cancel"]
        } else if !ui.history.is_empty() && self.query.is_empty() {
            &["↑/↓ browse", "Esc cancel"]
        } else {
            &["Esc cancel"]
        };
        for key in keys {
            if line.width() + 5 + key.width() > columns.saturating_sub(3) {
                break;
            }
            line.push_str("  ·  ");
            line.push_str(key);
        }
        line
    }
}

impl Ui<'_> {
    pub(super) fn search_blocked(&self) -> Option<&'static str> {
        let controls = self.controls();
        if self.transition {
            Some("changing sessions")
        } else if self.reconnect == Reconnect::Disconnected {
            Some("disconnected")
        } else if !self.live || self.reconnect == Reconnect::Replaying {
            Some("replaying session")
        } else if controls && self.approval.is_some() {
            Some("approval pending")
        } else if controls && self.question.is_some() {
            Some("answer pending")
        } else {
            None
        }
    }

    pub(super) fn search_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let previous = ctrl && key.code == KeyCode::Char('r');
        if ctrl && key.code == KeyCode::Char('z') {
            return false;
        }
        let Some(mut search) = self.search.take() else {
            if previous && self.search_blocked().is_none() {
                self.search = Some(Search::default());
            }
            return previous;
        };
        if key.code == KeyCode::Esc || ctrl && key.code == KeyCode::Char('c') {
            return true;
        }
        // a key intended for search must never answer an intervening approval.
        if self.search_blocked().is_some() {
            self.search = Some(search);
            return true;
        }
        let index = search.hit.as_ref().map(|(index, _)| *index);
        match key.code {
            _ if previous || key.code == KeyCode::Up => {
                search.select(self, (0..index.unwrap_or(self.history.len())).rev());
            }
            KeyCode::Down => {
                if let Some(index) = index {
                    search.select(self, index + 1..self.history.len());
                }
            }
            KeyCode::Enter if key.modifiers.is_empty() => {
                if let Some(index) = index {
                    self.recall(index);
                    return true;
                }
            }
            _ => {
                let before = search.query.len();
                search.query.edit_with_cut(key, &mut self.last_cut);
                if search.query.len() != before {
                    search.latest(self);
                }
            }
        }
        self.search = Some(search);
        true
    }

    pub(super) fn paste(&mut self, text: &str) {
        self.goal_confirmation = None;
        if let Some(picker) = &mut self.file_picker {
            picker.paste(text);
        } else if let Some(mut search) = self.search.take() {
            if self.search_blocked().is_none() {
                search.query.insert(text);
                search.latest(self);
            }
            self.search = Some(search);
        } else {
            self.draft.insert(text);
        }
    }

    /// Keep a prompt available without replacing the draft currently being edited.
    pub(super) fn keep_initial_prompt(&mut self, prompt: &str) {
        let spelling = commands::message_spelling(prompt);
        if self.draft.is_empty() {
            self.recover_draft(&spelling);
        } else if !self
            .history
            .iter()
            .any(|entry| entry.text.as_str() == spelling.as_ref())
        {
            if self.history.len() >= LIMIT {
                self.history.remove(0);
                self.recalled = self.recalled.saturating_sub(1);
                self.edits = std::mem::take(&mut self.edits)
                    .into_iter()
                    .filter_map(|(row, draft)| row.checked_sub(1).map(|row| (row, draft)))
                    .collect();
            }
            let end = self.history.len();
            if self.recalled == end {
                self.recalled += 1;
            }
            if let Some(draft) = self.edits.remove(&end) {
                self.edits.insert(end + 1, draft);
            }
            self.history.push(Entry::plain(spelling.into_owned()));
        }
    }

    /// A server acknowledgement or failure can change a recalled draft while
    /// it is a search result. Refresh the preview without taking keyboard focus.
    pub(super) fn recover_draft(&mut self, text: &str) {
        self.goal_confirmation = None;
        self.cancel_file_picker();
        if &*self.draft != text {
            self.painted_prompt.draft_changed();
        }
        self.draft.set(text);
        if self.recalled < self.history.len() {
            self.refresh_search();
        }
    }

    /// A recovery can be parked on a different history row from the visible draft.
    pub(super) fn settle_recovery(&mut self, matches: impl Fn(&Recovery) -> bool, clear: bool) {
        let had_text = !self.draft.is_empty();
        let selected = self
            .search
            .as_ref()
            .and_then(|s| s.hit.as_ref())
            .map(|(row, _)| *row);
        let mut selection_cleared = false;
        let drafts = std::iter::once((self.recalled, &mut self.draft))
            .chain(self.edits.iter_mut().map(|(&row, draft)| (row, draft)));
        for (row, draft) in drafts {
            if draft.recovery.as_ref().is_some_and(&matches) {
                draft.recovery = None;
                if clear {
                    draft.clear();
                    selection_cleared |= selected == Some(row);
                }
            }
        }
        if had_text && self.draft.is_empty() && self.search.is_none() {
            self.cancel_file_picker();
            self.painted_prompt.draft_changed();
        }
        if selection_cleared {
            self.refresh_search();
        }
    }

    pub(super) fn refresh_search(&mut self) {
        if let Some(mut search) = self.search.take() {
            search.latest(self);
            search.accept_since = self.painted_prompt.draft_changed();
            self.search = Some(search);
        }
    }
}
