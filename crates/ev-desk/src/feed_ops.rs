//! What the reader's actions in the feed and the composer do to the
//! window: a click on a region of a row, a button of the composer, the
//! child sessions, and the links.
//!
//! A click arrives with the row it landed on and the id of the hit region
//! (see `feed::hit`); the row is looked up in the snapshot the view shows,
//! so a region's id holds no strings.

use ev_live::{Command as Cmd, RowBody, SessionKey};
use ev_ui::{Click, Ui};

use crate::app::Desk;
use crate::chrome::composer::{self, Action, Outcome, Send};
use crate::feed::hit::Hit;
use crate::ops::find;

impl Desk {
    /// Carries out a click on the active feed.
    pub fn feed_click(&mut self, click: &Click) {
        let Some(hit) = click.hit.hit.and_then(Hit::decode) else {
            return;
        };
        let (index, id) = (click.hit.index, click.hit.id);
        let Some(tab) = self.tabs.active_tab_mut() else {
            return;
        };
        let Some(row) = tab.data.row(index).filter(|r| r.id.0 == id) else {
            return;
        };
        match hit {
            Hit::Fold => {
                self.toggle_fold(index);
            }
            Hit::ShowMore => {
                let head = tab.data.head_of_chunks(index);
                self.toggle_fold(head);
            }
            Hit::Clip => {
                // the control sits on the cut row (closed) or on the last
                // row (open): both answer for the message's cut row
                if let Some(cut) = tab.data.cut_row(index) {
                    self.toggle_fold(cut);
                }
            }
            Hit::Link(span) => {
                if let RowBody::Text(block) = &*row.body
                    && let Some(url) = block
                        .spans
                        .get(span as usize)
                        .and_then(|s| s.link.as_deref())
                {
                    (self.opener)(url);
                }
            }
            Hit::OpenFile => {
                if let RowBody::Diff(chunk) = &*row.body {
                    (self.opener)(&format!("file://{}", chunk.path));
                }
            }
            Hit::OpenChild => {
                if let RowBody::Child(child) = &*row.body {
                    let machine = if child.machine.is_empty() {
                        tab.key.machine.to_string()
                    } else {
                        child.machine.to_string()
                    };
                    let key = child.key.to_string();
                    self.open_child(&machine, &key);
                }
            }
            Hit::OpenSettings => self.settings_open = true,
            Hit::Composer => {
                tab.data.composer.focus();
                self.again = true;
            }
        }
        self.again = true;
    }

    /// Opens a subagent's session in a tab: at once when a machine lists
    /// it, otherwise when one does (the call may name only a prefix).
    pub fn open_child(&mut self, machine: &str, id: &str) {
        let exact = SessionKey::new(machine, id);
        let wants = [(id.to_owned(), false)];
        let found = find(self.sidebar.snapshot(), &wants);
        let key = found
            .into_iter()
            .find(|k| *k.machine == *machine)
            .unwrap_or(exact);
        let listed = self
            .sidebar
            .snapshot()
            .rows
            .iter()
            .any(|summary| summary.key == key);
        if listed {
            self.open_session(&key);
        } else {
            // the directory may not list it yet: wait for it
            self.want(id, false);
        }
    }

    /// Carries out what the composer reported in a frame.
    pub fn composer_outcome(&mut self, out: &Outcome) {
        let generation = self.requests_seen;
        let Some(tab) = self.tabs.active_tab_mut() else {
            return;
        };
        let hub = self.wiring.hub();
        let snap = std::sync::Arc::clone(tab.data.snapshot());
        let key = tab.key.clone();
        let question = snap.question.as_deref();
        let composer = &mut tab.data.composer;
        // Enter steers a running turn; Cmd-Enter queues; with no turn
        // both start one
        let mode = |queue: bool| {
            if snap.running && !queue {
                Send::Steer
            } else {
                Send::Queue
            }
        };
        if let Some(queue) = out.submitted {
            match question {
                Some(question) => {
                    composer::answer_in_words(composer, hub, &key, question);
                }
                None => {
                    composer.submit(hub, &key, generation, (mode(queue), snap.closed));
                }
            }
        }
        if out.take_control {
            composer.take_control_and_send(hub, &key, generation, mode(false));
        }
        if let (Some(index), Some(question)) = (out.option, question) {
            composer::pick(composer, hub, &key, question, index);
        }
        if out.send_picked
            && let Some(question) = question
        {
            composer::send_picked(composer, hub, &key, question);
        }
        if out.back {
            composer::back(composer);
        }
        let mut action = out.action.clone();
        if out.escape {
            // Esc stops the turn that runs; with none it returns to the feed
            if snap.running {
                action = Some(Action::Stop);
            } else {
                self.focus_feed = true;
            }
        }
        match action {
            Some(Action::Stop) => {
                composer.claim_if_needed(hub, &key);
                hub.request(
                    &key,
                    Cmd::Interrupt {
                        turn: String::new(),
                    },
                );
            }
            Some(Action::Approve) => {
                composer.claim_if_needed(hub, &key);
                self.decide(true);
            }
            Some(Action::Deny) => {
                composer.claim_if_needed(hub, &key);
                self.decide(false);
            }
            None => {}
        }
        self.again = true;
    }

    /// Begins a search in the active feed (Cmd-F), or goes back to the
    /// field of the one that runs.
    pub fn start_search(&mut self) {
        let waker = self.cx.waker.clone();
        if self.settings_open {
            return;
        }
        if let Some(tab) = self.tabs.active_tab_mut() {
            tab.data.start_search(&waker);
            self.again = true;
        }
    }

    /// What the reader did in the search bar.
    pub(crate) fn search_outcome(&mut self, out: crate::chrome::search::Outcome, ui: &mut Ui) {
        let Some(tab) = self.tabs.active_tab_mut() else {
            return;
        };
        let mut opened = false;
        if out.changed {
            tab.data.search_changed();
        }
        if out.submitted
            && let Some(search) = tab.data.search()
        {
            // Enter keeps the query and gives the feed the keyboard
            search.keep();
            self.focus_feed = true;
        }
        if out.escaped {
            if tab.data.search_restore() {
                self.focus_feed = true;
            } else {
                tab.data.leave_search(ui);
            }
        }
        if out.previous || out.next {
            opened = tab.data.search_step(out.next, ui);
        }
        if opened {
            self.remember_folds();
        }
        self.again = true;
    }

    /// What the reader did with the keys while the feed had them: `/`
    /// starts a search or edits its query, `n` and `N` move between
    /// matches, Esc leaves.
    pub(crate) fn feed_keys(&mut self, keys: crate::page::FeedKeys, ui: &mut Ui) {
        let waker = self.cx.waker.clone();
        let Some(tab) = self.tabs.active_tab_mut() else {
            return;
        };
        let mut opened = false;
        if keys.slash {
            tab.data.start_search(&waker);
        } else if tab.data.searching() {
            if keys.next || keys.previous {
                opened = tab.data.search_step(keys.next, ui);
            } else if keys.escape {
                tab.data.leave_search(ui);
            }
        }
        if opened {
            self.remember_folds();
        }
        if keys != crate::page::FeedKeys::default() {
            self.again = true;
        }
    }

    /// What the reader pressed while the sidebar's list had the keyboard:
    /// Up and Down move the cursor, Enter opens the row it is on, Esc
    /// returns the keyboard to the window.
    pub(crate) fn sidebar_keys(&mut self, keys: crate::page::SideKeys, focused: bool, ui: &mut Ui) {
        if !focused {
            // the cursor shows only while the list has the keyboard
            self.sidebar.set_cursor(None);
            return;
        }
        if keys.step != 0 || self.sidebar.cursor().is_none() {
            // the first press starts at the row of the session on screen,
            // else at the top
            let from = self.active_index().unwrap_or(0);
            let step = keys.step;
            let started = self.sidebar.cursor().is_some();
            let at = if started || step == 0 {
                self.sidebar.move_cursor(step, from)
            } else {
                self.sidebar.set_cursor(Some(from));
                self.sidebar.cursor()
            };
            if let Some(id) = at
                .and_then(|at| self.sidebar.row(at))
                .map(|r| ev_ui::surface::Row::id(&r))
            {
                self.sidebar.view().reveal(ui, id);
            }
            self.again = true;
        }
        if keys.open
            && let Some(at) = self.sidebar.cursor()
        {
            self.click_row(at);
        }
        if keys.leave {
            self.sidebar.set_cursor(None);
            self.focus_feed = true;
            self.again = true;
        }
    }

    /// The index in the sidebar of the session on screen, when it is
    /// among the rows near the view.
    fn active_index(&mut self) -> Option<usize> {
        let id = self.active_row_id()?;
        let layout = self.sidebar.view().layout()?.rows_in_view.clone();
        layout.into_iter().find(|&at| {
            self.sidebar
                .row(at)
                .is_some_and(|row| ev_ui::surface::Row::id(&row) == id)
        })
    }

    /// Hands the records the folds of the active session.
    pub(crate) fn remember_folds(&mut self) {
        let compact = self.compact.on();
        if let (Some(persist), Some(tab)) = (&self.persist, self.tabs.active_tab()) {
            persist.folds(&tab.key, &tab.data.folds(), compact);
        }
    }

    /// Hands the records the draft of the active session when it changed.
    pub(crate) fn remember_draft(&mut self) {
        let Some(persist) = &self.persist else {
            return;
        };
        for tab in self.tabs.iter_mut() {
            if let Some(text) = tab.data.composer.changed_draft() {
                persist.draft(&tab.key, text);
            }
        }
    }

    /// Moves the keyboard to the composer of the active session.
    pub fn focus_composer(&mut self) {
        if let Some(tab) = self.tabs.active_tab_mut() {
            tab.data.composer.focus();
            self.again = true;
        }
    }

    /// Moves the keyboard to the feed.
    pub fn focus_feed(&mut self) {
        self.focus_feed = true;
        self.again = true;
    }
}
