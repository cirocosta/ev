//! Durable notification slots, dismissal suppression and bounded subscriptions.
//! Session descriptions are supplied by the runtime; this module owns no sessions.
use crate::{Error, Result, fs, invalid};
use chrono::{Duration, Utc};
use ev_protocol::{Time, authority::text};
use flume::{Receiver, Sender as SyncSender};
use serde::{Deserialize, Serialize};
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, Weak},
};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Target {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub session: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub machine: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cwd: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub repo: String,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Action {
    pub id: String,
    pub label: String,
    pub effect: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub primary: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub approval: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub question: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub option: usize,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
}
#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes references to skip predicates.
fn is_zero(value: &usize) -> bool {
    *value == 0
}
impl Action {
    pub fn done(&self) -> String {
        match self.effect.as_str() {
            "approve" => "Approved".into(),
            "deny" => "Denied".into(),
            "answer" => format!("Answered {}", self.label),
            "steer" => "Continued".into(),
            "retry" => "Retried".into(),
            "resume_goal" => "Resumed".into(),
            "clear_goal" => "Cleared".into(),
            _ => String::new(),
        }
    }
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Notification {
    pub id: String,
    pub kind: String,
    pub level: String,
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
    pub target: Target,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<Action>,
    pub state: String,
    pub created: Option<Time>,
    pub updated: Option<Time>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub read: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub done: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jev: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question: Option<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<String>,
    #[serde(skip_serializing_if = "is_zero")]
    pub count: usize,
    pub version: u64,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct List {
    pub version: u64,
    pub notifications: Vec<Notification>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Frame {
    #[serde(rename = "type")]
    pub kind: String,
    pub version: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notifications: Vec<Notification>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notification: Option<Notification>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    version: u64,
    notifications: Vec<Notification>,
    /// The state of each slot's notification that was dismissed, pruned
    /// past the cap, or seen by a watcher as it happened, so a refresh does
    /// not raise the same state again.
    dismissed: BTreeMap<String, String>,
    projection_history: BTreeMap<String, Notification>,
    /// The actions clients ran, by the key each chose, so a retry after a
    /// lost answer finds its action even once the slot moved on.
    acted: BTreeMap<String, Acted>,
}
/// An action a client ran on one state of a notification. It is kept
/// before its session command runs, so a retry after a lost answer or a
/// restart can finish it without the notification.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Acted {
    pub id: String,
    pub state: String,
    pub action: Action,
    /// The session the action commands, if any.
    pub session: String,
    pub done: bool,
    pub at: Option<Time>,
}
/// What an action leaves of its notification.
pub enum Settle {
    /// Done, with the words that say how.
    Done(String),
    Read,
    Dismissed,
}
/// The most actions kept.
const ACTED: usize = 256;
/// The published state and its subscribers, behind a lock held only
/// briefly, so reads and subscriptions never wait on disk.
struct Inner {
    file: Arc<Saved>,
    subscribers: BTreeMap<u64, SyncSender<Frame>>,
    next_subscriber: u64,
}
pub struct Center {
    path: PathBuf,
    inner: Arc<Mutex<Inner>>,
    /// Held by a writer from reading the published state through its
    /// durable replacement and publication, so each write starts from the
    /// one before it.
    writer: Mutex<()>,
}
type Writer<'a> = MutexGuard<'a, ()>;
pub struct Subscription {
    pub snapshot: List,
    pub receiver: Receiver<Frame>,
    id: u64,
    owner: Weak<Mutex<Inner>>,
}
impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.upgrade()
            && let Ok(mut owner) = owner.lock()
        {
            owner.subscribers.remove(&self.id);
        }
    }
}
impl Center {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        let file = match fs::read(&path, 4 << 20) {
            Ok(bytes) => match serde_json::from_slice::<Saved>(&bytes) {
                Ok(saved) => saved,
                // keep a corrupt file for inspection, rather than overwrite
                // it with the next save or refuse to start.
                Err(error) => {
                    let aside =
                        path.with_extension(format!("json.corrupt-{}", crate::random_id(8)?));
                    std::fs::rename(&path, &aside)?;
                    eprintln!(
                        "ev: notifications file {} was corrupt ({error}); kept it as {}",
                        path.display(),
                        aside.display()
                    );
                    Saved::default()
                }
            },
            Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                Saved::default()
            }
            Err(error) => return Err(error),
        };
        Ok(Self {
            path,
            inner: Arc::new(Mutex::new(Inner {
                file: Arc::new(file),
                subscribers: BTreeMap::new(),
                next_subscriber: 0,
            })),
            writer: Mutex::new(()),
        })
    }
    fn lock(&self) -> Result<MutexGuard<'_, Inner>> {
        self.inner
            .lock()
            .map_err(|_| invalid("notification owner failed"))
    }
    /// Serializes a writer, answering the published state it starts from.
    fn write(&self) -> Result<(Writer<'_>, Arc<Saved>)> {
        let writer = self
            .writer
            .lock()
            .map_err(|_| invalid("notification writer failed"))?;
        let file = self.lock()?.file.clone();
        Ok((writer, file))
    }
    pub fn list(&self) -> Result<List> {
        let file = self.lock()?.file.clone();
        Ok(list(&file))
    }
    pub fn get(&self, id: &str) -> Result<Option<Notification>> {
        Ok(self
            .lock()?
            .file
            .notifications
            .iter()
            .find(|notification| notification.id == id)
            .cloned())
    }
    pub fn subscribe(&self) -> Result<Subscription> {
        let mut inner = self.lock()?;
        let (sender, receiver) = flume::bounded(256);
        let file = inner.file.clone();
        inner.next_subscriber = inner
            .next_subscriber
            .checked_add(1)
            .ok_or_else(|| invalid("notification subscriber identities exhausted"))?;
        let id = inner.next_subscriber;
        inner.subscribers.insert(id, sender);
        drop(inner);
        Ok(Subscription {
            snapshot: list(&file),
            receiver,
            id,
            owner: Arc::downgrade(&self.inner),
        })
    }
    /// The version of the notifications; any change moves it.
    pub fn version(&self) -> Result<u64> {
        Ok(self.lock()?.file.version)
    }
    pub fn set(&self, slot: &str, next: Option<Notification>) -> Result<()> {
        let (writer, file) = self.write()?;
        self.set_locked(&writer, &file, slot, next)
    }
    fn set_locked(
        &self,
        writer: &Writer<'_>,
        file: &Saved,
        slot: &str,
        next: Option<Notification>,
    ) -> Result<()> {
        // most refreshes change nothing; copy the file only for a change.
        let Some(change) = resolve(file, slot, next, Utc::now().fixed_offset()) else {
            return Ok(());
        };
        let mut saved = file.clone();
        let frame = apply(&mut saved, slot, change);
        self.commit(writer, saved, vec![frame])
    }
    pub fn mark_read(&self, ids: &[String], all: bool) -> Result<()> {
        let (writer, file) = self.write()?;
        // most calls change nothing; copy the file only for a change.
        let unread = |notification: &Notification| {
            !notification.read && (all || ids.contains(&notification.id))
        };
        if !file.notifications.iter().any(unread) {
            return Ok(());
        }
        let mut saved = (*file).clone();
        let mut frames = Vec::new();
        for notification in &mut saved.notifications {
            if unread(notification) {
                notification.read = true;
                saved.version += 1;
                notification.version = saved.version;
                frames.push(upsert(notification.clone(), saved.version));
            }
        }
        if !frames.is_empty() {
            self.commit(&writer, saved, frames)?;
        }
        Ok(())
    }
    /// Private derived history for projections that aggregate several occurrences.
    /// Dismissed entries remain absent from public get/list/action lookups.
    pub fn projection_previous(&self, id: &str) -> Result<Option<Notification>> {
        let inner = self.lock()?;
        Ok(inner
            .file
            .notifications
            .iter()
            .find(|notification| notification.id == id)
            .or_else(|| inner.file.projection_history.get(id))
            .cloned())
    }
    pub fn dismiss(&self, id: &str) -> Result<()> {
        let (writer, file) = self.write()?;
        let mut saved = (*file).clone();
        let frame = dismissal(&mut saved, id)?;
        self.commit(&writer, saved, vec![frame])
    }
    /// The action a client ran under `key`, if the store still keeps it.
    pub fn acted(&self, key: &str) -> Result<Option<Acted>> {
        Ok(self.lock()?.file.acted.get(key).cloned())
    }
    /// Keeps `acted` under `key` before its session command runs, so a
    /// retry can finish it; answers what the key already names, if any.
    pub fn pend(&self, key: &str, acted: Acted) -> Result<Acted> {
        let (writer, file) = self.write()?;
        if let Some(kept) = file.acted.get(key) {
            return Ok(kept.clone());
        }
        let mut saved = (*file).clone();
        let acted = Acted {
            done: false,
            at: Some(Utc::now().fixed_offset()),
            ..acted
        };
        saved.acted.insert(key.into(), acted.clone());
        self.commit(&writer, saved, Vec::new())?;
        Ok(acted)
    }
    /// Records `acted` done under `key` and leaves notification `id` as
    /// `settle` says, in one write. Only the state the action was taken on
    /// changes: a later state of the slot is another matter.
    pub fn settle(&self, id: &str, key: &str, acted: Acted, settle: &Settle) -> Result<()> {
        let (writer, file) = self.write()?;
        if let Some(kept) = file.acted.get(key) {
            if kept.id != acted.id || kept.state != acted.state || kept.action.id != acted.action.id
            {
                return Err(Error::Conflict(
                    "the action key was used for another action; use a new key".into(),
                ));
            }
            if kept.done {
                return Ok(());
            }
        }
        let mut saved = (*file).clone();
        let state = acted.state.clone();
        let acted = Acted {
            done: true,
            at: Some(Utc::now().fixed_offset()),
            ..acted
        };
        saved.acted.insert(key.into(), acted);
        let current =
            |notification: &Notification| notification.id == id && notification.state == state;
        let mut frames = Vec::new();
        if let Settle::Dismissed = settle {
            if saved.notifications.iter().any(current) {
                frames.push(dismissal(&mut saved, id)?);
            }
        } else if let Some(notification) = saved.notifications.iter_mut().find(|n| current(n)) {
            notification.read = true;
            if let Settle::Done(done) = settle {
                notification.done.clone_from(done);
                notification.actions.clear();
            }
            saved.version += 1;
            notification.version = saved.version;
            frames.push(upsert(notification.clone(), saved.version));
        }
        self.commit(&writer, saved, frames)
    }
    /// Drop everything kept for `slot`, as when its session is deleted:
    /// its notification and the marker that keeps a delivered state away.
    pub fn forget(&self, slot: &str) -> Result<()> {
        let (writer, file) = self.write()?;
        if !file.dismissed.contains_key(slot)
            && !file.projection_history.contains_key(slot)
            && !file.notifications.iter().any(|n| n.id == slot)
        {
            return Ok(());
        }
        let mut saved = (*file).clone();
        saved.dismissed.remove(slot);
        saved.projection_history.remove(slot);
        let frames = set(&mut saved, slot, None, Utc::now().fixed_offset())
            .into_iter()
            .collect();
        self.commit(&writer, saved, frames)
    }
    /// Saves `saved` durably, then publishes it and its frames; the
    /// writer guard proves no other write runs meanwhile.
    fn commit(&self, _writer: &Writer<'_>, mut saved: Saved, mut frames: Vec<Frame>) -> Result<()> {
        let cutoff = Utc::now().fixed_offset() - Duration::days(14);
        saved
            .notifications
            .sort_by(|a, b| b.updated.cmp(&a.updated).then_with(|| a.id.cmp(&b.id)));
        // newest first, so the stale ones and those past the cap are a
        // suffix. they were delivered: a refresh must not raise them anew,
        // and subscribers drop them as the list does.
        let kept = saved
            .notifications
            .iter()
            .take_while(|notification| {
                notification
                    .updated
                    .is_some_and(|updated| updated >= cutoff)
            })
            .count()
            .min(200);
        let pruned = saved.notifications.split_off(kept);
        // a row this write prunes needs no upsert before its removal, and
        // skipping it keeps one write within a subscriber's buffer.
        frames.retain(|frame| {
            (frame.notification.as_ref()).is_none_or(|n| pruned.iter().all(|p| p.id != n.id))
        });
        for notification in pruned {
            saved.version += 1;
            frames.push(remove(&notification.id, saved.version));
            hide(&mut saved, notification);
        }
        if saved.projection_history.len() > 200 {
            let mut oldest = saved
                .projection_history
                .values()
                .map(|notification| (notification.updated, notification.id.clone()))
                .collect::<Vec<_>>();
            oldest.sort();
            let excess = oldest.len() - 200;
            for (_, id) in oldest.into_iter().take(excess) {
                saved.projection_history.remove(&id);
            }
        }
        // forgetting a deleted session drops its marker; this bound only
        // keeps leaked ones from growing the file without limit. session
        // markers are the ones that leak, and they go first: taking the
        // first key of all dropped the machine and memory markers, whose
        // dismissed notifications then came back on the next pass.
        while saved.dismissed.len() > 10_000 {
            let leaked = saved
                .dismissed
                .range("session/".to_owned()..)
                .next()
                .map(|(slot, _)| slot.clone())
                .filter(|slot| slot.starts_with("session/"));
            match leaked {
                Some(slot) => saved.dismissed.remove(&slot),
                None => saved.dismissed.pop_first().map(|(_, state)| state),
            };
        }
        // a retry comes within seconds, long before this many more actions;
        // keys are random, so the oldest go by time.
        if saved.acted.len() > ACTED {
            let mut ages: Vec<_> = saved
                .acted
                .iter()
                .map(|(key, acted)| (acted.at, key.clone()))
                .collect();
            ages.sort_unstable();
            for (_, key) in ages.into_iter().take(saved.acted.len() - ACTED) {
                saved.acted.remove(&key);
            }
        }
        let bytes = serde_json::to_vec(&saved)?;
        if bytes.len() > 4 << 20 {
            return Err(invalid("notifications exceed 4 MiB"));
        }
        if let Some(parent) = self.path.parent() {
            fs::private_dir(parent)?;
        }
        fs::replace(&self.path, &bytes)?;
        #[cfg(test)]
        gate::pause()?;
        let mut inner = self.lock()?;
        inner.file = Arc::new(saved);
        for frame in frames {
            inner
                .subscribers
                .retain(|_, sender| sender.try_send(frame.clone()).is_ok());
        }
        Ok(())
    }
    pub fn refresh_session(&self, session: &Value, verdict: Option<&Value>) -> Result<()> {
        let id = text(session, "id");
        if id.is_empty() {
            return Err(invalid("session notification needs an id"));
        }
        let slot = format!("session/{id}");
        // one write, reading the previous notification in place.
        let (writer, file) = self.write()?;
        let previous = file.notifications.iter().find(|n| n.id == slot);
        let mut seen = None;
        let next = project(session, verdict, previous, &mut seen);
        let Some(seen) = seen.filter(|seen| file.dismissed.get(&slot) != Some(seen)) else {
            return self.set_locked(&writer, &file, &slot, next);
        };
        // a watcher saw this turn end: mark it delivered, as a dismissal
        // does, so a refresh once the watcher leaves, or at startup, does
        // not raise it unread. no watcher change wakes that refresh.
        let mut saved = (*file).clone();
        let frames = set(&mut saved, &slot, next, Utc::now().fixed_offset())
            .into_iter()
            .collect();
        saved.dismissed.insert(slot, seen);
        self.commit(&writer, saved, frames)
    }
    pub fn proposals(&self, count: usize, newest: &str, words: &str, target: Target) -> Result<()> {
        if count == 0 {
            return self.set("memory/proposals", None);
        }
        self.set(
            "memory/proposals",
            Some(Notification {
                kind: "memory".into(),
                level: "normal".into(),
                title: if count == 1 {
                    "1 memory proposal".into()
                } else {
                    format!("{count} memory proposals")
                },
                detail: format!(
                    "Consolidation suggests facts to forget or promote: {}",
                    line(words, 160)
                ),
                target,
                state: format!("proposal:{newest}"),
                actions: vec![Action {
                    id: "open".into(),
                    label: "Open".into(),
                    effect: "open".into(),
                    primary: true,
                    ..Action::default()
                }],
                ..Notification::default()
            }),
        )
    }
}
/// Keep a removed notification's state, so the same state stays away.
fn hide(saved: &mut Saved, notification: Notification) {
    if notification.kind == "subagents" {
        let mut hidden = notification.clone();
        hidden.read = true;
        saved
            .projection_history
            .insert(notification.id.clone(), hidden);
    }
    saved.dismissed.insert(notification.id, notification.state);
}
fn list(saved: &Saved) -> List {
    let mut notifications = saved.notifications.clone();
    notifications.sort_by(|a, b| b.updated.cmp(&a.updated).then_with(|| a.id.cmp(&b.id)));
    List {
        version: saved.version,
        notifications,
    }
}
fn upsert(notification: Notification, version: u64) -> Frame {
    Frame {
        kind: "upsert".into(),
        version,
        notification: Some(notification),
        notifications: Vec::new(),
        id: String::new(),
    }
}
fn remove(id: &str, version: u64) -> Frame {
    Frame {
        kind: "remove".into(),
        version,
        id: id.into(),
        notification: None,
        notifications: Vec::new(),
    }
}
fn set(saved: &mut Saved, slot: &str, next: Option<Notification>, now: Time) -> Option<Frame> {
    let change = resolve(saved, slot, next, now)?;
    Some(apply(saved, slot, change))
}
/// Hides notification `id` in `saved`, answering the frame that removes it.
fn dismissal(saved: &mut Saved, id: &str) -> Result<Frame> {
    let notification = saved
        .notifications
        .iter()
        .find(|notification| notification.id == id)
        .cloned()
        .ok_or_else(|| {
            Error::NotFound("no such notification; it may have been answered or dismissed".into())
        })?;
    hide(saved, notification);
    Ok(set(saved, id, None, Utc::now().fixed_offset()).expect("notification existed"))
}
/// What setting `slot` to `next` changes in `saved`, if anything; reading
/// it first spares a copy of the file when nothing changes.
fn resolve(saved: &Saved, slot: &str, mut next: Option<Notification>, now: Time) -> Option<Change> {
    if next
        .as_ref()
        .is_some_and(|notification| saved.dismissed.get(slot) == Some(&notification.state))
    {
        next = None;
    }
    let previous = saved
        .notifications
        .iter()
        .find(|notification| notification.id == slot);
    let Some(mut next) = next else {
        previous?;
        return Some(Change {
            next: None,
            undismiss: false,
        });
    };
    // a new notification, or a new state of one, is no longer dismissed.
    let undismiss = previous.is_none_or(|previous| next.state != previous.state);
    next.id = slot.into();
    match previous {
        None => {
            next.created = Some(now);
            next.updated = Some(now);
        }
        Some(previous) if next.state != previous.state => {
            next.created = previous.created;
            next.updated = Some(now);
            next.read = false;
            next.done.clear();
        }
        Some(previous) => {
            next.created = previous.created;
            next.updated = previous.updated;
            next.read = previous.read;
            if next.done.is_empty() {
                next.done.clone_from(&previous.done);
            }
            next.version = previous.version;
            if next == *previous {
                return None;
            }
        }
    }
    Some(Change {
        next: Some(next),
        undismiss,
    })
}
/// A change [`resolve`] found: a removal, or the next notification.
struct Change {
    next: Option<Notification>,
    undismiss: bool,
}
fn apply(saved: &mut Saved, slot: &str, change: Change) -> Frame {
    saved
        .notifications
        .retain(|notification| notification.id != slot);
    saved.version += 1;
    let Some(mut next) = change.next else {
        return remove(slot, saved.version);
    };
    saved.projection_history.remove(slot);
    if change.undismiss {
        saved.dismissed.remove(slot);
    }
    next.version = saved.version;
    saved.notifications.push(next.clone());
    upsert(next, saved.version)
}
fn line(value: &str, limit: usize) -> String {
    let value = value
        .trim()
        .lines()
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if value.len() <= limit {
        value
    } else {
        format!("{}...", value[..value.floor_char_boundary(limit)].trim())
    }
}
fn title(session: &Value) -> String {
    for candidate in [
        session.pointer("/routine/name").and_then(Value::as_str),
        session.pointer("/label/title").and_then(Value::as_str),
        session.get("title").and_then(Value::as_str),
    ] {
        if let Some(candidate) = candidate.filter(|text| !text.is_empty()) {
            return line(candidate, 80);
        }
    }
    line(text(session, "id"), 12)
}
fn settled(previous: Option<&Notification>) -> Option<Notification> {
    let mut previous = previous?.clone();
    if ["approval", "question"].contains(&previous.kind.as_str()) {
        return None;
    }
    previous.actions.clear();
    Some(previous)
}

/// Derive a notification without taking a session owner lock. The supplied
/// description and verdict are snapshots, not another durable session state.
pub fn from_session(
    session: &Value,
    verdict: Option<&Value>,
    previous: Option<&Notification>,
) -> Option<Notification> {
    project(session, verdict, previous, &mut None)
}

/// [`from_session`], also setting `seen` to the state of a finished turn
/// a watcher saw end, which is held back rather than raised.
fn project(
    session: &Value,
    verdict: Option<&Value>,
    previous: Option<&Notification>,
    seen: &mut Option<String>,
) -> Option<Notification> {
    let status = text(session, "status");
    if status == "closed" {
        return None;
    }
    let target = Target {
        session: text(session, "id").into(),
        cwd: text(session, "cwd").into(),
        repo: text(session, "repo").into(),
        ..Target::default()
    };
    let mut notification = Notification {
        target,
        ..Notification::default()
    };
    if let Some(approval) = session.get("approval").filter(|value| !value.is_null()) {
        return Some(approval_notification(notification, session, approval));
    }
    if let Some(question) = session.get("question").filter(|value| !value.is_null()) {
        return Some(question_notification(notification, session, question));
    }
    if status != "running"
        && let Some(goal) = session
            .get("goal")
            .filter(|value| !value.is_null() && text(value, "status") != "cleared")
    {
        return goal_notification(
            notification,
            goal,
            text(session, "goal_notification_state"),
            previous,
        );
    }
    let Some(ended) = session.get("ended").filter(|value| !value.is_null()) else {
        return settled(previous);
    };
    if status == "running" || session.get("parent").is_some_and(|value| !value.is_null()) {
        return settled(previous);
    }
    let turn = text(ended, "turn");
    notification.state = format!(
        "ended:{}",
        if turn.is_empty() {
            text(ended, "time")
        } else {
            turn
        }
    );
    notification.detail = title(session);
    if let Some(previous) = previous.filter(|previous| previous.state == notification.state) {
        let current = verdict.filter(|verdict| !turn.is_empty() && text(verdict, "turn") == turn);
        if current.is_none_or(|current| {
            previous
                .jev
                .as_ref()
                .is_some_and(|old| old.get("time") == current.get("time"))
        }) {
            return Some(previous.clone());
        }
    }
    match text(ended, "status") {
        "error" => Some(failed_notification(notification, session, ended)),
        "done" => finished_notification(notification, session, turn, verdict, previous, seen),
        _ => settled(previous),
    }
}

fn approval_notification(
    mut notification: Notification,
    session: &Value,
    approval: &Value,
) -> Notification {
    let id = text(approval, "id");
    let effect = if text(approval, "hint").is_empty() {
        text(approval, "effect")
    } else {
        text(approval, "hint")
    };
    notification.kind = "approval".into();
    notification.level = "important".into();
    notification.title = "Approval needed".into();
    notification.detail = format!(
        "{}: {} {}",
        title(session),
        text(approval, "tool"),
        line(effect, 160)
    );
    notification.state = format!("approval:{id}");
    notification.actions = vec![
        Action {
            id: "approve".into(),
            label: "Approve".into(),
            effect: "approve".into(),
            approval: id.into(),
            primary: true,
            ..Action::default()
        },
        Action {
            id: "deny".into(),
            label: "Deny".into(),
            effect: "deny".into(),
            approval: id.into(),
            ..Action::default()
        },
    ];
    notification
}

fn question_notification(
    mut notification: Notification,
    session: &Value,
    question: &Value,
) -> Notification {
    let id = text(question, "id");
    notification.kind = "question".into();
    notification.level = "important".into();
    notification.title = "Question".into();
    notification.state = format!("question:{id}");
    notification.question = Some(question.clone());
    notification.detail = title(session);
    if let Some(questions) = question.get("questions").and_then(Value::as_array)
        && let Some(first) = questions.first()
    {
        notification.detail = format!("{}: {}", title(session), line(text(first, "question"), 200));
        if questions.len() == 1
            && !first
                .get("multiple")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        {
            for (index, option) in first
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .enumerate()
            {
                notification.actions.push(Action {
                    id: format!("answer-{index}"),
                    label: text(option, "title").into(),
                    effect: "answer".into(),
                    question: id.into(),
                    option: index,
                    primary: option
                        .get("recommended")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    ..Action::default()
                });
            }
        }
    }
    notification
}

fn goal_notification(
    mut notification: Notification,
    goal: &Value,
    actionable_state: &str,
    previous: Option<&Notification>,
) -> Option<Notification> {
    let status = text(goal, "status");
    notification.kind = "goal".into();
    notification.state = format!("goal:{}:{status}", text(goal, "id"));
    if matches!(status, "complete" | "verified") {
        notification.level = "normal".into();
        notification.title = if status == "verified" {
            "Goal verified"
        } else {
            "Goal complete"
        }
        .into();
        notification.detail = format!(
            "{}: {}",
            line(text(goal, "objective"), 120),
            text(goal, "reason")
        );
        return Some(notification);
    }
    if matches!(status, "paused" | "blocked" | "budget_limited") {
        if !actionable_state.is_empty() {
            actionable_state.clone_into(&mut notification.state);
        }
        notification.level = "important".into();
        notification.title = match status {
            "blocked" => "Goal blocked",
            "budget_limited" => "Goal budget reached",
            _ => "Goal paused",
        }
        .into();
        notification.detail = format!(
            "{}: {}",
            line(text(goal, "objective"), 120),
            text(goal, "reason")
        );
        notification.actions = vec![
            Action {
                id: "resume".into(),
                label: "Resume".into(),
                effect: "resume_goal".into(),
                primary: true,
                ..Action::default()
            },
            Action {
                id: "clear".into(),
                label: "Clear".into(),
                effect: "clear_goal".into(),
                ..Action::default()
            },
        ];
        return Some(notification);
    }
    settled(previous)
}

fn failed_notification(
    mut notification: Notification,
    session: &Value,
    ended: &Value,
) -> Notification {
    notification.kind = "failed".into();
    notification.level = "important".into();
    notification.title = "Turn failed".into();
    let reason = line(text(ended, "error"), 200);
    notification.detail = format!("{}: {reason}", title(session));
    notification.actions = vec![Action {
        id: "retry".into(),
        label: "Retry".into(),
        effect: "retry".into(),
        primary: true,
        text: format!(
            "The last turn failed: {}. Check what it left done, then try again.",
            if reason.is_empty() {
                "no error was recorded"
            } else {
                &reason
            }
        ),
        ..Action::default()
    }];
    notification
}

fn finished_notification(
    mut notification: Notification,
    session: &Value,
    turn: &str,
    verdict: Option<&Value>,
    previous: Option<&Notification>,
    seen: &mut Option<String>,
) -> Option<Notification> {
    let verdict = verdict.filter(|verdict| !turn.is_empty() && text(verdict, "turn") == turn);
    if let Some(verdict) = verdict.filter(|verdict| text(verdict, "verdict") != "verified") {
        notification.kind = "jev".into();
        notification.level = "important".into();
        notification.title = if text(verdict, "verdict") == "uncertain" {
            "Jev: uncertain"
        } else {
            "Jev: not done"
        }
        .into();
        notification.detail = format!("{}: {}", title(session), text(verdict, "reason"));
        notification.state = format!("jev:{turn}");
        notification.jev = Some(verdict.clone());
        notification.actions = vec![
            Action {
                id: "continue".into(),
                label: "Continue".into(),
                effect: "steer".into(),
                primary: true,
                text: format!(
                    "Jev reviewed the last turn: {}. Check the evidence and continue the unfinished work.",
                    text(verdict, "reason")
                ),
                ..Action::default()
            },
            Action {
                id: "dismiss".into(),
                label: "Dismiss".into(),
                effect: "dismiss".into(),
                ..Action::default()
            },
        ];
        return Some(notification);
    }
    let shown = previous.is_some_and(|previous| previous.state == notification.state);
    if !shown && session.get("watchers").and_then(Value::as_u64).unwrap_or(0) > 0 {
        *seen = Some(notification.state);
        return None;
    }
    notification.kind = "finished".into();
    notification.level = "normal".into();
    notification.title = "Finished".into();
    notification.jev = verdict.cloned();
    if verdict.is_some() {
        notification.detail.push_str(": Jev verified the work");
    }
    Some(notification)
}

/// A test hook between durable replacement and publication: a writer
/// thread that installs a gate waits there until the test releases it,
/// and a release of `false` fails the write as a failed sync would.
#[cfg(test)]
mod gate {
    use std::{cell::RefCell, sync::mpsc};
    type Gate = (mpsc::SyncSender<()>, mpsc::Receiver<bool>);
    thread_local!(static GATE: RefCell<Option<Gate>> = const { RefCell::new(None) });
    pub fn install(gate: Gate) {
        GATE.with(|cell| *cell.borrow_mut() = Some(gate));
    }
    pub fn pause() -> crate::Result<()> {
        let Some((entered, release)) = GATE.with(|cell| cell.borrow_mut().take()) else {
            return Ok(());
        };
        entered.send(()).unwrap();
        if release.recv().unwrap() {
            Ok(())
        } else {
            Err(std::io::Error::other("injected sync failure after rename").into())
        }
    }
}
#[cfg(test)]
mod subscription_tests {
    use super::*;
    use std::{os::unix::fs::PermissionsExt as _, sync::mpsc, thread, time::Duration};
    fn private() -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        directory
    }
    fn note(state: &str) -> Notification {
        Notification {
            kind: "session".into(),
            title: "episode".into(),
            state: state.into(),
            ..Notification::default()
        }
    }
    fn states(subscription: &Subscription) -> Vec<(u64, String)> {
        let frames = subscription.receiver.try_iter();
        frames
            .map(|frame| (frame.version, frame.notification.unwrap().state))
            .collect()
    }
    /// Runs `write` on a thread that waits between its durable replacement
    /// and publication; answers once it waits, with what releases it.
    fn gated<T: Send + 'static>(
        write: impl FnOnce() -> T + Send + 'static,
    ) -> (mpsc::SyncSender<bool>, thread::JoinHandle<T>) {
        let (enter, entered) = mpsc::sync_channel(0);
        let (release, allow) = mpsc::sync_channel(0);
        let writer = thread::spawn(move || {
            gate::install((enter, allow));
            write()
        });
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
        (release, writer)
    }
    /// Runs `work` on a thread, answering its result if it ends in time.
    fn within<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        let (done, result) = mpsc::channel();
        thread::spawn(move || done.send(work()));
        result.recv_timeout(Duration::from_secs(5)).ok()
    }
    #[test]
    fn reads_proceed_while_a_private_write_waits_on_disk() {
        let directory = private();
        let path = directory.path().join("notifications.json");
        let center = Arc::new(Center::open(&path).unwrap());
        center.set("episode", Some(note("old"))).unwrap();
        let subscription = center.subscribe().unwrap();
        let c = center.clone();
        let (release, first) = gated(move || c.pend("a", Acted::default()));
        // the key is durable before it is published.
        assert!(Center::open(&path).unwrap().acted("a").unwrap().is_some());
        let c = center.clone();
        let second = thread::spawn(move || c.pend("b", Acted::default()));
        let c = center.clone();
        let read = within(move || {
            let late = c.subscribe().unwrap();
            drop(c.subscribe().unwrap());
            let version = (c.version().unwrap(), c.list().unwrap().version);
            (version, late.snapshot.version, c.acted("a").unwrap())
        });
        assert_eq!(read, Some(((1, 1), 1, None)), "a read waited on disk");
        assert!(center.writer.try_lock().is_err(), "writers are serialized");
        release.send(true).unwrap();
        first.join().unwrap().unwrap();
        second.join().unwrap().unwrap();
        // private writes move no public version and send no frame.
        assert_eq!(center.version().unwrap(), 1);
        assert_eq!(states(&subscription), Vec::<(u64, String)>::new());
        let reopened = Center::open(&path).unwrap();
        assert!(reopened.acted("a").unwrap().is_some());
        assert!(reopened.acted("b").unwrap().is_some());
    }
    #[test]
    fn a_write_publishes_in_order_only_once_durable() {
        let directory = private();
        let path = directory.path().join("notifications.json");
        let center = Arc::new(Center::open(&path).unwrap());
        center.set("episode", Some(note("old"))).unwrap();
        let early = center.subscribe().unwrap();
        let c = center.clone();
        let (release, first) = gated(move || c.set("episode", Some(note("one"))));
        let c = center.clone();
        let late = within(move || c.subscribe().unwrap()).expect("subscribe waited on disk");
        assert_eq!(late.snapshot.version, 1);
        assert_eq!(late.snapshot.notifications[0].state, "old");
        let c = center.clone();
        let second = thread::spawn(move || c.set("episode", Some(note("two"))));
        release.send(true).unwrap();
        first.join().unwrap().unwrap();
        second.join().unwrap().unwrap();
        let published = vec![(2, "one".to_owned()), (3, "two".to_owned())];
        assert_eq!(states(&early), published);
        assert_eq!(states(&late), published);
        let after = center.subscribe().unwrap();
        assert_eq!(after.snapshot.version, 3);
        assert_eq!(states(&after), Vec::<(u64, String)>::new());
        // a sync failure after the rename publishes nothing, though the
        // file moved on; a retry publishes the next version once.
        let c = center.clone();
        let (release, failed) = gated(move || c.set("episode", Some(note("failed"))));
        release.send(false).unwrap();
        assert!(failed.join().unwrap().is_err());
        let reopened = Center::open(&path).unwrap();
        assert_eq!(reopened.get("episode").unwrap().unwrap().state, "failed");
        assert_eq!(center.version().unwrap(), 3);
        assert_eq!(center.get("episode").unwrap().unwrap().state, "two");
        center.set("episode", Some(note("retry"))).unwrap();
        assert_eq!(states(&early), vec![(4, "retry".to_owned())]);
        assert_eq!(states(&after), vec![(4, "retry".to_owned())]);
    }
    /// A store left with an unread row older than the 14 days kept and
    /// an unread fresh one.
    fn aged(directory: &tempfile::TempDir) -> Center {
        let path = directory.path().join("notifications.json");
        let now = Utc::now().fixed_offset();
        let row = |id: &str, updated| Notification {
            id: id.into(),
            created: Some(updated),
            updated: Some(updated),
            version: 1,
            ..note("old")
        };
        let rows = [
            row("aged", now - chrono::Duration::days(15)),
            row("fresh", now),
        ];
        let file = json!({"version": 1, "notifications": rows});
        std::fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        Center::open(&path).unwrap()
    }
    /// Applies the frames `subscription` holds to `seen`, as a client does,
    /// and checks it then matches a fresh snapshot.
    fn follow(center: &Center, subscription: &Subscription, seen: &mut List) {
        for frame in subscription.receiver.try_iter() {
            // versions increase, but a skipped upsert leaves a gap.
            assert!(frame.version > seen.version);
            seen.version = frame.version;
            let id = frame.notification.as_ref().map_or(&frame.id, |n| &n.id);
            seen.notifications
                .retain(|notification| notification.id != *id);
            seen.notifications.extend(frame.notification);
        }
        let rows = |list: &List| {
            let mut rows = list.notifications.clone();
            rows.sort_by(|a, b| a.id.cmp(&b.id));
            (list.version, rows)
        };
        assert_eq!(rows(seen), rows(&center.subscribe().unwrap().snapshot));
    }
    #[test]
    fn a_row_the_same_write_prunes_gets_only_its_removal() {
        let directory = private();
        let center = aged(&directory);
        let watched = center.subscribe().unwrap();
        let subscription = center.subscribe().unwrap();
        let mut seen = subscription.snapshot.clone();
        center.mark_read(&[], true).unwrap();
        let frames: Vec<_> = (watched.receiver.try_iter())
            .map(|frame| (frame.kind, frame.version, frame.id))
            .collect();
        // aged took version 2 and lost its upsert to its removal.
        let upsert = ("upsert".to_owned(), 3, String::new());
        assert_eq!(
            frames,
            [upsert, ("remove".to_owned(), 4, "aged".to_owned())]
        );
        follow(&center, &subscription, &mut seen);
    }
    #[test]
    fn subscribers_follow_rows_pruned_by_age_or_past_the_cap() {
        let directory = private();
        let center = aged(&directory);
        let subscription = center.subscribe().unwrap();
        let slow = center.subscribe().unwrap();
        let mut seen = subscription.snapshot.clone();
        // a private write still drops the aged row in view.
        center.pend("k", Acted::default()).unwrap();
        for n in 0..=200 {
            center.set(&format!("n{n:03}"), Some(note("new"))).unwrap();
        }
        follow(&center, &subscription, &mut seen);
        center.mark_read(&[], true).unwrap();
        follow(&center, &subscription, &mut seen);
        assert_eq!(seen.notifications.len(), 200);
        // a subscriber that fell behind is dropped, then starts over.
        assert_eq!(slow.receiver.try_iter().count(), 256);
        assert!(slow.receiver.is_disconnected());
        let again = center.subscribe().unwrap();
        assert_eq!(again.snapshot.notifications.len(), 200);
        assert!(again.snapshot.notifications.iter().all(|n| n.read));
    }
    #[test]
    fn a_corrupt_file_is_kept_aside_and_the_center_starts_empty() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("notifications.json");
        std::fs::write(&path, "{not json").unwrap();
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))
            .unwrap();
        Center::open(&path).unwrap();
        let kept: Vec<_> = std::fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            kept.iter()
                .any(|name| name.starts_with("notifications.json.corrupt-")),
            "{kept:?}"
        );
        assert!(!path.exists());
    }
    #[test]
    fn past_the_cap_the_oldest_actions_go_whatever_their_keys() {
        let directory = private();
        let center = Center::open(directory.path().join("notifications.json")).unwrap();
        // keys fall as they are added, so the newest have the smallest keys.
        let keys: Vec<_> = (0..ACTED + 8).rev().map(|n| format!("{n:032}")).collect();
        for key in &keys {
            center.pend(key, Acted::default()).unwrap();
        }
        let kept = &center.lock().unwrap().file.acted;
        assert_eq!(kept.len(), ACTED);
        assert!(keys[..8].iter().all(|key| !kept.contains_key(key)));
        assert!(keys[8..].iter().all(|key| kept.contains_key(key)));
    }
    #[test]
    fn settling_leaves_a_later_state_alone_and_keys_name_one_action() {
        let directory = private();
        let center = Center::open(directory.path().join("notifications.json")).unwrap();
        let state = |state: &str| Notification {
            id: "session/s".into(),
            kind: "session".into(),
            state: state.into(),
            actions: vec![Action {
                id: "retry".into(),
                effect: "retry".into(),
                ..Action::default()
            }],
            ..Notification::default()
        };
        center.set("session/s", Some(state("later"))).unwrap();
        let acted = Acted {
            id: "session/s".into(),
            state: "earlier".into(),
            action: state("earlier").actions[0].clone(),
            ..Acted::default()
        };
        let done = Settle::Done("Retried".into());
        center
            .settle("session/s", "k", acted.clone(), &done)
            .unwrap();
        let later = center.get("session/s").unwrap().unwrap();
        assert!(later.done.is_empty() && !later.read && later.actions.len() == 1);
        assert!(center.acted("k").unwrap().unwrap().done);
        // the same key again finds it done; for another action, a conflict.
        center
            .settle("session/s", "k", acted.clone(), &done)
            .unwrap();
        let other = Acted {
            state: "later".into(),
            ..acted
        };
        let error = center.settle("session/s", "k", other, &done).unwrap_err();
        assert!(matches!(error, Error::Conflict(_)), "{error}");
    }
    #[test]
    fn idle_disconnects_release_channels_without_waiting_for_a_change() {
        let directory = tempfile::tempdir().unwrap();
        let center = Center::open(directory.path().join("notifications.json")).unwrap();
        for _ in 0..512 {
            let subscription = center.subscribe().unwrap();
            assert_eq!(center.lock().unwrap().subscribers.len(), 1);
            drop(subscription);
            assert_eq!(center.lock().unwrap().subscribers.len(), 0);
        }
    }
    #[test]
    fn notifications_pruned_past_the_cap_are_not_raised_again() {
        let directory = private();
        let path = directory.path().join("notifications.json");
        let session = |n: usize, turn: &str| json!({"id":format!("s{n:04}"),"status":"idle","ended":{"turn":turn,"status":"done"}});
        let refresh = |center: &Center| {
            for n in 0..250 {
                center.refresh_session(&session(n, "t1"), None).unwrap();
            }
        };
        let center = Center::open(&path).unwrap();
        refresh(&center);
        assert_eq!(center.list().unwrap().notifications.len(), 200);
        center.mark_read(&[], true).unwrap();
        let version = center.version().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        refresh(&center);
        assert_eq!(center.version().unwrap(), version);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        drop(center);
        let center = Center::open(&path).unwrap();
        refresh(&center);
        assert_eq!(center.version().unwrap(), version);
        let listed = center.list().unwrap().notifications;
        assert!(listed.iter().all(|notification| notification.read));
        // a new outcome of a pruned session still notifies.
        let pruned = (0..250)
            .find(|n| {
                !listed
                    .iter()
                    .any(|l| l.target.session == format!("s{n:04}"))
            })
            .unwrap();
        center
            .refresh_session(&session(pruned, "t2"), None)
            .unwrap();
        let raised = center
            .get(&format!("session/s{pruned:04}"))
            .unwrap()
            .unwrap();
        assert_eq!(raised.state, "ended:t2");
        assert!(!raised.read);
    }
    #[test]
    fn a_turn_watched_to_its_end_is_not_raised_after_the_watcher_leaves() {
        let directory = private();
        let path = directory.path().join("notifications.json");
        let session = |turn: &str, watchers: u64| json!({"id":"s","status":"idle","watchers":watchers,"ended":{"turn":turn,"status":"done"}});
        let center = Center::open(&path).unwrap();
        // an older outcome the watcher's arrival superseded.
        center.refresh_session(&session("t0", 0), None).unwrap();
        center.refresh_session(&session("t1", 1), None).unwrap();
        center.refresh_session(&session("t1", 0), None).unwrap();
        assert!(center.get("session/s").unwrap().is_none());
        // a restart refreshes every session again.
        drop(center);
        let center = Center::open(&path).unwrap();
        center.refresh_session(&session("t1", 0), None).unwrap();
        assert!(center.get("session/s").unwrap().is_none());
        // the next turn, ending unwatched, still notifies.
        center.refresh_session(&session("t2", 0), None).unwrap();
        let raised = center.get("session/s").unwrap().unwrap();
        assert_eq!(raised.state, "ended:t2");
        assert!(!raised.read);
    }
    #[test]
    fn forgetting_a_slot_drops_its_delivery_marker() {
        let directory = private();
        let center = Center::open(directory.path().join("notifications.json")).unwrap();
        let session = json!({"id":"gone","status":"idle","ended":{"turn":"t1","status":"done"}});
        center.refresh_session(&session, None).unwrap();
        center.dismiss("session/gone").unwrap();
        center.refresh_session(&session, None).unwrap();
        assert!(center.get("session/gone").unwrap().is_none());
        center.forget("session/gone").unwrap();
        assert!(center.lock().unwrap().file.dismissed.is_empty());
        center.refresh_session(&session, None).unwrap();
        assert!(center.get("session/gone").unwrap().is_some());
    }
    #[test]
    fn subscription_does_not_keep_its_owner_alive() {
        let directory = tempfile::tempdir().unwrap();
        let center = Center::open(directory.path().join("notifications.json")).unwrap();
        let subscription = center.subscribe().unwrap();
        drop(center);
        assert!(subscription.receiver.recv().is_err());
        drop(subscription);
    }
}
