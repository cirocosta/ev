use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use axum::response::Response;
use ev_protocol::{Answer, Decision, Input, authority::text};
use ev_store::notify::{Acted, Settle};
use serde::Deserialize;
use serde_json::Value;

use crate::routes::{Call, Pending, Reply, done};
use crate::{App, error::ServerError};

pub(crate) struct Queue {
    dirty: Mutex<BTreeSet<String>>,
    sender: mpsc::SyncSender<()>,
    receiver: Mutex<Option<mpsc::Receiver<()>>>,
}
impl Queue {
    pub fn new() -> Self {
        let (sender, receiver) = mpsc::sync_channel(1);
        Self {
            dirty: Mutex::new(BTreeSet::new()),
            sender,
            receiver: Mutex::new(Some(receiver)),
        }
    }
    pub fn changed(&self, id: &str) {
        if let Ok(mut dirty) = self.dirty.lock() {
            dirty.insert(id.into());
        }
        self.wake();
    }
    pub fn wake(&self) {
        let _ = self.sender.try_send(());
    }
    fn take(&self) -> Vec<String> {
        let dirty = self
            .dirty
            .lock()
            .map(|mut dirty| std::mem::take(&mut *dirty))
            .unwrap_or_default();
        dirty.into_iter().collect()
    }
}
/// Whether a session change of `kind`, a record kind or a change the
/// session names, can change its notifications. They follow the session's
/// summary: status, approval, question, goal, last turn ending, and title.
/// The record kinds a turn appends most, its messages, prompts, and tool
/// evidence, change none of these, so they wake no refresh.
pub(crate) fn affects(kind: &str) -> bool {
    !matches!(
        kind,
        "message"
            | "prompt"
            | "compact.attempt"
            | "codemode.call"
            | "codemode.result"
            | "file.edit"
            | "delegation"
            | "diagram.repair"
            | "memory"
            | "mail"
            | "mail.sent"
    )
}
pub(crate) fn start(app: App) -> tokio::task::JoinHandle<()> {
    tokio::task::spawn_blocking(move || {
        let Some(receiver) = app
            .notice_queue
            .receiver
            .lock()
            .ok()
            .and_then(|mut receiver| receiver.take())
        else {
            return;
        };
        let mut children = refresh_all(&app);
        let mut tick = Tick::default();
        loop {
            let dirty = app.notice_queue.take();
            let enabled = !dirty.is_empty() && decisions(&app);
            for id in dirty {
                match app.sessions.describe(&id) {
                    Ok(info) => {
                        children.remember(&info);
                        if let Err(error) = refresh(&app, &info, enabled) {
                            eprintln!("ev: notifications: {error}");
                        }
                        if let Err(error) = subagents(&app, &info, &children.of(&id)) {
                            eprintln!("ev: notifications: {error}");
                        }
                    }
                    Err(error) if error.code == ev_session::ErrorCode::NotFound => {
                        children.forget(&id);
                        let _ = app.notifications.forget(&format!("session/{id}"));
                        // what its children finished is of no session now.
                        let _ = app.notifications.forget(&format!("subagents/{id}"));
                    }
                    Err(error) => eprintln!("ev: notifications: {error}"),
                }
            }
            let _ = tick.proposals(&app);
            if *app.shutdown.borrow() {
                return;
            }
            match receiver.recv_timeout(Duration::from_secs(1)) {
                Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    })
}
/// Refresh the notifications of every session, as at startup, and the
/// index of their children.
pub(crate) fn refresh_all(app: &App) -> Children {
    let mut children = Children::default();
    if let Ok(sessions) = app.sessions.list_shared() {
        for info in &sessions {
            children.remember(info);
        }
        // one listing of the results, rather than an open per session:
        // most sessions have none.
        let _ = app
            .results
            .prime("jev", sessions.iter().map(|info| text(info, "id")));
        let enabled = decisions(app);
        for info in sessions {
            let _ = refresh(app, &info, enabled);
        }
    }
    children
}
/// Whether decisions are enabled; read once per batch of refreshes.
pub(crate) fn decisions(app: &App) -> bool {
    app.providers.decisions_enabled()
}
fn refresh(app: &App, info: &Value, enabled: bool) -> Result<(), ServerError> {
    let id = info.get("id").and_then(Value::as_str).unwrap_or_default();
    let result = app.results.get("jev", id).ok().flatten();
    let verdict = crate::listing::verdict(
        info,
        result.as_ref(),
        enabled,
        chrono::Utc::now().fixed_offset(),
    );
    app.notifications.refresh_session(
        info,
        verdict.as_ref().filter(|verdict| {
            matches!(
                verdict["verdict"].as_str(),
                Some("verified" | "not_done" | "uncertain")
            )
        }),
    )?;
    subagent(app, info)
}
/// The memory proposals and notification versions the last proposals
/// refresh read: the refresh depends on nothing else, so it is skipped
/// until one of them moves.
#[derive(Default)]
pub(crate) struct Tick {
    seen: Option<(u64, u64)>,
}
impl Tick {
    pub(crate) fn proposals(&mut self, app: &App) -> Result<(), ServerError> {
        // read before the refresh: a change after it runs it again.
        let seen = (
            app.memory.proposals_version()?,
            app.notifications.version()?,
        );
        if self.seen == Some(seen) {
            return Ok(());
        }
        proposals(app)?;
        self.seen = Some(seen);
        Ok(())
    }
}
fn proposals(app: &App) -> Result<(), ServerError> {
    let proposals = crate::stores::open_proposals(app)?;
    let newest = proposals.last();
    app.notifications.proposals(
        proposals.len(),
        newest.map_or("", |p| p.id.as_str()),
        newest.map_or("", |p| p.text.as_str()),
        ev_store::notify::Target::default(),
    )?;
    Ok(())
}
pub(crate) fn events(call: Call) -> Pending {
    Box::pin(follow(call.app))
}
async fn follow(app: App) -> Result<Response, ServerError> {
    let center = app.notifications.clone();
    let subscription = tokio::task::spawn_blocking(move || center.subscribe()).await??;
    Ok(crate::stream::values(
        &app,
        crate::stream::Source::Notifications(subscription),
    ))
}
pub(crate) fn read(call: &Call) -> Reply {
    let request: Read = call.json()?;
    call.app
        .notifications
        .mark_read(&request.ids, request.all)?;
    Ok(done())
}
/// Runs a notification's action: its own effects, or a command on the
/// session it is about. The client's `key` makes a retry after a lost
/// answer succeed without running the action twice: the key and its
/// action are kept before the command runs, so a retry finishes it.
pub(crate) fn act(call: &Call) -> Reply {
    let app = &call.app;
    let request: Act = call.json()?;
    if !ev_session::valid_id(&request.key) {
        return Err(ServerError::invalid(
            "an action key is 32 lowercase hex characters",
        ));
    }
    let id = call.param(0);
    let named = |acted: &Acted| {
        acted.id == id && acted.state == request.state && acted.action.id == request.action
    };
    let reused =
        || ServerError::conflict("the action key was used for another action; use a new key");
    if let Some(kept) = app.notifications.acted(&request.key)? {
        if !named(&kept) {
            return Err(reused());
        }
        if !kept.done {
            finish(call, &request, kept)?;
        }
        return Ok(done());
    }
    let notification = app
        .notifications
        .get(id)?
        .ok_or_else(|| ServerError::not_found("no such notification"))?;
    // a slot's next state may offer the same action for something else.
    if notification.state != request.state {
        return Err(ServerError::conflict(
            "the notification changed; act on its current state",
        ));
    }
    let action = notification
        .actions
        .into_iter()
        .find(|a| a.id == request.action)
        .ok_or_else(|| ServerError::invalid("the notification offers no such action"))?;
    let acted = Acted {
        id: id.to_owned(),
        state: request.state.clone(),
        action,
        session: notification.target.session,
        ..Acted::default()
    };
    let settle = match acted.action.effect.as_str() {
        "dismiss" => Some(Settle::Dismissed),
        "open" => Some(Settle::Read),
        _ => None,
    };
    if let Some(settle) = settle {
        app.notifications.settle(id, &request.key, acted, &settle)?;
        return Ok(done());
    }
    let kept = app.notifications.pend(&request.key, acted)?;
    if !named(&kept) {
        return Err(reused());
    }
    if !kept.done {
        finish(call, &request, kept)?;
    }
    Ok(done())
}
/// Runs a kept action's command on its session, then records it done.
/// Each command is safe to run again: decisions and answers by their
/// journal records, inputs by the key as their id, and goal actions by an
/// exact receipt in the session journal.
fn finish(call: &Call, request: &Act, acted: Acted) -> Result<(), ServerError> {
    let session = call.app.sessions.get(&acted.session)?;
    let client = &call.client;
    let action = &acted.action;
    if request.claim && !matches!(action.effect.as_str(), "resume_goal" | "clear_goal") {
        session.claim(client)?;
    }
    match action.effect.as_str() {
        "approve" | "deny" => session.decide(
            client,
            Decision {
                approval: action.approval.clone(),
                approved: action.effect == "approve",
                ..Decision::default()
            },
        )?,
        "answer" => session.answer(
            client,
            Answer {
                question: action.question.clone(),
                answers: vec![ev_protocol::Reply {
                    options: vec![action.option],
                    ..ev_protocol::Reply::default()
                }],
                ..Answer::default()
            },
        )?,
        "steer" | "retry" => session.submit(
            client,
            Input {
                id: request.key.clone(),
                text: action.text.clone(),
                mode: "queue".into(),
                from: ev_protocol::INPUT_FROM_NOTIFICATION.into(),
                ..Input::default()
            },
        )?,
        "resume_goal" | "clear_goal" => session.goal_notification(
            client,
            request.claim,
            &acted.state,
            &action.id,
            &request.key,
        )?,
        _ => {
            return Err(ServerError::invalid(
                "the action has an effect this server does not run",
            ));
        }
    }
    let settled = Settle::Done(action.done());
    let id = acted.id.clone();
    call.app
        .notifications
        .settle(&id, &request.key, acted, &settled)?;
    Ok(())
}
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Read {
    ids: Vec<String>,
    all: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Act {
    state: String,
    action: String,
    key: String,
    #[serde(default)]
    claim: bool,
}

#[derive(Default)]
pub(crate) struct Children {
    parents: BTreeMap<String, String>,
    children: BTreeMap<String, BTreeSet<String>>,
}
impl Children {
    fn remember(&mut self, info: &Value) {
        let id = text(info, "id");
        let parent = text(&info["parent"], "session");
        if self.parents.get(id).is_some_and(|old| old != parent) {
            self.forget(id);
        }
        if !id.is_empty() && !parent.is_empty() {
            self.parents.insert(id.into(), parent.into());
            self.children
                .entry(parent.into())
                .or_default()
                .insert(id.into());
        }
    }
    fn forget(&mut self, id: &str) {
        if let Some(parent) = self.parents.remove(id)
            && let Some(children) = self.children.get_mut(&parent)
        {
            children.remove(id);
            if children.is_empty() {
                self.children.remove(&parent);
            }
        }
    }
    fn of(&self, id: &str) -> Vec<String> {
        self.children
            .get(id)
            .map_or_else(Vec::new, |children| children.iter().cloned().collect())
    }
}
/// Notes which of `parent`'s children finished, when the parent changed.
/// Nothing is raised while the parent works, so its children are read
/// only once it is idle or closed, and then they share one read of what
/// was raised before and one write: a parent of thousands otherwise paid
/// for each child squared on every event, and a write per child.
fn subagents(app: &App, parent: &Value, children: &[String]) -> Result<(), ServerError> {
    if children.is_empty() || !matches!(text(parent, "status"), "idle" | "closed") {
        return Ok(());
    }
    let slot = format!("subagents/{}", text(parent, "id"));
    let mut raised = app.notifications.projection_previous(&slot)?;
    let mut changed = false;
    for child in children {
        if let Ok(info) = app.sessions.listed(child)
            && let Some(next) = child_notification(&info, Some(parent), raised.as_ref())
        {
            raised = Some(next);
            changed = true;
        }
    }
    if changed {
        app.notifications.set(&slot, raised)?;
    }
    Ok(())
}
fn subagent(app: &App, info: &Value) -> Result<(), ServerError> {
    let parent = text(&info["parent"], "session");
    if parent.is_empty() {
        return Ok(());
    }
    let parent = match app.sessions.describe(parent) {
        Ok(parent) => Some(parent),
        // a deleted parent's notification was forgotten with it: a child
        // that outlives it must not raise it again.
        Err(error) if error.code == ev_session::ErrorCode::NotFound => return Ok(()),
        Err(_) => None,
    };
    let slot = format!("subagents/{}", text(&info["parent"], "session"));
    let previous = app.notifications.projection_previous(&slot)?;
    if let Some(next) = child_notification(info, parent.as_ref(), previous.as_ref()) {
        app.notifications.set(&slot, Some(next))?;
    }
    Ok(())
}
fn child_notification(
    info: &Value,
    parent: Option<&Value>,
    previous: Option<&ev_store::notify::Notification>,
) -> Option<ev_store::notify::Notification> {
    use ev_store::notify::{Notification, Target};
    if parent.is_some_and(|parent| !matches!(text(parent, "status"), "idle" | "closed"))
        || text(info, "status") != "idle"
        || info["watchers"].as_u64().unwrap_or(0) > 0
    {
        return None;
    }
    let ended = &info["ended"];
    if !ended.is_object() || text(ended, "status") == "interrupted" {
        return None;
    }
    let turn = text(ended, "turn");
    let boundary = if turn.is_empty() {
        text(ended, "time")
    } else {
        turn
    };
    let member = format!("{}@ended:{boundary}", text(info, "id"));
    if previous.is_some_and(|previous| previous.members.contains(&member)) {
        return None;
    }
    let mut members = previous.map_or_else(Vec::new, |previous| previous.members.clone());
    let prefix = format!("{}@ended:", text(info, "id"));
    members.retain(|member| !member.starts_with(&prefix));
    members.push(member.clone());
    let count = previous
        .filter(|previous| !previous.read)
        .map_or(1, |previous| previous.count.saturating_add(1));
    let title = if count > 1 {
        format!("{count} subagents finished")
    } else if text(ended, "status") == "error" {
        "Subagent failed".into()
    } else {
        "Subagent finished".into()
    };
    let detail = [
        text(&info["label"], "title"),
        text(info, "title"),
        text(info, "id"),
    ]
    .into_iter()
    .find(|value| !value.is_empty())
    .unwrap_or_default()
    .chars()
    .take(80)
    .collect();
    Some(Notification {
        kind: "subagents".into(),
        level: "quiet".into(),
        title,
        detail,
        state: format!("subagents:{member}"),
        members,
        count,
        target: Target {
            session: text(&info["parent"], "session").into(),
            machine: text(&info["parent"], "machine").into(),
            ..Target::default()
        },
        ..Notification::default()
    })
}

pub(crate) struct Presence {
    center: Arc<ev_store::notify::Center>,
    state: Mutex<PresenceState>,
}
#[derive(Default)]
struct PresenceState {
    generation: u64,
    machines: BTreeMap<String, Seen>,
}
#[derive(Default)]
struct Seen {
    online: bool,
    misses: u32,
}
impl Presence {
    pub fn new(center: Arc<ev_store::notify::Center>) -> Self {
        Self {
            center,
            state: Mutex::new(PresenceState::default()),
        }
    }
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn generation(&self) -> u64 {
        self.state.lock().unwrap().generation
    }

    pub fn observe(
        &self,
        generation: u64,
        machines: &[ev_remote::discovery::Server],
    ) -> Result<(), ServerError> {
        use ev_store::notify::{Notification, Target};
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if generation <= state.generation {
            return Ok(());
        }
        state.generation = generation;
        let online = machines
            .iter()
            .filter(|machine| !machine.self_ && !machine.url.is_empty())
            .map(|machine| machine.name.as_str())
            .collect::<BTreeSet<_>>();
        for name in &online {
            let previous = state.machines.entry((*name).into()).or_default();
            if !previous.online
                && previous.misses >= 2
                && self.center.get(&format!("machine/{name}"))?.is_some()
            {
                self.center.set(
                    &format!("machine/{name}"),
                    Some(Notification {
                        kind: "machine".into(),
                        level: "normal".into(),
                        title: format!("{name} is back online"),
                        detail: "Its ev server answers again".into(),
                        state: format!("online:{generation}"),
                        target: Target {
                            machine: (*name).into(),
                            ..Target::default()
                        },
                        ..Notification::default()
                    }),
                )?;
            }
            previous.online = true;
            previous.misses = 0;
        }
        for (name, previous) in &mut state.machines {
            if online.contains(name.as_str()) {
                continue;
            }
            previous.misses = previous.misses.saturating_add(1);
            if previous.online && previous.misses == 2 {
                previous.online = false;
                self.center.set(
                    &format!("machine/{name}"),
                    Some(Notification {
                        kind: "machine".into(),
                        level: "important".into(),
                        title: format!("{name} went offline"),
                        detail: "Its ev server stopped answering; its sessions show as they were"
                            .into(),
                        state: format!("offline:{generation}"),
                        target: Target {
                            machine: name.clone(),
                            ..Target::default()
                        },
                        ..Notification::default()
                    }),
                )?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn queue_take_is_sorted_and_drains_pending_changes() {
        let queue = Queue::new();
        queue.changed("z");
        queue.changed("a");
        queue.changed("z");
        assert_eq!(queue.take(), vec!["a", "z"]);
        assert_eq!(queue.take(), Vec::<String>::new());
        queue.changed("b");
        assert_eq!(queue.take(), vec!["b"]);
    }
    #[test]
    fn only_summary_changes_wake_a_notification_refresh() {
        for kind in [
            "session",
            "input",
            "discard",
            "turn.start",
            "turn.end",
            "approval",
            "decision",
            "question",
            "answer",
            "goal",
            "meta",
            "observation",
            "close",
            "archive",
            "workspace_ready",
            "audit",
            "a.future.kind",
        ] {
            assert!(affects(kind), "{kind}");
        }
        for kind in ["message", "prompt", "codemode.call", "delegation", "mail"] {
            assert!(!affects(kind), "{kind}");
        }
    }
    #[test]
    fn completed_children_are_quiet_counted_once_and_wait_for_parent() {
        let parent = json!({"status":"running"});
        let mut child = json!({"id":"child","status":"idle","parent":{"session":"parent","machine":"xps"},"ended":{"turn":"one","status":"done"}});
        assert!(child_notification(&child, Some(&parent), None).is_none());
        let first = child_notification(&child, Some(&json!({"status":"idle"})), None).unwrap();
        assert_eq!(first.level, "quiet");
        assert_eq!(first.members.len(), 1);
        assert_eq!(first.target.machine, "xps");
        assert!(child_notification(&child, None, Some(&first)).is_none());
        child["id"] = json!("second");
        child["ended"]["status"] = json!("error");
        let second = child_notification(&child, None, Some(&first)).unwrap();
        assert_eq!(second.title, "2 subagents finished");
        let mut read = first;
        read.read = true;
        let next = child_notification(&child, None, Some(&read)).unwrap();
        assert_eq!(next.title, "Subagent failed");
        assert_eq!(next.members.len(), 2);
        assert_eq!(next.count, 1);
        child["watchers"] = json!(1);
        assert!(child_notification(&child, None, None).is_none());
        child["watchers"] = json!(0);
        child["ended"]["status"] = json!("interrupted");
        assert!(child_notification(&child, None, None).is_none());
    }
    #[test]
    fn machine_offline_requires_two_fresh_misses_and_recovery_reuses_slot() {
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(
            root.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .unwrap();
        let center = Arc::new(
            ev_store::notify::Center::open(root.path().join("notifications.json")).unwrap(),
        );
        let presence = Presence::new(center.clone());
        let online = vec![ev_remote::discovery::Server {
            name: "air".into(),
            url: "http://100.1.2.3:7448".into(),
            ..ev_remote::discovery::Server::default()
        }];
        presence.observe(1, &online).unwrap();
        assert_eq!(center.list().unwrap().notifications.len(), 0);
        presence.observe(2, &[]).unwrap();
        presence.observe(2, &[]).unwrap();
        assert_eq!(center.list().unwrap().notifications.len(), 0);
        presence.observe(3, &[]).unwrap();
        let offline = center.get("machine/air").unwrap().unwrap();
        assert_eq!(offline.level, "important");
        center
            .mark_read(std::slice::from_ref(&offline.id), false)
            .unwrap();
        presence.observe(4, &online).unwrap();
        let recovered = center.get("machine/air").unwrap().unwrap();
        assert_eq!(recovered.title, "air is back online");
        assert!(!recovered.read);
        assert_eq!(recovered.created, offline.created);
    }
    #[tokio::test]
    async fn proposal_ticks_follow_proposals_and_dismissals() {
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(
            root.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .unwrap();
        let config = crate::Config::new(
            root.path().join("state"),
            root.path().join("home"),
            root.path().into(),
        );
        let (shutdown, _) = tokio::sync::watch::channel(false);
        let app = crate::make_app(
            config,
            String::new(),
            shutdown,
            crate::identity::synthetic(),
        )
        .unwrap();
        let propose = |fact: &str| {
            app.memory
                .propose(ev_store::memory::Proposal {
                    kind: "forget".into(),
                    fact: fact.into(),
                    text: "a fact to forget".into(),
                    ..Default::default()
                })
                .unwrap()
                .0
        };
        let title = || {
            app.notifications
                .get("memory/proposals")
                .unwrap()
                .map(|n| n.title)
        };
        let mut tick = Tick::default();
        tick.proposals(&app).unwrap();
        assert_eq!(title(), None);
        let first = propose("m0000000001");
        tick.proposals(&app).unwrap();
        assert_eq!(title().as_deref(), Some("1 memory proposal"));
        let version = app.notifications.version().unwrap();
        tick.proposals(&app).unwrap();
        tick.proposals(&app).unwrap();
        assert_eq!(app.notifications.version().unwrap(), version);
        app.notifications.dismiss("memory/proposals").unwrap();
        tick.proposals(&app).unwrap();
        assert_eq!(title(), None);
        propose("m0000000002");
        tick.proposals(&app).unwrap();
        assert_eq!(title().as_deref(), Some("2 memory proposals"));
        app.memory.decide(&first.id, false, "test").unwrap();
        tick.proposals(&app).unwrap();
        assert_eq!(title().as_deref(), Some("1 memory proposal"));
        // a removal the tick did not make is put back, as before.
        app.notifications.set("memory/proposals", None).unwrap();
        tick.proposals(&app).unwrap();
        assert_eq!(title().as_deref(), Some("1 memory proposal"));
    }
    #[test]
    fn child_index_follows_source_links_and_releases_deleted_entries() {
        let mut index = Children::default();
        index.remember(&json!({"id":"c","parent":{"session":"p"}}));
        assert_eq!(index.of("p"), vec!["c"]);
        index.forget("c");
        assert_eq!(index.of("p").len(), 0);
    }
    #[test]
    fn old_read_child_does_not_reappear_after_new_child_and_restart() {
        let child_a = json!({"id":"a","status":"idle","ended":{"turn":"t1","status":"done"},"parent":{"session":"p"}});
        let mut first = child_notification(&child_a, None, None).unwrap();
        first.read = true;
        let mut child_b = child_a.clone();
        child_b["id"] = json!("b");
        let second = child_notification(&child_b, None, Some(&first)).unwrap();
        assert_eq!(second.count, 1);
        assert_eq!(second.title, "Subagent finished");
        let restored = serde_json::from_value(serde_json::to_value(second).unwrap()).unwrap();
        assert!(child_notification(&child_a, None, Some(&restored)).is_none());
        let mut next_turn = child_a;
        next_turn["ended"]["turn"] = json!("t2");
        let next = child_notification(&next_turn, None, Some(&restored)).unwrap();
        assert_eq!(next.count, 2);
        assert_eq!(next.members.len(), 2);
    }
    #[test]
    fn dismissed_child_history_survives_restart_and_only_new_completion_reopens_slot() {
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(
            root.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .unwrap();
        let path = root.path().join("notices.json");
        let center = ev_store::notify::Center::open(&path).unwrap();
        let child = json!({"id":"a","status":"idle","ended":{"turn":"t1","status":"done"},"parent":{"session":"p"}});
        center
            .set("subagents/p", child_notification(&child, None, None))
            .unwrap();
        center.dismiss("subagents/p").unwrap();
        drop(center);
        let center = ev_store::notify::Center::open(&path).unwrap();
        assert!(center.get("subagents/p").unwrap().is_none());
        assert_eq!(center.list().unwrap().notifications.len(), 0);
        let previous = center.projection_previous("subagents/p").unwrap().unwrap();
        assert!(child_notification(&child, None, Some(&previous)).is_none());
        let mut next = child;
        next["id"] = json!("b");
        let notice = child_notification(&next, None, Some(&previous)).unwrap();
        assert_eq!(notice.count, 1);
        center.set("subagents/p", Some(notice)).unwrap();
        assert!(!center.get("subagents/p").unwrap().unwrap().read);
    }
}
