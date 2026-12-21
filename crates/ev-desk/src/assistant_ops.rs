//! The assistants in the sidebar's header: one lasting conversation for
//! each machine whose server keeps one.
//!
//! A server says it has an assistant in its capabilities, which are asked
//! for when the machine connects. The conversation itself exists once
//! somebody opened it: until then its row asks the server for it. The
//! server goes on in a new session when a conversation grows long, and says
//! so to whoever asks, so a click asks even when the session is known, and
//! so does the end of a turn in an open tab.

use std::sync::Arc;

use ev_live::{CreatedSession, MachineStatus, RequestError, SessionKey, SessionStatus, Summary};

use crate::app::Desk;
use crate::chrome::side;
use crate::panes::Resource;
use crate::theme::role;
use crate::wiring::Mail;

/// What the window knows of the machines' assistants.
#[derive(Default)]
pub(crate) struct Assistants {
    /// The machines that answered that they have one, by name.
    machines: Vec<Arc<str>>,
    /// The connected machines that were asked.
    asked: Vec<Arc<str>>,
    /// The machines whose assistant was clicked and is on its way.
    opening: Vec<Arc<str>>,
    /// The assistants whose turn ran in the snapshot last read.
    running: Vec<SessionKey>,
    /// The snapshot last read.
    taken: u64,
    /// The rows of the header.
    pub(crate) rows: Vec<(side::Assistant, String)>,
    /// The name of one nobody opened yet, shared so that a frame makes none.
    unnamed: Option<Arc<str>>,
}

/// What a row says of its session, in the words of the sessions' rows.
fn state(status: SessionStatus) -> Option<(&'static str, u8)> {
    match status {
        SessionStatus::Approval => Some(("Approval", role::ACCENT)),
        SessionStatus::Question => Some(("Question", role::QUESTION)),
        SessionStatus::Running => Some(("Working", role::TEXT_2)),
        SessionStatus::Idle | SessionStatus::Closed => None,
    }
}

impl Desk {
    /// Brings the header's rows up to date. It reads the directory itself,
    /// not the one the sidebar shows, which holds still under the pointer.
    pub(crate) fn sync_assistants(&mut self) {
        let generation = self.wiring.directory().generation();
        let snap = self.wiring.directory().load();
        if self.assistants.taken != generation {
            self.assistants.taken = generation;
            self.ask_for_assistants(&snap.machines);
            let running: Vec<SessionKey> = snap
                .assistants
                .iter()
                .filter(|summary| summary.status == SessionStatus::Running)
                .map(|summary| summary.key.clone())
                .collect();
            let ended = std::mem::replace(&mut self.assistants.running, running);
            for key in ended {
                if !self.assistants.running.contains(&key) && self.tabs.find(&key).is_some() {
                    self.ask_for_assistant(&key.machine, false);
                }
            }
        }
        for summary in snap.assistants.iter() {
            if let Some(at) = self.tabs.find(&summary.key)
                && let Some(tab) = self.tabs.get_mut(at)
            {
                tab.data.composer.follows_chapters();
            }
        }
        let unnamed = Arc::clone(
            self.assistants
                .unnamed
                .get_or_insert_with(|| ev_protocol::ASSISTANT_TITLE.into()),
        );
        let active = self.tabs.active_tab().map(|tab| &tab.key);
        let seen = self.sidebar.seen_index();
        let rows = self.assistants.machines.iter().map(|machine| {
            let summary: Option<&Arc<Summary>> =
                snap.assistants.iter().find(|s| s.key.machine == *machine);
            let lost = snap
                .machines
                .iter()
                .any(|m| m.name == *machine && matches!(m.status, MachineStatus::Lost(_)));
            let on = summary.is_some_and(|s| active == Some(&s.key));
            side::Assistant {
                machine: Arc::clone(machine),
                title: summary
                    .filter(|s| !s.title.is_empty())
                    .map_or_else(|| Arc::clone(&unnamed), |s| Arc::clone(&s.title)),
                state: if lost {
                    Some(("Offline", role::TEXT_3))
                } else if self.assistants.opening.contains(machine) {
                    Some(("Opening", role::TEXT_2))
                } else {
                    summary.and_then(|s| state(s.status))
                },
                unread: !on
                    && summary.is_some_and(|s| {
                        s.status == SessionStatus::Idle && seen.unread(&s.key, s.updated_ms)
                    }),
                active: on,
            }
        });
        // most frames change nothing: compare before a vector is made
        let shown = self.assistants.rows.iter().map(|(row, _)| row.clone());
        if rows.clone().eq(shown) {
            return;
        }
        let rows = rows
            .map(|row| {
                let spoken = row.spoken();
                (row, spoken)
            })
            .collect();
        self.assistants.rows = rows;
    }

    /// Asks each machine that connected whether it has an assistant. One
    /// that was away is asked again: its server may be another version.
    fn ask_for_assistants(&mut self, machines: &[ev_live::MachineSnap]) {
        let connected = |name: &Arc<str>| {
            machines
                .iter()
                .any(|m| m.name == *name && m.status == MachineStatus::Connected)
        };
        self.assistants.asked.retain(connected);
        self.assistants
            .machines
            .retain(|name| machines.iter().any(|m| m.name == *name));
        for machine in machines {
            if !connected(&machine.name) || self.assistants.asked.contains(&machine.name) {
                continue;
            }
            self.assistants.asked.push(Arc::clone(&machine.name));
            let (inbox, waker) = (self.inbox.clone(), self.cx.waker.clone());
            let name = Arc::clone(&machine.name);
            self.wiring.hub().has_assistant(&machine.name, move |has| {
                inbox.push(Mail::HasAssistant(name, has), &waker);
            });
        }
    }

    pub(crate) fn has_assistant(&mut self, machine: &Arc<str>, has: bool) {
        self.assistants.machines.retain(|name| name != machine);
        if has {
            // this machine's first, then by name, as the menus list them
            let place = |name: &Arc<str>| (&**name != "local", Arc::clone(name));
            let at = self
                .assistants
                .machines
                .partition_point(|name| place(name) < place(machine));
            self.assistants.machines.insert(at, Arc::clone(machine));
        }
        self.again = true;
    }

    /// Opens the assistant of the row at `at`.
    pub(crate) fn open_assistant(&mut self, at: usize) {
        let Some(machine) = self.assistants.machines.get(at).cloned() else {
            return;
        };
        let known = self.wiring.directory().load();
        let known = known.assistants.iter().find(|s| s.key.machine == machine);
        if let Some(summary) = known {
            self.open_session(&summary.key);
        }
        self.ask_for_assistant(&machine, known.is_none());
    }

    /// Asks a server for its assistant; `open` when a reader waits for it.
    fn ask_for_assistant(&mut self, machine: &Arc<str>, open: bool) {
        if open {
            if self.assistants.opening.contains(machine) {
                return;
            }
            self.assistants.opening.push(Arc::clone(machine));
        }
        let (inbox, waker) = (self.inbox.clone(), self.cx.waker.clone());
        let name = Arc::clone(machine);
        self.wiring.hub().assistant(machine, move |answer| {
            inbox.push(Mail::Assistant(name, open, answer), &waker);
        });
        self.again = true;
    }

    /// The server's answer. A conversation that went on in another session
    /// takes the place of the one that is open.
    pub(crate) fn assistant_answer(
        &mut self,
        machine: &Arc<str>,
        open: bool,
        answer: Result<CreatedSession, RequestError>,
    ) {
        if open {
            self.assistants.opening.retain(|name| name != machine);
        }
        self.again = true;
        let (key, incarnation) = match answer {
            Ok(created) => (created.key, created.incarnation),
            Err(error) => {
                // unasked for, a failure is no news: the conversation that
                // is open still works
                if open {
                    self.notify(format!("Could not open the assistant: {error}"));
                }
                return;
            }
        };
        if open {
            self.open_session(&key);
            return;
        }
        let old = self.tabs.iter().find(|tab| {
            tab.key.machine == *machine
                && tab.key != key
                && self
                    .wiring
                    .directory()
                    .load()
                    .session(&tab.key)
                    .is_some_and(|summary| summary.is_assistant())
        });
        let Some((from, old)) = old.map(|tab| (tab.key.clone(), Resource::Session(tab.serial)))
        else {
            return;
        };
        // a box that cannot move yet keeps its tab: the next click asks again
        if !self.box_can_move(&from, &key) {
            return;
        }
        let shown = self.command_resource() == Some(old);
        let new = self.ensure_tab(&key);
        self.move_draft(&from, &key, incarnation);
        self.panes.replace(old, new);
        if shown {
            self.panes.select(new);
        }
        self.derive_selection();
        self.tabs_changed();
        if shown {
            self.focus_selected();
        }
    }

    fn box_can_move(&self, from: &SessionKey, to: &SessionKey) -> bool {
        let composer = |key| self.tabs.find(key).and_then(|at| self.tabs.get(at));
        composer(from).is_some_and(|tab| tab.data.composer.can_hand_on())
            && composer(to).is_none_or(|tab| !tab.data.composer.has_local_work())
    }

    /// The draft belongs to the conversation, not to one of its sessions.
    fn move_draft(&mut self, from: &SessionKey, to: &SessionKey, incarnation: Option<String>) {
        let Some(at) = self.tabs.find(from) else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(at) else {
            return;
        };
        let mut held = std::mem::take(&mut tab.data.composer);
        let mut work = Vec::new();
        if let Some(at) = self.tabs.find(to)
            && let Some(tab) = self.tabs.get_mut(at)
        {
            work = held.hand_on(&mut tab.data.composer, incarnation);
        }
        if let Some(tab) = self.tabs.get_mut(at) {
            tab.data.composer = held;
        }
        for work in work {
            self.attach_start(to, work);
        }
        self.start_checks(to);
    }
}
