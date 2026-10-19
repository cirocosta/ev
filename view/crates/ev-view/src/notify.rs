//! Notifications: what the servers bring to the reader's attention. The
//! inbox follows each machine's notifications and runs their actions;
//! the toasts, the bell, and the notification center draw it, each a
//! view of its own, so that a notification redraws them and not the
//! sidebar or the transcript.

use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::path::PathBuf;

use ev_client::{Client, Notification, NotifySignal};
use gpui::{Context, EventEmitter, Rgba, Task};
use serde::{Deserialize, Serialize};

use crate::icons::Icon;
use crate::theme;

pub mod center;
mod toasts;

pub use center::{Bell, Center};
pub use toasts::{Toasts, actions, button, done_line};

/// A notification by the machine that holds it and its id there.
pub type Key = (String, String);

/// What the inbox tells the views around it.
#[derive(Debug, Clone, PartialEq)]
pub enum InboxEvent {
    /// A notification asks to show as a toast: it is new, or its state
    /// moved, and the reader is not already looking at it.
    Raised(Key),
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
    focus: Focus,
    /// Whether important notifications reach macOS while the window is
    /// in the background.
    pub system: bool,
    /// Whether the notification center shows.
    pub open: bool,
    /// Actions on their way, by `machine/id/action`.
    sending: HashSet<String>,
    /// An action that takes control from another client, armed by a
    /// first click, and who has control.
    armed: Option<(String, String)>,
    /// Why the last action failed.
    pub notice: Option<String>,
    settings: Option<PathBuf>,
}

struct Feed {
    machine: String,
    client: Client,
    items: Items,
    _task: Task<()>,
}

/// Where the reader looks: whether the window is active, and the session
/// it shows.
#[derive(Debug, Clone, Default, PartialEq)]
struct Focus {
    active: bool,
    selected: Option<(String, String)>,
}

impl EventEmitter<InboxEvent> for Inbox {}

/// The notifications of one machine, the most recently updated first.
#[derive(Debug, Default)]
pub struct Items {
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

/// The viewer's own settings of notifications, in `$EV_STATE`.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Settings {
    #[serde(default)]
    system: bool,
}

impl Inbox {
    /// An inbox that follows no machine yet, with the saved settings.
    pub fn new() -> Self {
        let settings = ev_client::default_socket()
            .parent()
            .map(|dir| dir.join("view-notifications.json"));
        let saved: Settings = settings
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Self {
            feeds: Vec::new(),
            focus: Focus {
                active: true,
                selected: None,
            },
            system: saved.system,
            open: false,
            sending: HashSet::new(),
            armed: None,
            notice: None,
            settings,
        }
    }

    /// Follows the notifications of each listed machine, and stops
    /// following those no longer listed.
    pub fn follow(&mut self, servers: &[(String, Client)], cx: &mut Context<Self>) {
        let before = self.feeds.len();
        self.feeds.retain(|f| {
            servers
                .iter()
                .any(|(m, c)| *m == f.machine && same(c, &f.client))
        });
        for (machine, client) in servers {
            if self.feeds.iter().any(|f| f.machine == *machine) {
                continue;
            }
            let task = spawn_feed(machine.clone(), client.clone(), cx);
            self.feeds.push(Feed {
                machine: machine.clone(),
                client: client.clone(),
                items: Items::default(),
                _task: task,
            });
        }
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
        for id in raised {
            let key = (machine.to_string(), id);
            if self.watched(&key) {
                self.read(&[key], cx);
                continue;
            }
            if let Some(n) = self.get(&key).filter(|n| n.important())
                && self.system
                && !self.focus.active
            {
                system_notification(machine, n);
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
    fn watched(&self, key: &Key) -> bool {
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
        selected: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        let focus = Focus { active, selected };
        if self.focus == focus {
            return;
        }
        self.focus = focus;
        let seen: Vec<Key> = self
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
            .collect();
        all.sort_by_key(|(_, n)| std::cmp::Reverse(n.updated));
        all.into_iter()
    }

    pub fn get(&self, (machine, id): &Key) -> Option<&Notification> {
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
        self.all().filter(|(_, n)| !n.read && !n.quiet()).count()
    }

    fn client(&self, machine: &str) -> Option<Client> {
        self.feeds
            .iter()
            .find(|f| f.machine == machine)
            .map(|f| f.client.clone())
    }

    /// Marks notifications read, here at once and on their servers.
    pub fn read(&mut self, keys: &[Key], cx: &mut Context<Self>) {
        let mut by_machine: HashMap<String, Vec<String>> = HashMap::new();
        for (machine, id) in keys {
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
        let keys: Vec<Key> = self
            .all()
            .filter(|(_, n)| !n.read)
            .map(|(m, n)| (m.to_string(), n.id.clone()))
            .collect();
        self.read(&keys, cx);
    }

    /// Opens a notification's target: its session, marked read.
    pub fn open(&mut self, key: &Key, cx: &mut Context<Self>) {
        let Some(n) = self.get(key) else {
            return;
        };
        let session = n.target.session.clone();
        let memory = (n.kind == "memory").then(|| n.target.repo.clone());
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
    pub fn state(&self, key: &Key, action: &str) -> (bool, Option<&str>) {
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
    pub fn act(&mut self, key: &Key, action: &str, cx: &mut Context<Self>) {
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
        let id = n.id.clone();
        let name = action_name(key, action);
        let Some(client) = self.client(&key.0) else {
            return;
        };
        if !self.sending.insert(name.clone()) {
            return;
        }
        let claim = self.armed.as_ref().is_some_and(|(n, _)| *n == name);
        self.armed = None;
        self.notice = None;
        let (key, action) = (key.clone(), action.to_string());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let sent = cx
                .background_executor()
                .spawn(async move { client.act(&id, &action, claim) })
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

    /// Turns macOS notifications on or off, and remembers it.
    pub fn toggle_system(&mut self, cx: &mut Context<Self>) {
        self.system = !self.system;
        if let Some(path) = self.settings.clone() {
            let bytes = serde_json::to_vec(&Settings {
                system: self.system,
            });
            cx.background_executor()
                .spawn(async move {
                    if let Ok(bytes) = bytes {
                        let _ = std::fs::write(path, bytes);
                    }
                })
                .detach();
        }
        cx.notify();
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

fn action_name((machine, id): &Key, action: &str) -> String {
    format!("{machine}/{id}/{action}")
}

/// Whether two clients reach the same server.
fn same(a: &Client, b: &Client) -> bool {
    format!("{:?}", a.endpoint()) == format!("{:?}", b.endpoint())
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

/// Follows one machine's notifications on a thread of its own, until the
/// inbox drops the task or the server says it has none.
fn spawn_feed(machine: String, client: Client, cx: &mut Context<Inbox>) -> Task<()> {
    let (tx, rx) = async_channel::unbounded();
    std::thread::spawn(move || {
        let _ = client.follow_notifications(|signal| match tx.send_blocking(signal) {
            Ok(()) => ControlFlow::Continue(()),
            Err(_) => ControlFlow::Break(()),
        });
    });
    cx.spawn(async move |this, cx| {
        while let Ok(signal) = rx.recv().await {
            if this
                .update(cx, |inbox, cx| inbox.apply(&machine, signal, cx))
                .is_err()
            {
                return;
            }
        }
    })
}

/// Posts a notification to macOS through System Events, so that it
/// reaches the reader while the window is in the background.
fn system_notification(machine: &str, n: &Notification) {
    let quote = |text: &str| {
        let text: String = text.chars().take(240).collect();
        format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
    };
    let script = format!(
        "tell application \"System Events\" to display notification {} with title {} subtitle {}",
        quote(&n.detail),
        quote("ev"),
        quote(&format!("{} \u{b7} {machine}", n.title)),
    );
    std::thread::spawn(move || {
        let _ = std::process::Command::new("/usr/bin/osascript")
            .args(["-e", &script])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    });
}

/// The icon of a notification and its color.
pub fn look(n: &Notification) -> (Icon, Rgba) {
    let verdict = n.jev.as_ref().map_or("", |v| v.verdict.as_str());
    match (n.kind.as_str(), verdict) {
        ("approval", _) => (Icon::ShieldCheck, theme::attention()),
        ("question", _) => (Icon::MessageQuestion, theme::attention()),
        ("failed", _) => (Icon::CircleX, theme::danger()),
        ("jev", "uncertain") => (Icon::CircleHelp, theme::accent()),
        ("jev", _) => (Icon::CircleAlert, theme::attention()),
        ("finished" | "routine", "verified") => (Icon::BadgeCheck, theme::added()),
        ("finished", _) => (Icon::CircleCheck, theme::muted()),
        ("subagents", _) => (Icon::Users, theme::muted()),
        ("memory", _) => (Icon::ListChecks, theme::accent()),
        ("routine", _) => (Icon::Repeat, theme::muted()),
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
