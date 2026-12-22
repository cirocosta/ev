//! The assistants in the sidebar's header: one lasting conversation for
//! each machine whose server keeps one.
//!
//! A server says it has an assistant in its capabilities, which are asked
//! for when the machine connects. The conversation itself exists once
//! somebody opened it: until then its row asks the server for it. The
//! server goes on in a new session when a conversation grows long, but only
//! when it is asked. That empties the page, so nothing asks while an answer
//! is on screen or unread: the window asks once it was read and left.

use std::sync::Arc;
use std::time::Duration;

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
    asked: Vec<Asked>,
    /// Numbers the requests: an answer to an earlier one is dropped.
    asks: u64,
    /// The machines whose assistant was clicked and is on its way.
    opening: Vec<Arc<str>>,
    /// The assistants whose turn ran in the snapshot last read.
    running: Vec<SessionKey>,
    /// The session each machine's open conversation is in: the one whose
    /// draft goes along when it goes on. An older one opened to read is
    /// not it.
    current: Vec<SessionKey>,
    /// The ones whose turn ended since they were last asked for.
    ended: Vec<Ended>,
    /// The sessions the window asked to follow a conversation to, because
    /// the one it was in closed: each is asked for once.
    followed: Vec<SessionKey>,
    /// The snapshot last read.
    taken: u64,
    /// The rows of the header.
    pub(crate) rows: Vec<(side::Assistant, String)>,
    /// The name of one nobody opened yet, shared so that a frame makes none.
    unnamed: Option<Arc<str>>,
}

/// An assistant whose turn ended.
struct Ended {
    key: SessionKey,
    /// It was on screen since.
    seen: bool,
}

/// One machine's request for its capabilities.
struct Asked {
    machine: Arc<str>,
    ask: u64,
    /// The requests that failed so far.
    failed: u32,
}

/// The wait before asking again doubles from here.
const FIRST_AGAIN: Duration = Duration::from_secs(1);

/// Past this many failures the machine is left alone until it connects
/// again: over eight minutes, and no wakeups after it.
const GIVE_UP: u32 = 10;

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
                if !self.assistants.running.contains(&key) {
                    self.assistants.ended.retain(|ended| ended.key != key);
                    self.assistants.ended.push(Ended { key, seen: false });
                }
            }
            self.follow_closed(&snap);
        }
        self.ask_for_read();
        let tabs = &self.tabs;
        self.assistants
            .current
            .retain(|key| tabs.find(key).is_some());
        for summary in snap.assistants.iter() {
            if let Some(at) = self.tabs.find(&summary.key)
                && let Some(tab) = self.tabs.get_mut(at)
            {
                tab.data.composer.follows_chapters();
                let mut current = self.assistants.current.iter();
                if !current.any(|key| key.machine == summary.key.machine) {
                    self.assistants.current.push(summary.key.clone());
                }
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

    /// Whether the session's page is on screen.
    fn assistant_on_screen(&self, key: &SessionKey) -> bool {
        let tab = self.tabs.find(key).and_then(|at| self.tabs.get(at));
        tab.is_some_and(|tab| self.resource_visible(Resource::Session(tab.serial)))
    }

    /// Asks for the assistants whose last answer was read and is off the
    /// screen again.
    fn ask_for_read(&mut self) {
        let mut at = 0;
        while let Some(ended) = self.assistants.ended.get(at) {
            let on = self.assistant_on_screen(&ended.key);
            if on || !ended.seen {
                self.assistants.ended[at].seen |= on;
                at += 1;
                continue;
            }
            let ended = self.assistants.ended.swap_remove(at);
            if !self.assistants.running.contains(&ended.key) {
                self.ask_for_assistant(&ended.key.machine, false);
            }
        }
    }

    /// Follows the conversations another client moved on: nothing more can
    /// be said in the session they were in.
    fn follow_closed(&mut self, snap: &ev_live::DirectorySnap) {
        for summary in snap.assistants.iter() {
            let left = self.assistants.current.iter().any(|key| {
                key.machine == summary.key.machine
                    && *key != summary.key
                    && (snap.session(key)).is_some_and(|old| old.status == SessionStatus::Closed)
            });
            if left && !self.assistants.followed.contains(&summary.key) {
                self.assistants.followed.push(summary.key.clone());
                self.ask_for_assistant(&summary.key.machine, false);
            }
        }
    }

    /// The session the assistant in `key` was in before.
    pub(crate) fn earlier_chapter(&self, key: &SessionKey) -> Option<SessionKey> {
        let snap = self.wiring.directory().load();
        let earlier = snap.session(key)?.extra.as_ref()?.earlier.as_ref()?;
        Some(SessionKey::new(&key.machine, earlier))
    }

    /// Asks each machine that connected whether it has an assistant. One
    /// that was away is asked again: its server may be another version.
    fn ask_for_assistants(&mut self, machines: &[ev_live::MachineSnap]) {
        let connected = |name: &Arc<str>| {
            machines
                .iter()
                .any(|m| m.name == *name && m.status == MachineStatus::Connected)
        };
        self.assistants
            .asked
            .retain(|asked| connected(&asked.machine));
        self.assistants
            .machines
            .retain(|name| machines.iter().any(|m| m.name == *name));
        for machine in machines {
            let mut asked = self.assistants.asked.iter();
            if !connected(&machine.name) || asked.any(|a| a.machine == machine.name) {
                continue;
            }
            self.assistants.asks += 1;
            let ask = self.assistants.asks;
            self.assistants.asked.push(Asked {
                machine: Arc::clone(&machine.name),
                ask,
                failed: 0,
            });
            self.ask_capability(&machine.name, ask, Duration::ZERO);
        }
    }

    fn ask_capability(&self, machine: &Arc<str>, ask: u64, after: Duration) {
        let (inbox, waker) = (self.inbox.clone(), self.cx.waker.clone());
        let name = Arc::clone(machine);
        self.wiring.hub().has_assistant(machine, after, move |has| {
            inbox.push(Mail::HasAssistant(name, ask, has), &waker);
        });
    }

    pub(crate) fn has_assistant(
        &mut self,
        machine: &Arc<str>,
        ask: u64,
        has: Result<bool, RequestError>,
    ) {
        let Some(asked) = self.assistants.asked.iter_mut().find(|a| a.ask == ask) else {
            return;
        };
        let Some(has) = has.ok() else {
            asked.failed += 1;
            if asked.failed < GIVE_UP {
                let after = FIRST_AGAIN * (1 << (asked.failed - 1));
                self.ask_capability(machine, ask, after);
            }
            return;
        };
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
        let snap = self.wiring.directory().load();
        let open = snap.assistants.iter().find(|s| s.key.machine == machine);
        // the window can know of the next session before the list does
        let closed = |key| {
            snap.session(key)
                .is_some_and(|s| s.status == SessionStatus::Closed)
        };
        let current = self.assistants.current.iter();
        let known = current
            .filter(|key| key.machine == machine && !closed(key))
            .chain(open.map(|summary| &summary.key))
            .next()
            .cloned();
        if let Some(key) = &known {
            // an answer on screen or not read yet stays to be read
            let kept = self.assistant_on_screen(key)
                || (self.assistants.ended.iter()).any(|e| e.key == *key && !e.seen);
            self.open_session(key);
            if kept {
                return;
            }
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
        let mut current = self.assistants.current.iter();
        let Some(from) = current.find(|old| old.machine == *machine).cloned() else {
            return;
        };
        if from == key {
            return;
        }
        let Some(old) = self
            .tabs
            .iter()
            .find(|tab| tab.key == from)
            .map(|tab| Resource::Session(tab.serial))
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
        self.assistants.current.retain(|old| *old != from);
        self.assistants.current.push(key.clone());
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
