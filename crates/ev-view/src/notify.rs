//! Notifications: what the servers bring to the reader's attention. The
//! inbox follows each machine's notifications and runs their actions;
//! the toasts, the bell, and the notification center draw it, each a
//! view of its own, so that a notification redraws them and not the
//! sidebar or the transcript.

use std::collections::{HashMap, HashSet, VecDeque};

use ev_client::{Client, Notification, NotifySignal};
use ev_gui::{Context, EventEmitter, Rgba, Task};

use crate::feed;
use crate::icons::Icon;
use crate::theme;

pub mod center;
#[cfg(test)]
mod ownership_tests;
mod question;
mod toasts;

pub use center::{Bell, Center};
pub use question::has_context;
pub use toasts::{Toasts, actions, button, done_line};

/// A notification by its owning machine and id; an empty machine is
/// window-local feedback, which never uses a server client.
pub type NotificationKey = (String, String);

/// What the inbox tells the views around it.
#[derive(Debug, Clone, PartialEq)]
pub enum InboxEvent {
    /// A notification asks to show as a toast: it is new, or its state
    /// moved, and the reader is not already looking at it.
    Raised(NotificationKey),
    /// The reader opened a notification's session.
    Open { machine: String, session: String },
    /// The reader opened memory's proposals: the project's page, by its
    /// key, or else the machine's.
    OpenMemory { machine: String, repo: String },
    /// Something the hover card of a session may show changed.
    Changed { machine: String, session: String },
}

/// The notifications of every machine, and the actions on their way.
pub struct Inbox {
    feeds: Vec<Feed>,
    /// Window-local operation feedback, never sent to a server.
    local: VecDeque<Notification>,
    focus: Focus,
    /// Whether the notification center shows.
    pub open: bool,
    /// Actions on their way, by `machine/id/action`.
    sending: HashSet<String>,
    /// Drafts shared by a question's toast and notification-center card.
    answers: HashMap<NotificationKey, question::Response>,
    /// An action that takes control from another client, armed by a
    /// first click: its name, and who has control.
    armed: Option<(String, String)>,
    /// Why the last action failed.
    pub notice: Option<String>,
}

struct Feed {
    machine: String,
    client: Client,
    items: Items,
    _follow: feed::NotificationFollow,
    _task: Task<()>,
}

/// Where the reader looks: whether the window is active, and the session
/// it shows.
#[derive(Debug, Clone, Default, PartialEq)]
struct Focus {
    active: bool,
    selected: Option<NotificationKey>,
}

impl EventEmitter<InboxEvent> for Inbox {}

/// The notifications of one machine, the most recently updated first.
#[derive(Debug, Default)]
struct Items {
    list: Vec<Notification>,
    /// Whether a snapshot came, so that the notifications a machine
    /// already had do not all raise toasts when the window opens.
    synced: bool,
}

impl Items {
    /// Applies what the server sent; returns the ids that ask to be
    /// raised.
    pub fn apply(&mut self, signal: NotifySignal) -> Vec<String> {
        match signal {
            NotifySignal::Lost(_) => Vec::new(),
            NotifySignal::Snapshot(list) => {
                let raised = if self.synced {
                    list.iter()
                        .filter(|n| self.raises(n))
                        .map(|n| n.id.clone())
                        .collect()
                } else {
                    Vec::new()
                };
                self.list = list;
                self.synced = true;
                self.sort();
                raised
            }
            NotifySignal::Upsert(n) => {
                let raised = self.raises(&n).then(|| n.id.clone());
                match self.list.iter_mut().find(|m| m.id == n.id) {
                    Some(old) => *old = *n,
                    None => self.list.push(*n),
                }
                self.sort();
                raised.into_iter().collect()
            }
            NotifySignal::Remove(id) => {
                self.list.retain(|n| n.id != id);
                Vec::new()
            }
        }
    }

    /// Whether `n` is news: unread, not quiet, and new or in a new state.
    fn raises(&self, n: &Notification) -> bool {
        if n.read || n.quiet() {
            return false;
        }
        self.list
            .iter()
            .find(|m| m.id == n.id)
            .is_none_or(|old| old.state != n.state)
    }

    fn sort(&mut self) {
        self.list
            .sort_by(|a, b| b.updated.cmp(&a.updated).then_with(|| a.id.cmp(&b.id)));
    }

    #[cfg(test)]
    pub fn list(&self) -> &[Notification] {
        &self.list
    }
}

impl Inbox {
    /// An inbox that follows no machine yet.
    pub fn new() -> Self {
        Self {
            feeds: Vec::new(),
            local: VecDeque::new(),
            focus: Focus {
                active: true,
                selected: None,
            },
            open: false,
            sending: HashSet::new(),
            answers: HashMap::new(),
            armed: None,
            notice: None,
        }
    }

    /// Records operation feedback in this window's center and raises a
    /// toast; its key's machine is empty, as no server holds it. Only
    /// failures count as unread: "Nothing needs you" or a deletion that
    /// went through says so once and stays quiet. The same feedback again
    /// moves its entry up instead of adding one. The newest 100 stay.
    pub fn report(&mut self, kind: &str, title: &str, detail: String, cx: &mut Context<Self>) {
        let now = chrono::Utc::now().fixed_offset();
        let level = if kind == "failed" {
            "important"
        } else {
            "quiet"
        };
        let id = match self.local.front_mut() {
            Some(n) if n.kind == kind && n.title == title && n.detail == detail => {
                n.updated = now;
                n.read = false;
                n.id.clone()
            }
            _ => {
                let id = format!("viewer/{}", ev_client::new_input_id());
                self.local.push_front(Notification {
                    id: id.clone(),
                    kind: kind.into(),
                    level: level.into(),
                    title: title.into(),
                    detail,
                    target: ev_client::Target::default(),
                    actions: Vec::new(),
                    question: None,
                    state: id.clone(),
                    created: now,
                    updated: now,
                    read: false,
                    done: String::new(),
                    jev: None,
                    version: 0,
                });
                self.local.truncate(100);
                id
            }
        };
        cx.emit(InboxEvent::Raised((String::new(), id)));
        cx.notify();
    }

    /// Follows the notifications of each listed machine, and stops
    /// following those no longer listed.
    pub fn follow(&mut self, servers: &[(String, Client)], cx: &mut Context<Self>) {
        let before = self.feeds.len();
        self.feeds.retain(|f| {
            servers
                .iter()
                .any(|(m, c)| *m == f.machine && c.endpoint() == f.client.endpoint())
        });
        for (machine, client) in servers {
            if self.feeds.iter().any(|f| f.machine == *machine) {
                continue;
            }
            let (rx, follow) = feed::notifications(client.clone());
            let name = machine.clone();
            let task = feed::deliver(rx, cx, move |inbox: &mut Self, signal, cx| {
                inbox.apply(&name, signal, cx);
            });
            self.feeds.push(Feed {
                machine: machine.clone(),
                client: client.clone(),
                items: Items::default(),
                _follow: follow,
                _task: task,
            });
        }
        self.sync_answers();
        if self.feeds.len() != before {
            self.feeds.sort_by(|a, b| a.machine.cmp(&b.machine));
            cx.notify();
        }
    }

    /// Applies what a machine's server sent.
    fn apply(&mut self, machine: &str, signal: NotifySignal, cx: &mut Context<Self>) {
        let Some(feed) = self.feeds.iter_mut().find(|f| f.machine == machine) else {
            return;
        };
        let mut changed: Vec<String> = changed_session(&signal, &feed.items).into_iter().collect();
        if let NotifySignal::Snapshot(list) = &signal {
            changed.extend(list.iter().map(|n| n.target.session.clone()));
        }
        let raised = feed.items.apply(signal);
        self.sync_answers();
        for id in raised {
            let key = (machine.to_string(), id);
            if self.watched(&key) {
                self.read(&[key], cx);
                continue;
            }
            cx.emit(InboxEvent::Raised(key));
        }
        for session in changed.into_iter().filter(|s| !s.is_empty()) {
            cx.emit(InboxEvent::Changed {
                machine: machine.to_string(),
                session,
            });
        }
        cx.notify();
    }

    /// Whether the reader looks at the session of a notification now.
    fn watched(&self, key: &NotificationKey) -> bool {
        let Some(n) = self.get(key) else {
            return false;
        };
        self.focus.active
            && self
                .focus
                .selected
                .as_ref()
                .is_some_and(|(m, s)| *m == key.0 && *s == n.target.session)
    }

    /// Notes where the reader looks; what they now see is read.
    pub fn set_focus(
        &mut self,
        active: bool,
        selected: Option<NotificationKey>,
        cx: &mut Context<Self>,
    ) {
        let focus = Focus { active, selected };
        if self.focus == focus {
            return;
        }
        self.focus = focus;
        let seen: Vec<NotificationKey> = self
            .all()
            .filter(|(m, n)| !n.read && self.watched(&((*m).to_string(), n.id.clone())))
            .map(|(m, n)| (m.to_string(), n.id.clone()))
            .collect();
        if !seen.is_empty() {
            self.read(&seen, cx);
        }
        cx.notify();
    }

    pub fn active(&self) -> bool {
        self.focus.active
    }

    /// Every notification, the most recently updated first, with its
    /// machine.
    pub fn all(&self) -> impl Iterator<Item = (&str, &Notification)> {
        let mut all: Vec<(&str, &Notification)> = self
            .feeds
            .iter()
            .flat_map(|f| f.items.list.iter().map(move |n| (f.machine.as_str(), n)))
            .chain(self.local.iter().map(|n| ("", n)))
            .collect();
        all.sort_by_key(|(_, n)| std::cmp::Reverse(n.updated));
        all.into_iter()
    }

    pub fn get(&self, (machine, id): &NotificationKey) -> Option<&Notification> {
        if machine.is_empty() {
            return self.local.iter().find(|n| n.id == *id);
        }
        self.feeds
            .iter()
            .find(|f| f.machine == *machine)?
            .items
            .list
            .iter()
            .find(|n| n.id == *id)
    }

    /// The notification of a session's slot, when it has one.
    pub fn of_session(&self, machine: &str, session: &str) -> Option<&Notification> {
        self.get(&(machine.to_string(), format!("session/{session}")))
    }

    /// How many notifications the reader has not read; quiet ones count
    /// only in the center.
    pub fn unread(&self) -> usize {
        self.feeds
            .iter()
            .flat_map(|feed| &feed.items.list)
            .chain(&self.local)
            .filter(|notification| !notification.read && !notification.quiet())
            .count()
    }

    fn client(&self, machine: &str) -> Option<Client> {
        self.feeds
            .iter()
            .find(|f| f.machine == machine)
            .map(|f| f.client.clone())
    }

    /// Marks notifications read, here at once and on their servers.
    pub fn read(&mut self, keys: &[NotificationKey], cx: &mut Context<Self>) {
        let mut by_machine: HashMap<String, Vec<String>> = HashMap::new();
        for (machine, id) in keys {
            if machine.is_empty() {
                if let Some(n) = self.local.iter_mut().find(|n| n.id == *id) {
                    n.read = true;
                }
                continue;
            }
            let Some(feed) = self.feeds.iter_mut().find(|f| f.machine == *machine) else {
                continue;
            };
            if let Some(n) = feed.items.list.iter_mut().find(|n| n.id == *id && !n.read) {
                n.read = true;
                by_machine
                    .entry(machine.clone())
                    .or_default()
                    .push(id.clone());
            }
        }
        for (machine, ids) in by_machine {
            if let Some(client) = self.client(&machine) {
                cx.background_executor()
                    .spawn(async move { client.read_notifications(&ids, false) })
                    .detach();
            }
        }
        cx.notify();
    }

    /// Marks every notification of every machine read.
    pub fn read_all(&mut self, cx: &mut Context<Self>) {
        let keys: Vec<NotificationKey> = self
            .all()
            .filter(|(_, n)| !n.read)
            .map(|(m, n)| (m.to_string(), n.id.clone()))
            .collect();
        self.read(&keys, cx);
    }

    /// Opens a target and marks it read, or reveals local feedback in the center.
    pub fn open(&mut self, key: &NotificationKey, cx: &mut Context<Self>) {
        let Some(n) = self.get(key) else {
            return;
        };
        let session = n.target.session.clone();
        let memory = (n.kind == "memory").then(|| n.target.repo.clone());
        if key.0.is_empty() {
            // local feedback has no other destination for its full detail.
            self.open = true;
            cx.notify();
            return;
        }
        self.read(std::slice::from_ref(key), cx);
        self.open = false;
        if let Some(repo) = memory.filter(|_| session.is_empty()) {
            cx.emit(InboxEvent::OpenMemory {
                machine: key.0.clone(),
                repo,
            });
        } else if !session.is_empty() {
            cx.emit(InboxEvent::Open {
                machine: key.0.clone(),
                session,
            });
        }
        cx.notify();
    }

    /// The state of an action's button: whether it is on its way, and
    /// whether a first click armed it, with who has control.
    pub fn state(&self, key: &NotificationKey, action: &str) -> (bool, Option<&str>) {
        let name = action_name(key, action);
        let armed = self
            .armed
            .as_ref()
            .filter(|(n, _)| *n == name)
            .map(|(_, who)| who.as_str());
        (self.sending.contains(&name), armed)
    }

    /// Runs an action of a notification. One that would take control
    /// from another client asks for a second click.
    pub fn act(&mut self, key: &NotificationKey, action: &str, cx: &mut Context<Self>) {
        if key.0.is_empty() {
            return;
        }
        let Some(n) = self.get(key) else {
            return;
        };
        let Some(a) = n.actions.iter().find(|a| a.id == action) else {
            return;
        };
        if a.effect == "open" {
            self.open(key, cx);
            return;
        }
        let (id, state) = (n.id.clone(), n.state.clone());
        let name = action_name(key, action);
        let Some(client) = self.client(&key.0) else {
            return;
        };
        if !self.sending.insert(name.clone()) {
            return;
        }
        let act = ev_client::Act {
            id,
            state,
            action: action.to_owned(),
            key: ev_client::new_input_id(),
            claim: self.armed.as_ref().is_some_and(|(n, _)| *n == name),
        };
        self.armed = None;
        self.notice = None;
        let key = key.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let sent = cx
                .background_executor()
                .spawn(async move { client.act(&act) })
                .await;
            let _ = this.update(cx, |inbox, cx| {
                inbox.sending.remove(&name);
                match sent {
                    Ok(()) => {}
                    Err(err) if err.code() == Some("not_controller") => {
                        inbox.armed = Some((name, "another client".into()));
                    }
                    Err(err) => inbox.notice = Some(format!("Could not do that: {err}")),
                }
                cx.emit(InboxEvent::Changed {
                    machine: key.0.clone(),
                    session: inbox
                        .get(&key)
                        .map(|n| n.target.session.clone())
                        .unwrap_or_default(),
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub fn toggle_center(&mut self, cx: &mut Context<Self>) {
        self.open = !self.open;
        cx.notify();
    }

    #[cfg(any(test, feature = "perf"))]
    pub fn insert(&mut self, machine: &str, client: Client, list: Vec<Notification>) {
        let mut items = Items::default();
        items.apply(NotifySignal::Snapshot(list));
        self.feeds.push(Feed {
            machine: machine.to_string(),
            client,
            items,
            _follow: feed::NotificationFollow::default(),
            _task: Task::ready(()),
        });
    }

    #[cfg(any(test, feature = "perf"))]
    pub fn push(&mut self, machine: &str, n: Notification, cx: &mut Context<Self>) {
        self.apply(machine, NotifySignal::Upsert(Box::new(n)), cx);
    }
}

impl Default for Inbox {
    fn default() -> Self {
        Self::new()
    }
}

fn action_name((machine, id): &NotificationKey, action: &str) -> String {
    format!("{machine}/{id}/{action}")
}

/// The session whose notification a signal changes.
fn changed_session(signal: &NotifySignal, items: &Items) -> Option<String> {
    let id = match signal {
        NotifySignal::Upsert(n) => return Some(n.target.session.clone()),
        NotifySignal::Remove(id) => id,
        _ => return None,
    };
    items
        .list
        .iter()
        .find(|n| n.id == *id)
        .map(|n| n.target.session.clone())
}

/// The icon of a notification and its color.
pub fn look(n: &Notification) -> (Icon, Rgba) {
    let verdict = n.jev.as_ref().map_or("", |v| v.verdict.as_str());
    match (n.kind.as_str(), verdict) {
        ("approval", _) => (Icon::ShieldCheck, theme::attention()),
        ("question", _) => (Icon::MessageQuestion, theme::attention()),
        ("failed", _) => (Icon::CircleX, theme::danger()),
        ("jev", "uncertain") => (Icon::CircleHelp, theme::accent()),
        ("info", _) => (Icon::Info, theme::muted()),
        ("jev", _) => (Icon::CircleAlert, theme::attention()),
        ("finished", "verified") => (Icon::BadgeCheck, theme::added()),
        ("finished", _) => (Icon::CircleCheck, theme::muted()),
        ("subagents", _) => (Icon::Users, theme::muted()),
        ("memory", _) => (Icon::ListChecks, theme::accent()),
        ("goal", _) if n.important() => (Icon::Target, theme::attention()),
        ("goal", _) => (Icon::BadgeCheck, theme::added()),
        ("machine", _) if n.important() => (Icon::WifiOff, theme::danger()),
        ("machine", _) => (Icon::Wifi, theme::added()),
        _ => (Icon::Circle, theme::muted()),
    }
}

/// Notifications of every kind across sessions, the newest first, for
/// tests and timings.
#[cfg(any(test, feature = "perf"))]
pub fn fixture(count: usize) -> Vec<Notification> {
    let kinds = [
        (
            "approval",
            "important",
            "Approval needed",
            "Fix the flaky test: shell rm -rf build",
        ),
        (
            "jev",
            "important",
            "Jev: not done",
            "Add the parser: the checks the request calls for were not shown to pass",
        ),
        (
            "finished",
            "normal",
            "Finished",
            "Review the scheduler design",
        ),
        (
            "failed",
            "important",
            "Turn failed",
            "Port the label routine: context deadline exceeded",
        ),
        (
            "question",
            "important",
            "Question",
            "Pick a store: which one should hold results?",
        ),
        (
            "subagents",
            "quiet",
            "3 subagents finished",
            "Read the scheduler",
        ),
    ];
    (0..count)
        .map(|i| {
            let (kind, level, title, detail) = kinds[i % kinds.len()];
            let minutes = i64::try_from(i).unwrap_or(0) * 37;
            let at = chrono::Utc::now().fixed_offset() - chrono::Duration::minutes(minutes);
            let actions = match kind {
                "approval" => serde_json::json!([
                    {"id": "approve", "label": "Approve", "effect": "approve", "primary": true},
                    {"id": "deny", "label": "Deny", "effect": "deny"}]),
                "jev" => serde_json::json!([
                    {"id": "continue", "label": "Continue", "effect": "steer", "primary": true},
                    {"id": "dismiss", "label": "Dismiss", "effect": "dismiss"}]),
                "failed" => serde_json::json!([
                    {"id": "retry", "label": "Retry", "effect": "retry", "primary": true}]),
                _ => serde_json::json!([]),
            };
            serde_json::from_value(serde_json::json!({
                "id": format!("session/{i:032x}"), "kind": kind, "level": level,
                "title": title, "detail": detail,
                "target": {"session": format!("{i:032x}"), "repo": format!("github.com/x/project-{}", i % 7)},
                "actions": actions, "state": format!("s{i}"),
                "created": at, "updated": at, "read": i % 3 == 0, "version": i,
            }))
            .expect("a fixture notification")
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn note(id: &str, state: &str, minute: u32) -> Notification {
        serde_json::from_value(serde_json::json!({
            "id": id, "kind": "approval", "level": "important",
            "title": "Approval needed", "detail": "Fix the test: shell rm -rf build",
            "target": {"session": id.trim_start_matches("session/")},
            "actions": [
                {"id": "approve", "label": "Approve", "effect": "approve", "primary": true},
                {"id": "deny", "label": "Deny", "effect": "deny"},
            ],
            "state": state,
            "created": format!("2026-10-19T09:{minute:02}:00Z"),
            "updated": format!("2026-10-19T09:{minute:02}:00Z"),
        }))
        .unwrap()
    }

    #[ev_gui::test]
    fn unread_counts_machine_slots_and_local_feedback(cx: &mut ev_gui::TestAppContext) {
        use ev_gui::AppContext;
        let inbox = cx.new(|_| Inbox::new());
        inbox.update(cx, |inbox, cx| {
            assert_eq!(inbox.unread(), 0);
            let mut normal = note("session/normal", "x", 1);
            normal.level = "normal".into();
            let mut quiet = note("session/quiet", "x", 1);
            quiet.level = "quiet".into();
            let mut read = note("session/read", "x", 1);
            read.read = true;
            inbox.insert(
                "mac",
                crate::bench_client(),
                vec![note("session/shared", "x", 1), normal, quiet, read],
            );
            inbox.insert(
                "xps",
                crate::bench_client(),
                vec![note("session/shared", "x", 1)],
            );
            assert_eq!(inbox.unread(), 3, "machine slots have separate identities");
            inbox.report("failed", "Save blocked", "Save first".into(), cx);
            inbox.report("info", "Nothing needs you", String::new(), cx);
            assert_eq!(
                inbox.unread(),
                4,
                "quiet local feedback stays out of the bell"
            );
            inbox.apply("mac", NotifySignal::Remove("session/shared".into()), cx);
            assert_eq!(inbox.unread(), 3);
            inbox.apply("xps", NotifySignal::Snapshot(Vec::new()), cx);
            assert_eq!(inbox.unread(), 2);
            let local = inbox
                .local
                .iter()
                .find(|note| note.kind == "failed")
                .unwrap();
            let key = (String::new(), local.id.clone());
            inbox.read(&[key], cx);
            assert_eq!(inbox.unread(), 1);
            inbox.apply("mac", NotifySignal::Snapshot(Vec::new()), cx);
            assert_eq!(inbox.unread(), 0);
        });
    }

    #[ev_gui::test]
    fn local_feedback_raises_and_reads_without_a_server(cx: &mut ev_gui::TestAppContext) {
        use ev_gui::AppContext;
        let inbox = cx.new(|_| Inbox::new());
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let observed = events.clone();
        let _subscription = cx.update(|cx| {
            cx.subscribe(&inbox, move |_, event: &InboxEvent, _| {
                observed.borrow_mut().push(event.clone());
            })
        });
        inbox.update(cx, |inbox, cx| {
            inbox.set_focus(true, Some(("mac".into(), "a".into())), cx);
            inbox.report(
                "failed",
                "Deletion blocked",
                "Archive the parent first".into(),
                cx,
            );
        });
        let key = inbox.read_with(cx, |inbox, _| {
            assert_eq!(inbox.unread(), 1);
            let (machine, n) = inbox.all().next().unwrap();
            assert_eq!(machine, "");
            assert!(n.important());
            assert_eq!(n.detail, "Archive the parent first");
            assert_eq!(n.actions.len(), 0);
            (machine.into(), n.id.clone())
        });
        assert_eq!(*events.borrow(), [InboxEvent::Raised(key.clone())]);
        inbox.update(cx, |inbox, cx| {
            assert!(!inbox.open);
            inbox.open(&key, cx);
            assert!(
                inbox.open,
                "a local toast reveals its full detail in the center"
            );
            assert_eq!(inbox.get(&key).unwrap().detail, "Archive the parent first");
            assert_eq!(inbox.unread(), 1);
            inbox.act(&key, "retry", cx);
            assert!(inbox.sending.is_empty());
            assert!(inbox.feeds.is_empty());
            inbox.report("info", "Nothing needs you", String::new(), cx);
            inbox.read_all(cx);
            assert!(inbox.all().all(|(_, n)| n.read));
        });
        assert_eq!(
            events.borrow().len(),
            2,
            "no navigation events for local cards"
        );
        assert_eq!(
            Inbox::new().all().count(),
            0,
            "another window has no history"
        );
    }

    #[ev_gui::test]
    fn local_news_stays_quiet_and_repeats_move_up(cx: &mut ev_gui::TestAppContext) {
        use ev_gui::AppContext;
        let inbox = cx.new(|_| Inbox::new());
        let raised = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = raised.clone();
        let _subscription = cx.update(|cx| {
            cx.subscribe(&inbox, move |_, event: &InboxEvent, _| {
                if matches!(event, InboxEvent::Raised(_)) {
                    count.set(count.get() + 1);
                }
            })
        });
        inbox.update(cx, |inbox, cx| {
            for _ in 0..3 {
                inbox.report("info", "Nothing needs you", String::new(), cx);
            }
            inbox.report(
                "finished",
                "Session deletion",
                "Deleted 1 session".into(),
                cx,
            );
            assert_eq!(inbox.local.len(), 2, "a repeat moves its entry up");
            assert_eq!(inbox.unread(), 0, "only failures count as unread");
            inbox.report("info", "Nothing needs you", String::new(), cx);
            assert_eq!(inbox.local.len(), 3, "not after other feedback");
            inbox.report("failed", "Quit blocked", "Save first".into(), cx);
            inbox.report("failed", "Quit blocked", "Save first".into(), cx);
            assert_eq!(inbox.unread(), 1);
            let key = (String::new(), inbox.local[0].id.clone());
            inbox.read(std::slice::from_ref(&key), cx);
            inbox.report("failed", "Quit blocked", "Save first".into(), cx);
            assert_eq!(inbox.unread(), 1, "a repeated failure is news again");
        });
        assert_eq!(raised.get(), 8, "every report raises a toast");
    }

    #[ev_gui::test]
    fn local_history_survives_feed_changes_and_is_bounded(cx: &mut ev_gui::TestAppContext) {
        use ev_gui::AppContext;
        let inbox = cx.new(|_| Inbox::new());
        inbox.update(cx, |inbox, cx| {
            for i in 0..105 {
                inbox.report("failed", "Feedback", i.to_string(), cx);
            }
            assert_eq!(inbox.local.len(), 100);
            assert_eq!(inbox.local.front().unwrap().detail, "104");
            assert_eq!(inbox.local.back().unwrap().detail, "5");
            inbox.insert(
                "mac",
                crate::bench_client(),
                vec![note("session/a", "x", 1)],
            );
            inbox.apply("mac", NotifySignal::Snapshot(Vec::new()), cx);
            assert_eq!(inbox.all().count(), 100);
            inbox.follow(&[], cx);
            assert!(inbox.feeds.is_empty());
            assert_eq!(inbox.all().count(), 100);
            let keys: Vec<_> = inbox.all().map(|(m, n)| (m.into(), n.id.clone())).collect();
            assert!(keys.iter().all(|key| inbox.get(key).is_some()));
            inbox.read(&keys[..1], cx);
            assert_eq!(inbox.unread(), 99);
            inbox.read_all(cx);
            assert_eq!(inbox.unread(), 0);
        });
    }

    #[cfg(target_os = "macos")]
    #[ev_gui::test]
    fn sound_follows_news_and_focus_without_opening_audio(cx: &mut ev_gui::TestAppContext) {
        use crate::sound::{self, Cue};
        use ev_gui::AppContext;
        let inbox = cx.new(|_| Inbox::new());
        let heard = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let recorded = heard.clone();
        let _subscription = cx.update(|cx| {
            let take = sound::test_sink(cx);
            cx.subscribe(&inbox, move |inbox, event: &InboxEvent, cx| {
                if let InboxEvent::Raised(key) = event {
                    if let Some(n) = inbox.read(cx).get(key) {
                        sound::notify(n, cx);
                    }
                    if let Some(cue) = take() {
                        recorded.borrow_mut().push(cue);
                    }
                }
            })
        });
        inbox.update(cx, |inbox, cx| {
            inbox.insert("mac", crate::bench_client(), Vec::new());
            inbox.feeds[0].items = Items::default();
            inbox.apply(
                "mac",
                NotifySignal::Snapshot(vec![note("session/a", "old", 1)]),
                cx,
            );
            inbox.apply(
                "mac",
                NotifySignal::Upsert(Box::new(note("session/a", "old", 2))),
                cx,
            );
            let mut quiet = note("session/b", "quiet", 3);
            quiet.level = "quiet".into();
            inbox.apply("mac", NotifySignal::Upsert(Box::new(quiet)), cx);
            let mut read = note("session/b", "read", 4);
            read.read = true;
            inbox.apply("mac", NotifySignal::Upsert(Box::new(read)), cx);
            inbox.set_focus(true, Some(("mac".into(), "a".into())), cx);
            inbox.apply(
                "mac",
                NotifySignal::Upsert(Box::new(note("session/a", "watching", 5))),
                cx,
            );
        });
        assert!(
            heard.borrow().is_empty(),
            "history, repeats, quiet, read and watched notes stay silent"
        );
        inbox.update(cx, |inbox, cx| {
            inbox.set_focus(false, Some(("mac".into(), "a".into())), cx);
            inbox.apply(
                "mac",
                NotifySignal::Upsert(Box::new(note("session/a", "away", 6))),
                cx,
            );
            inbox.apply(
                "mac",
                NotifySignal::Snapshot(vec![
                    note("session/a", "away", 6),
                    note("session/c", "new", 7),
                ]),
                cx,
            );
            inbox.report(
                "finished",
                "Session deletion",
                "Deleted one session".into(),
                cx,
            );
            inbox.report("failed", "Deletion blocked", "Archive first".into(), cx);
        });
        assert_eq!(
            *heard.borrow(),
            [Cue::Attention, Cue::Attention, Cue::Error]
        );
    }

    #[test]
    fn only_news_raises() {
        let mut items = Items::default();
        let first = items.apply(NotifySignal::Snapshot(vec![note("session/a", "x", 1)]));
        assert!(first.is_empty(), "what a machine had raises nothing");
        let same = items.apply(NotifySignal::Upsert(Box::new(note("session/a", "x", 2))));
        assert!(same.is_empty(), "the same state again raises nothing");
        let moved = items.apply(NotifySignal::Upsert(Box::new(note("session/a", "y", 3))));
        assert_eq!(moved, ["session/a"]);
        let mut read = note("session/b", "z", 4);
        read.read = true;
        assert_eq!(
            items.apply(NotifySignal::Upsert(Box::new(read))),
            Vec::<String>::new()
        );
        let mut quiet = note("subagents/a", "q", 5);
        quiet.level = "quiet".into();
        assert_eq!(
            items.apply(NotifySignal::Upsert(Box::new(quiet))),
            Vec::<String>::new()
        );
        assert_eq!(items.list()[0].id, "subagents/a", "newest first");
        items.apply(NotifySignal::Remove("session/a".into()));
        assert_eq!(items.list().len(), 2);
        // after a reconnect, what changed while away raises.
        let again = items.apply(NotifySignal::Snapshot(vec![note("session/c", "w", 6)]));
        assert_eq!(again, ["session/c"]);
    }
}
