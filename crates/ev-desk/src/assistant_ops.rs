//! The assistants in the sidebar's header: one lasting conversation for
//! each machine whose server keeps one.
//!
//! A server says it has an assistant in its capabilities, which are asked
//! for when the machine connects. The conversation itself exists once
//! somebody opened it: until then its row asks the server for it. The
//! server goes on in a new session when a conversation grows long, but only
//! when it is asked. Check after a visible turn as well as on leaving.
//! The tab follows the conversation, including after a restart.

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
    /// The number of the latest request each machine answered with its
    /// assistant. Answers arrive in any order: one to an earlier request
    /// says where the conversation was.
    heard: Vec<(Arc<str>, u64)>,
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
    /// a failed reopen also retries if the listing stays unchanged.
    retry: Option<ev_host::Time>,
    /// The conversations that went on in another session and are still
    /// shown in the one before, until their tab can go there.
    moves: Vec<Move>,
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

/// A conversation on its way from one session to the next.
struct Move {
    named: bool,
    from: SessionKey,
    to: SessionKey,
    incarnation: Option<String>,
}

/// Why a server was asked for its assistant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    /// A reader waits for one this window does not know yet.
    Open,
    /// A reader clicked the one that is open.
    Click,
    /// Its last answer was read.
    Read,
    /// The session it was in closed.
    Closed,
}

/// One machine's request for its capabilities.
struct Asked {
    machine: Arc<str>,
    ask: u64,
    /// The requests that failed so far.
    failed: u32,
    /// It answered that it has none.
    none: bool,
}

/// The wait before asking again doubles from here.
const FIRST_AGAIN: Duration = Duration::from_secs(1);

/// Past this many failures the machine is left alone until it connects
/// again: over eight minutes, and no wakeups after it.
const GIVE_UP: u32 = 10;

/// The name of the machine the window runs on.
pub(crate) const LOCAL: &str = "local";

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
    pub(crate) fn sync_assistants(&mut self, ui: &mut ev_ui::Ui) {
        let generation = self.wiring.directory().generation();
        let snap = self.wiring.directory().load();
        let changed = self.assistants.taken != generation;
        if changed {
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
        }
        // tab restoration and the first directory listing can arrive in either order.
        let retry = self.reopen_due(ui);
        if self.find_restored_assistant(&snap) || changed || retry {
            self.follow_closed(&snap);
        }
        self.ask_for_read();
        self.move_on();
        let tabs = &self.tabs;
        self.assistants
            .current
            .retain(|key| tabs.find(key).is_some());
        for tab in self.tabs.iter_mut().filter(|tab| !tab.data.assistant) {
            let session = snap.session(&tab.key);
            tab.data.assistant = session.is_some_and(|session| session.is_assistant());
        }
        for summary in snap.assistants.iter() {
            let on = self.assistant_on_screen(&summary.key);
            if let Some(at) = self.tabs.find(&summary.key)
                && let Some(tab) = self.tabs.get_mut(at)
            {
                tab.data.composer.follows_chapters();
                let mut current = self.assistants.current.iter();
                if !current.any(|key| key.machine == summary.key.machine) {
                    self.assistants.current.push(summary.key.clone());
                }
                if on && self.assistants.current.contains(&summary.key) && tab.data.check_chapter()
                {
                    self.ask_for_assistant(&summary.key.machine, Ask::Read);
                }
            }
        }
        let unnamed = Arc::clone(
            self.assistants
                .unnamed
                .get_or_insert_with(|| ev_protocol::ASSISTANT_TITLE.into()),
        );
        let active = self.shown_tab().map(|tab| &tab.key);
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
                id: None,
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
                    && summary.is_some_and(|s| s.status == SessionStatus::Idle && seen.unread(s)),
                active: on,
            }
        });
        let rows = rows.chain(self.named_rows(active));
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

    /// Whether this machine's server has an assistant to open.
    pub(crate) fn has_own_assistant(&self) -> bool {
        self.assistants.machines.iter().any(|name| &**name == LOCAL)
    }

    /// Why this machine's assistant is not on screen, once there is
    /// something to say: what, and the rest of it.
    pub(crate) fn assistant_wait(&self) -> Option<(&'static str, &'static str)> {
        let snap = self.wiring.directory().load();
        let machine = snap
            .machines
            .iter()
            .find(|machine| &*machine.name == LOCAL)?;
        if matches!(machine.status, MachineStatus::Lost(_)) {
            return Some((
                "ev's server is not running",
                "It is tried again on its own.",
            ));
        }
        let asked = self
            .assistants
            .asked
            .iter()
            .find(|a| &*a.machine == LOCAL)?;
        if asked.none {
            return Some(("This server has no assistant", "A newer ev has one."));
        }
        let waits = self.assistants.opening.iter().any(|name| &**name == LOCAL);
        (asked.failed >= GIVE_UP || (self.has_own_assistant() && !waits))
            .then_some(("The assistant did not open", "Its server did not answer."))
    }

    /// Asks this machine's server again.
    pub(crate) fn ask_for_own_assistant(&mut self) {
        let snap = self.wiring.directory().load();
        self.assistants
            .asked
            .retain(|asked| &*asked.machine != LOCAL);
        self.ask_for_assistants(&snap.machines);
        self.again = true;
    }

    /// Whether the session's page is on screen.
    pub(crate) fn assistant_on_screen(&self, key: &SessionKey) -> bool {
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
                self.ask_for_assistant(&ended.key.machine, Ask::Read);
            }
        }
    }

    fn reopen_due(&mut self, ui: &mut ev_ui::Ui) -> bool {
        let now = ui.frame_time().now;
        if self.assistants.retry == Some(ev_host::Time::default()) {
            self.assistants.retry = Some(now + FIRST_AGAIN);
        }
        let retry = self.assistants.retry.take_if(|at| *at <= now).is_some();
        if let Some(at) = self.assistants.retry {
            ui.request_frame_at(at);
        }
        retry
    }

    /// Only placed tabs count. The tab cache also holds retired journals.
    fn find_restored_assistant(&mut self, snap: &ev_live::DirectorySnap) -> bool {
        let mut found = false;
        for tab in self.tabs.iter() {
            if self
                .assistants
                .current
                .iter()
                .any(|key| key.machine == tab.key.machine)
                || self
                    .panes
                    .placement(Resource::Session(tab.serial))
                    .is_none()
            {
                continue;
            }
            let facts = tab.data.facts();
            let closed = facts.closed
                && facts
                    .facts
                    .assistant
                    .as_ref()
                    .is_some_and(|a| a.owner.is_default());
            if closed
                || snap
                    .session(&tab.key)
                    .is_some_and(|s| s.is_assistant() && s.status == SessionStatus::Closed)
            {
                self.assistants.current.push(tab.key.clone());
                found = true;
            }
        }
        found
    }

    /// Follows the conversations another client moved on: nothing more can
    /// be said in the session they were in.
    fn follow_closed(&mut self, snap: &ev_live::DirectorySnap) {
        let mut requests = Vec::new();
        for key in &self.assistants.current {
            let closed = snap
                .session(key)
                .is_some_and(|s| s.status == SessionStatus::Closed)
                || self
                    .tabs
                    .find(key)
                    .and_then(|at| self.tabs.get(at))
                    .is_some_and(|tab| tab.data.facts().closed);
            // a restart between closing a journal and creating its successor
            // leaves no open row. the same idempotent open repairs that gap.
            if closed
                && !self.assistants.moves.iter().any(|m| m.from == *key)
                && !self.assistants.followed.contains(key)
                && snap
                    .machines
                    .iter()
                    .any(|m| m.name == key.machine && m.status == MachineStatus::Connected)
            {
                self.assistants.followed.push(key.clone());
                requests.push(Arc::clone(&key.machine));
            }
        }
        for machine in requests {
            self.ask_for_assistant(&machine, Ask::Closed);
        }
    }

    /// the composer remains editable while the successor is opening.
    pub(crate) fn following_assistant(&self, key: &SessionKey) -> bool {
        self.assistants.current.contains(key)
            || self.assistants.moves.iter().any(|m| m.from == *key)
    }

    /// Whether the session is one an assistant's conversation is or was in.
    pub(crate) fn is_assistant(&self, key: &SessionKey) -> bool {
        if self.named_identity(key).is_some() {
            return true;
        }
        let snap = self.wiring.directory().load();
        snap.session(key)
            .is_some_and(|session| session.is_assistant())
    }

    /// The session the assistant in `key` was in before.
    pub(crate) fn earlier_chapter(&self, key: &SessionKey) -> Option<SessionKey> {
        if let Some(earlier) = self.named_chapter_before(key) {
            return Some(earlier);
        }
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
                none: false,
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
        asked.none = !has;
        self.assistants.machines.retain(|name| name != machine);
        if has {
            // this machine's first, then by name, as the menus list them
            let place = |name: &Arc<str>| (&**name != LOCAL, Arc::clone(name));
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
        let Some((row, _)) = self.assistants.rows.get(at) else {
            return;
        };
        let (machine, id) = (Arc::clone(&row.machine), row.id.clone());
        if let Some(id) = id {
            self.open_named_row(machine, id);
        } else {
            self.open_assistant_on(&machine);
        }
    }

    /// Opens the session a machine's assistant is in now.
    pub(crate) fn open_assistant_on(&mut self, machine: &Arc<str>) {
        self.named_assistants.new_intent();
        let mut moves = self.assistants.moves.iter_mut();
        if let Some(moving) = moves.find(|m| !m.named && m.to.machine == *machine) {
            let to = moving.to.clone();
            self.move_on();
            self.show_session(&to);
            return;
        }
        let snap = self.wiring.directory().load();
        let open = snap.assistants.iter().find(|s| s.key.machine == *machine);
        // the window can know of the next session before the list does
        let closed = |key| {
            snap.session(key)
                .is_some_and(|s| s.status == SessionStatus::Closed)
        };
        let current = self.assistants.current.iter();
        let known = current
            .filter(|key| key.machine == *machine && !closed(key))
            .chain(open.map(|summary| &summary.key))
            .next()
            .cloned();
        if let Some(key) = &known {
            // an answer on screen or not read yet stays to be read. A turn
            // that ended while the window was away is known by the row's
            // mark alone
            let seen = self.sidebar.seen_index();
            let unread = open.is_some_and(|s| s.key == *key && seen.unread(s));
            if unread && !self.assistants.ended.iter().any(|e| e.key == *key) {
                self.assistants.ended.push(Ended {
                    key: key.clone(),
                    seen: false,
                });
            }
            let kept = self.assistant_on_screen(key)
                || (self.assistants.ended.iter()).any(|e| e.key == *key && !e.seen);
            self.show_session(key);
            if kept {
                return;
            }
        }
        let ask = if known.is_none() {
            Ask::Open
        } else {
            Ask::Click
        };
        self.ask_for_assistant(machine, ask);
    }

    /// Asks a server for its assistant.
    fn ask_for_assistant(&mut self, machine: &Arc<str>, ask: Ask) {
        if ask == Ask::Open {
            if self.assistants.opening.contains(machine) {
                return;
            }
            self.assistants.opening.push(Arc::clone(machine));
        }
        let (inbox, waker) = (self.inbox.clone(), self.cx.waker.clone());
        let name = Arc::clone(machine);
        self.assistants.asks += 1;
        let number = self.assistants.asks;
        self.wiring.hub().assistant(machine, move |answer| {
            inbox.push(Mail::Assistant(name, ask, number, answer), &waker);
        });
        self.again = true;
    }

    /// The server's answer. A conversation that went on in another session
    /// takes the place of the one that is open.
    pub(crate) fn assistant_answer(
        &mut self,
        machine: &Arc<str>,
        ask: Ask,
        number: u64,
        answer: Result<CreatedSession, RequestError>,
    ) {
        if ask == Ask::Open {
            self.assistants.opening.retain(|name| name != machine);
        }
        self.again = true;
        let (to, incarnation) = match answer {
            Ok(created) => (created.key, created.incarnation),
            Err(error) => {
                // unasked for, a failure is no news: the conversation that
                // is open still works, or the list's next change asks again
                match ask {
                    Ask::Open => self.notify(format!("Could not open the assistant: {error}")),
                    Ask::Closed => {
                        let followed = &mut self.assistants.followed;
                        followed.retain(|key| key.machine != *machine);
                        self.assistants.retry.get_or_insert_default();
                    }
                    Ask::Click | Ask::Read => {}
                }
                return;
            }
        };
        let mut heard = self.assistants.heard.iter_mut();
        match heard.find(|(name, _)| name == machine) {
            Some((_, latest)) if number < *latest => return,
            Some((_, latest)) => *latest = number,
            None => self.assistants.heard.push((Arc::clone(machine), number)),
        }
        if ask == Ask::Open {
            self.show_session(&to);
            return;
        }
        let mut current = self.assistants.current.iter();
        let Some(from) = current.find(|old| old.machine == *machine).cloned() else {
            return;
        };
        if from == to {
            return;
        }
        let moves = &mut self.assistants.moves;
        moves.retain(|m| m.from != from);
        moves.push(Move {
            named: false,
            from,
            to,
            incarnation,
        });
        self.move_on();
    }

    /// The named caller has already proved both keys are chapters of the same identity.
    pub(crate) fn queue_named_move(
        &mut self,
        from: SessionKey,
        to: SessionKey,
        incarnation: Option<String>,
    ) {
        self.assistants.moves.retain(|m| m.from != from);
        self.assistants.moves.push(Move {
            named: true,
            from,
            to,
            incarnation,
        });
        self.move_on();
    }

    pub(crate) fn activate_named_move(&mut self, to: &SessionKey) -> bool {
        if !self.assistants.moves.iter().any(|m| m.named && m.to == *to) {
            return false;
        }
        self.move_on();
        if self.tabs.find(to).is_some() {
            self.show_session(to);
        }
        self.again = true;
        true
    }

    /// Hand off even while visible. Never race a saved draft or an outstanding send.
    fn move_on(&mut self) {
        let mut at = 0;
        while let Some(moving) = self.assistants.moves.get(at) {
            let tab = |key| self.tabs.find(key).and_then(|at| self.tabs.get(at));
            let Some(old) = tab(&moving.from) else {
                self.assistants.moves.swap_remove(at);
                continue;
            };
            let next = tab(&moving.to);
            let reading = self.draft_reads.contains_key(&old.serial)
                || next.is_some_and(|tab| self.draft_reads.contains_key(&tab.serial));
            let drafts = old.data.composer.has_local_work()
                && next.map_or_else(
                    || self.restored.has_saved_work(&moving.to),
                    |tab| tab.data.composer.has_local_work() || tab.data.composer.draft_unavailable,
                );
            if reading || drafts || !old.data.composer.can_hand_on() {
                at += 1;
                continue;
            }
            let moving = self.assistants.moves.swap_remove(at);
            self.go_on(moving);
        }
    }

    fn go_on(&mut self, moving: Move) {
        let Move {
            named,
            from,
            to,
            incarnation,
            ..
        } = moving;
        let Some(old) = self
            .tabs
            .iter()
            .find(|tab| tab.key == from)
            .map(|tab| Resource::Session(tab.serial))
        else {
            return;
        };
        let shown = self.command_resource() == Some(old);
        let new = self.replace_assistant_tab(&to);
        self.move_draft(&from, &to, incarnation);
        if !named {
            self.assistants.followed.retain(|key| *key != from);
            self.assistants.current.retain(|old| *old != from);
            self.assistants.current.push(to);
        }
        self.panes.replace(old, new);
        self.retire_assistant_tab(&from);
        if shown {
            self.panes.select(new);
        }
        self.derive_selection();
        self.tabs_changed();
        if shown {
            self.focus_selected();
        }
        self.again = true;
    }

    /// The draft belongs to the conversation, not to one of its sessions.
    fn move_draft(&mut self, from: &SessionKey, to: &SessionKey, incarnation: Option<String>) {
        let Some(at) = self.tabs.find(from) else {
            return;
        };
        // the box there can hold what was typed since: it stays
        let next = self.tabs.find(to).and_then(|at| self.tabs.get(at));
        if next.is_some_and(|tab| {
            tab.data.composer.has_local_work() || tab.data.composer.draft_unavailable
        }) {
            return;
        }
        let Some(tab) = self.tabs.get_mut(at) else {
            return;
        };
        if tab.data.composer.draft_unavailable {
            return;
        }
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
