//! The notification inbox of the window: what the servers raised, as the
//! bell and its panel show it.
//!
//! The servers create the notifications and keep their read state; the
//! data plane follows them (`ev_live::Hub::watch_notifications`) and
//! publishes the unread ones. This module holds what only the window
//! knows: whether the panel is open, which requests it sent and not heard
//! back, why one failed, and which action a first click armed. Nothing
//! changes in the list until the server's stream says so: a mark-read
//! sent here makes an entry leave when the server reports it read.
//!
//! The requests answer through `done` callbacks that mail the answer
//! back ([`Mail::Noticed`]), tagged with the entry and the generation of
//! the ask; an answer whose generation is not the entry's current one is
//! stale and dropped. One request is in flight per entry.
//!
//! The panel's cards are built only while it is open, and again only
//! when the snapshot, the minute or the request state changed, so a
//! window with the panel closed pays for the count alone.

use std::sync::Arc;

use ev_live::{Act, Hub, MachineSnap, Notifications, NotificationsWatch, SessionKey, Slot};
use ev_ui::Id;
use rustc_hash::FxHashMap;

use crate::app::Desk;
use crate::wiring::Mail;

type Entry = ev_live::NotificationEntry;

/// The most cards the panel lists; a longer inbox says how many more.
pub const SHOWN: usize = 50;

/// What a request of the inbox was about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum What {
    /// Marking these notifications read.
    Read(Vec<String>),
    /// Running this action of this notification.
    Act(String, String),
}

/// A request in flight: who it went to, what it asked, and its
/// generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    pub machine: Arc<str>,
    pub what: What,
    pub generation: u64,
}

/// What a server answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Done,
    /// Another client controls the session: a second click claims.
    Control,
    Failed(String),
}

/// A request of an entry that has not been answered.
struct Pending {
    generation: u64,
    /// The entry changed; keep it busy but discard the feedback.
    changed: bool,
    /// The action it runs, when it is not a mark-read.
    action: Option<String>,
}

/// One card of the panel.
#[derive(Debug)]
pub struct Card {
    pub entry: Arc<Entry>,
    pub ago: String,
    pub place: String,
    pub failure: Option<String>,
    /// Whether a request of this entry is in flight.
    pub busy: bool,
    /// The action a first click armed.
    pub armed: Option<String>,
}

/// What the panel draws.
#[derive(Debug, Default)]
pub struct View {
    pub cards: Vec<Card>,
    /// How many of the cards were updated today.
    pub today: usize,
    /// How many entries there are past the cards.
    pub more: usize,
    /// "N unread".
    pub header: String,
    /// "N older notifications are not listed", when `more` is not zero:
    /// formatted with the cards, not in a frame.
    pub more_text: String,
}

/// What the reader did in the panel in one frame.
#[derive(Default)]
pub struct Out {
    /// The bell's id this frame.
    pub bell: Option<Id>,
    /// A click on a card.
    pub open: Option<usize>,
    /// A click on a card's action: the card and the action's index.
    pub act: Option<(usize, usize)>,
    pub read_all: bool,
    pub close: bool,
}

pub struct Notices {
    slot: Slot<Notifications>,
    pub(crate) taken: u64,
    snap: Arc<Notifications>,
    watches: FxHashMap<Arc<str>, NotificationsWatch>,
    pub open: bool,
    /// Where the keyboard was when the panel opened: Escape returns it.
    back: Option<Id>,
    /// The bell's id in the frame on screen, which is not a place to
    /// return to.
    pub(crate) bell: Option<Id>,
    asks: u64,
    pending: FxHashMap<(Arc<str>, String), Pending>,
    failures: FxHashMap<(Arc<str>, String), String>,
    armed: FxHashMap<(Arc<str>, String), String>,
    /// Rises with every change of the request state.
    version: u64,
    built: Option<(u64, i64, u64)>,
    pub view: View,
    pub out: Out,
    /// How many answers of the servers the window has consumed.
    pub answered: u64,
}

/// The bell's count as text: nothing to show, a digit, or `9+`.
pub fn badge(unread: usize) -> &'static str {
    const TEXT: [&str; 11] = ["", "1", "2", "3", "4", "5", "6", "7", "8", "9", "9+"];
    TEXT[unread.min(10)]
}

impl Notices {
    pub fn new(hub: &Hub) -> Self {
        let slot = hub.notifications();
        // the window reads the count every frame it is woken
        slot.watch(true);
        Self {
            snap: slot.load(),
            taken: slot.generation(),
            slot,
            watches: FxHashMap::default(),
            open: false,
            back: None,
            bell: None,
            asks: 0,
            pending: FxHashMap::default(),
            failures: FxHashMap::default(),
            armed: FxHashMap::default(),
            version: 0,
            built: None,
            view: View::default(),
            out: Out::default(),
            answered: 0,
        }
    }

    /// Whether the slot holds something newer than what is shown.
    pub fn stale(&self) -> bool {
        self.slot.generation() != self.taken
    }

    /// Takes the newest snapshot; whether there was one.
    pub fn take(&mut self) -> bool {
        let generation = self.slot.generation();
        if generation == self.taken {
            return false;
        }
        let next = self.slot.load();
        self.forget_changed(&next);
        self.snap = next;
        self.taken = generation;
        true
    }

    fn forget_changed(&mut self, next: &Notifications) {
        fn key(entry: &Entry) -> (&str, &str) {
            (&entry.machine, &entry.notification.id)
        }
        if self.pending.is_empty() && self.failures.is_empty() && self.armed.is_empty() {
            return;
        }
        let current: FxHashMap<_, _> = next.iter().map(|entry| (key(entry), entry)).collect();
        for old in self.snap.iter() {
            if current.get(&key(old)).is_none_or(|next| *next != old) {
                let key = (Arc::clone(&old.machine), old.notification.id.clone());
                if let Some(pending) = self.pending.get_mut(&key) {
                    pending.changed = true;
                }
                self.failures.remove(&key);
                self.armed.remove(&key);
            }
        }
    }

    /// The bell's count.
    pub fn unread(&self) -> usize {
        self.snap.unread()
    }

    /// Follows the notifications of each machine the directory lists, and
    /// stops following those it no longer lists.
    pub fn follow(&mut self, hub: &Hub, machines: &[MachineSnap]) {
        self.watches
            .retain(|name, _| machines.iter().any(|machine| &machine.name == name));
        for name in machines.iter().map(|machine| &machine.name) {
            if !self.watches.contains_key(name) {
                self.watches
                    .insert(Arc::clone(name), hub.watch_notifications(name));
            }
        }
    }

    /// Builds the cards when the panel is open and what they show moved.
    pub fn build(&mut self, now_ms: i64) {
        if !self.open {
            return;
        }
        let minute = now_ms.div_euclid(60_000);
        let print = (self.taken, minute, self.version);
        if self.built == Some(print) {
            return;
        }
        self.built = Some(print);
        let midnight = local_midnight(now_ms);
        let shown = self.snap.len().min(SHOWN);
        self.view.today = self.snap.since(midnight).min(shown);
        self.view.more = self.snap.len() - shown;
        self.view.more_text.clear();
        if self.view.more > 0 {
            self.view.more_text = match self.view.more {
                1 => "1 older notification is not listed".to_owned(),
                more => format!("{more} older notifications are not listed"),
            };
        }
        self.view.header.clear();
        if !self.snap.is_empty() {
            self.view.header = format!("{} unread", self.snap.len());
        }
        self.view.cards.clear();
        for entry in self.snap.iter().take(SHOWN) {
            let note = &entry.notification;
            let key = (Arc::clone(&entry.machine), note.id.clone());
            let mut ago = String::new();
            crate::sidebar::age(now_ms, note.updated.timestamp_millis(), &mut ago);
            self.view.cards.push(Card {
                ago,
                place: place_of(entry),
                failure: self.failures.get(&key).cloned(),
                busy: self.pending.contains_key(&key),
                armed: self.armed.get(&key).cloned(),
                entry: Arc::clone(entry),
            });
        }
    }

    fn bump(&mut self) {
        self.version += 1;
    }
}

/// Where a notification happened: its project and machine.
fn place_of(entry: &Entry) -> String {
    let target = &entry.notification.target;
    let source = if target.repo.is_empty() {
        &target.cwd
    } else {
        &target.repo
    };
    let project = source
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("");
    if project.is_empty() {
        entry.machine.to_string()
    } else {
        format!("{project} \u{b7} {}", entry.machine)
    }
}

/// The start of the local day that holds `now_ms`, as a time.
fn local_midnight(now_ms: i64) -> ev_protocol::Time {
    use chrono::{Local, TimeZone};
    let now = Local
        .timestamp_millis_opt(now_ms)
        .single()
        .unwrap_or_else(Local::now);
    let start = now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .and_then(|midnight| Local.from_local_datetime(&midnight).earliest())
        .unwrap_or(now);
    start.fixed_offset()
}

impl Desk {
    /// How many answers to the inbox's requests the window has consumed:
    /// a reader that waits for an answer to change nothing waits on this.
    pub fn inbox_answers(&self) -> u64 {
        self.notices.answered
    }

    /// Whether the first snapshot of the servers' notifications arrived.
    pub fn inbox_ready(&self) -> bool {
        self.notices.taken > 0
    }

    /// Opens the notification panel.
    pub fn open_inbox(&mut self) {
        // a click on the bell takes the keyboard in the frame that opens
        // the panel: the place is where it was before that
        let bell = self.notices.bell;
        let place = |at: Option<Id>| at.filter(|&at| Some(at) != bell);
        self.notices.back = place(self.focused.at).or(place(self.focused.before));
        self.notices.open = true;
        self.again = true;
    }

    /// Opens the panel, or closes it with a click on the bell (the
    /// keyboard stays where the click put it).
    pub(crate) fn toggle_inbox(&mut self) {
        if self.notices.open {
            self.notices.open = false;
            self.again = true;
        } else {
            self.open_inbox();
        }
    }

    /// Escape: closes the panel and returns the keyboard to where it was
    /// when the panel opened.
    pub(crate) fn close_inbox(&mut self) {
        self.notices.open = false;
        self.again = true;
        // any place the keyboard can be: the frame puts it back if the
        // node is still on screen, else the composer takes it
        self.restore_focus = true;
        self.restore_to = self.notices.back.take();
    }

    /// The bell's count.
    pub fn inbox_unread(&self) -> usize {
        self.notices.unread()
    }

    /// Whether the panel is open.
    pub fn inbox_open(&self) -> bool {
        self.notices.open
    }

    /// How many requests of the inbox wait for an answer.
    pub fn inbox_pending(&self) -> usize {
        self.notices.pending.len()
    }

    /// Applies what the reader did in the panel this frame.
    pub(crate) fn apply_inbox(&mut self) {
        let out = std::mem::take(&mut self.notices.out);
        let acted = out.close || out.read_all || out.open.is_some() || out.act.is_some();
        if out.close {
            self.notices.open = false;
            self.again = true;
        }
        if out.read_all {
            let entries: Vec<Arc<Entry>> = self.notices.snap.iter().cloned().collect();
            self.read_entries(&entries);
        }
        if let Some(at) = out.open
            && let Some(entry) = self
                .notices
                .view
                .cards
                .get(at)
                .map(|c| Arc::clone(&c.entry))
        {
            self.read_entries(std::slice::from_ref(&entry));
            let session = &entry.notification.target.session;
            if !session.is_empty() {
                self.notices.open = false;
                self.open_session(&SessionKey::new(&entry.machine, session));
            }
        }
        if let Some((at, action)) = out.act
            && let Some(entry) = self
                .notices
                .view
                .cards
                .get(at)
                .map(|c| Arc::clone(&c.entry))
        {
            self.act_entry(&entry, action);
        }
        // a frame that did nothing asks for none: it would never stop
        self.again |= acted;
    }

    /// Asks each machine to mark `entries` read: one request per
    /// machine, skipping entries that already have one in flight.
    fn read_entries(&mut self, entries: &[Arc<Entry>]) {
        let mut by_machine: Vec<(Arc<str>, Vec<String>)> = Vec::new();
        for entry in entries {
            let key = (Arc::clone(&entry.machine), entry.notification.id.clone());
            if self.notices.pending.contains_key(&key) {
                continue;
            }
            self.notices.failures.remove(&key);
            match by_machine.iter_mut().find(|(m, _)| *m == entry.machine) {
                Some((_, ids)) => ids.push(key.1.clone()),
                None => by_machine.push((Arc::clone(&entry.machine), vec![key.1.clone()])),
            }
        }
        for (machine, ids) in by_machine {
            self.notices.asks += 1;
            let generation = self.notices.asks;
            for id in &ids {
                self.notices.pending.insert(
                    (Arc::clone(&machine), id.clone()),
                    Pending {
                        generation,
                        changed: false,
                        action: None,
                    },
                );
            }
            let ask = Ask {
                machine: Arc::clone(&machine),
                what: What::Read(ids.clone()),
                generation,
            };
            let (mail, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
            self.wiring
                .hub()
                .read_notifications(&machine, ids, move |answer| {
                    mail.push(Mail::Noticed(ask, answer_of(answer)), &waker);
                });
        }
        self.notices.bump();
    }

    /// Runs the `index`th action of `entry` on its server. A second click
    /// on an armed action claims control.
    fn act_entry(&mut self, entry: &Arc<Entry>, index: usize) {
        let note = &entry.notification;
        let Some(action) = note.actions.get(index) else {
            return;
        };
        if action.effect == "open" {
            self.out_open(entry);
            return;
        }
        let key = (Arc::clone(&entry.machine), note.id.clone());
        if self.notices.pending.contains_key(&key) {
            return;
        }
        let claim = self
            .notices
            .armed
            .remove(&key)
            .is_some_and(|a| a == action.id);
        self.notices.failures.remove(&key);
        self.notices.asks += 1;
        let generation = self.notices.asks;
        self.notices.pending.insert(
            key,
            Pending {
                generation,
                changed: false,
                action: Some(action.id.clone()),
            },
        );
        let act = Act {
            id: note.id.clone(),
            state: note.state.clone(),
            action: action.id.clone(),
            key: ev_client::new_input_id(),
            claim,
        };
        let ask = Ask {
            machine: Arc::clone(&entry.machine),
            what: What::Act(note.id.clone(), action.id.clone()),
            generation,
        };
        let (mail, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        self.wiring
            .hub()
            .act_notification(&entry.machine, act, move |answer| {
                mail.push(Mail::Noticed(ask, answer_of(answer)), &waker);
            });
        self.notices.bump();
    }

    fn out_open(&mut self, entry: &Arc<Entry>) {
        self.read_entries(std::slice::from_ref(entry));
        let session = &entry.notification.target.session;
        if !session.is_empty() {
            self.notices.open = false;
            self.open_session(&SessionKey::new(&entry.machine, session));
        }
    }

    /// The server's answer to a request of the inbox.
    pub(crate) fn noticed(&mut self, ask: &Ask, answer: &Answer) {
        self.notices.answered += 1;
        let ids: Vec<&String> = match &ask.what {
            What::Read(ids) => ids.iter().collect(),
            What::Act(id, _) => vec![id],
        };
        for id in ids {
            let key = (Arc::clone(&ask.machine), id.clone());
            // a newer ask of the entry owns its state: this one is stale
            if self.notices.pending.get(&key).map(|p| p.generation) != Some(ask.generation) {
                continue;
            }
            let pending = self.notices.pending.remove(&key);
            if pending.as_ref().is_some_and(|p| p.changed) {
                continue;
            }
            match answer {
                Answer::Done => {}
                Answer::Control => {
                    if let Some(action) = pending.and_then(|p| p.action) {
                        self.notices.armed.insert(key, action);
                    }
                }
                Answer::Failed(why) => {
                    let what = if pending.is_some_and(|p| p.action.is_some()) {
                        "Could not do that"
                    } else {
                        "Could not mark read"
                    };
                    self.notices.failures.insert(key, format!("{what}: {why}"));
                }
            }
        }
        self.notices.bump();
        self.again = true;
    }
}

fn answer_of(answer: Result<(), ev_live::RequestError>) -> Answer {
    match answer {
        Ok(()) => Answer::Done,
        Err(error) if error.is_not_controller() => Answer::Control,
        Err(error) => Answer::Failed(error.to_string()),
    }
}
