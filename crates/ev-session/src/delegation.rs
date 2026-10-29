//! Durable local child intent and observations; detaching never cancels a child.
use crate::ErrorCode;
use crate::journal::AppendClass;
mod follow;
pub(crate) mod task;
pub(crate) use follow::Followers;
#[cfg(test)]
pub(crate) use follow::{WORKERS as FOLLOW_WORKERS, faults};

use crate::{
    Arc, AtomicBool, BTreeMap, Config, Decision, Duration, HashMap, Inner, Input, Manager, Mutex,
    Ordering, RemoteHandle, Result, Session, SessionError, Value, json, lock, text,
};
use ev_protocol::model::ToolCall;
use sha2::{Digest as _, Sha256};
use std::{sync::Weak, thread, time::Instant};

/// The longest pause between retries of a local child launch that failed
/// for lack of a resource; the retries span under 4 s.
const LAUNCH_RETRY: Duration = Duration::from_secs(2);
/// How often a remote child's progress is asked for.
const REMOTE_OBSERVE_EVERY: Duration = Duration::from_secs(1);
const CLOSED_TREE: &str = "tree root is closed; this task was not admitted; fork this session to start a new independent tree";

pub(crate) struct ManagerLink {
    config: Weak<Config>,
    sessions: Weak<Mutex<HashMap<String, Arc<Session>>>>,
    operations: Weak<crate::operations::Operations>,
    stopped: Weak<AtomicBool>,
    peeks: Weak<Mutex<crate::summaries::Peeks>>,
    listing: Weak<Mutex<crate::Shared>>,
    stamped: Weak<Mutex<crate::Stamped>>,
    compute: Weak<crate::pods::Listing>,
    environments: Weak<Mutex<HashMap<String, BTreeMap<String, String>>>>,
    generation: Weak<std::sync::atomic::AtomicU64>,
    dormancy: Weak<crate::attach::Dormancy>,
    followers: Weak<Followers>,
    passive: Weak<crate::peers::Passive>,
    origins: Weak<crate::origins::Origins>,
}
impl ManagerLink {
    pub(crate) fn upgrade(&self) -> Option<Manager> {
        Some(Manager {
            config: self.config.upgrade()?,
            sessions: self.sessions.upgrade()?,
            operations: self.operations.upgrade()?,
            stopped: self.stopped.upgrade()?,
            peeks: self.peeks.upgrade()?,
            listing: self.listing.upgrade()?,
            stamped: self.stamped.upgrade()?,
            compute: self.compute.upgrade()?,
            environments: self.environments.upgrade()?,
            generation: self.generation.upgrade()?,
            dormancy: self.dormancy.upgrade()?,
            followers: self.followers.upgrade()?,
            passive: self.passive.upgrade()?,
            origins: self.origins.upgrade()?,
        })
    }
}
impl Manager {
    pub(crate) fn downgrade(&self) -> ManagerLink {
        ManagerLink {
            config: Arc::downgrade(&self.config),
            sessions: Arc::downgrade(&self.sessions),
            operations: Arc::downgrade(&self.operations),
            stopped: Arc::downgrade(&self.stopped),
            peeks: Arc::downgrade(&self.peeks),
            listing: Arc::downgrade(&self.listing),
            stamped: Arc::downgrade(&self.stamped),
            compute: Arc::downgrade(&self.compute),
            environments: Arc::downgrade(&self.environments),
            generation: Arc::downgrade(&self.generation),
            dormancy: Arc::downgrade(&self.dormancy),
            followers: Arc::downgrade(&self.followers),
            passive: Arc::downgrade(&self.passive),
            origins: Arc::downgrade(&self.origins),
        }
    }
}
impl Session {
    pub(crate) fn manager(&self) -> Result<Manager> {
        lock(&self.manager)
            .as_ref()
            .and_then(ManagerLink::upgrade)
            .ok_or_else(|| SessionError::unavailable("session manager is shutting down"))
    }
    pub(crate) fn has_delegation_result(owner: &Inner) -> bool {
        owner
            .state
            .view
            .delegations
            .iter()
            .any(|d| d.terminal() && !d.delivered && !d.paused)
    }
    pub(crate) fn deliver_delegations(&self, owner: &mut Inner) -> Result<bool> {
        let messages = Self::delegation_messages(owner);
        let delivered = !messages.is_empty();
        for message in messages {
            self.append(owner, "message", "message", message, AppendClass::Normal)?;
        }
        Ok(delivered)
    }
    /// The messages that deliver finished delegations not yet delivered.
    pub(crate) fn delegation_messages(owner: &Inner) -> Vec<Value> {
        owner
            .state
            .view
            .delegations
            .iter()
            .filter(|d| d.terminal() && !d.delivered && !d.paused)
            .map(|delegation| {
                let machine = if delegation.machine.is_empty() {
                    "this machine"
                } else {
                    &delegation.machine
                };
                let body = format!(
                    "Subagent {} on {machine} ({}):\n{}",
                    delegation.child, delegation.status, delegation.text
                );
                json!({"role":"user","delegation":delegation.child,"text":body})
            })
            .collect()
    }
    #[expect(
        clippy::too_many_lines,
        reason = "durable launch admission and owned-handle operations share one dispatcher"
    )]
    pub(crate) fn subagent(
        self: &Arc<Self>,
        call: &ToolCall,
        cancel: &AtomicBool,
    ) -> ev_tools::ToolResult {
        let result = (|| -> Result<ev_tools::ToolResult> {
            let request = &call.arguments;
            let task = text(request, "task");
            let child = text(request, "session");
            let action = text(request, "action");

            let limit = match request.get("max_active_subagents") {
                None => None,
                Some(value) => Some(
                    value
                        .as_u64()
                        .and_then(|n| u32::try_from(n).ok())
                        .filter(|n| *n > 0)
                        .ok_or_else(|| {
                            SessionError::invalid("max_active_subagents must be a positive integer")
                        })?,
                ),
            };
            if limit.is_some() && (task.is_empty() || !child.is_empty() || !action.is_empty()) {
                return Err(SessionError::invalid(
                    "max_active_subagents requires a new task",
                ));
            }
            if action == "models" {
                if !task.is_empty() || !child.is_empty() {
                    return Err(SessionError::invalid(
                        "models accepts only action and optional machine",
                    ));
                }
                if !text(request, "machine").is_empty() {
                    return self
                        .config
                        .remote_children
                        .as_ref()
                        .ok_or_else(|| {
                            SessionError::unavailable("remote transport is unavailable")
                        })?
                        .models(text(request, "machine"), cancel)
                        .map(|value| ev_tools::ToolResult::text(value.to_string()));
                }
                let factory = &self.config.provider;
                let catalog = ev_provider::config::Store::new(
                    factory.home.clone(),
                    factory.codex_home.clone(),
                    factory.environment.clone(),
                )
                .catalog()
                .map_err(|e| SessionError::unavailable(e.to_string()))?;
                return Ok(ev_tools::ToolResult::text(catalog.to_string()));
            }
            if !task.is_empty() && !child.is_empty() {
                return Err(SessionError::invalid(
                    "task and session are mutually exclusive",
                ));
            }
            if !task.is_empty() {
                if task.trim().is_empty() || task.len() > 32768 || !action.is_empty() {
                    return Err(SessionError::invalid(
                        "new subagent task needs 1 to 32768 bytes and no action",
                    ));
                }
                let source_machine = if text(request, "machine").is_empty() {
                    String::new()
                } else {
                    self.config
                        .machine
                        .as_ref()
                        .map(|machine| machine())
                        .unwrap_or_default()
                };
                if !text(request, "machine").is_empty() && source_machine.trim().is_empty() {
                    return Err(SessionError::unavailable(
                        "this machine has no identity for remote delegation",
                    ));
                }
                let mut owner = lock(&self.inner);
                if owner.closing || owner.stopping || owner.state.closed {
                    return Err(SessionError::closed());
                }
                let child = ev_protocol::child_id(text(&owner.state.session, "id"), &call.id);
                let intent = json!({"action":"start","machine":text(request,"machine"),"source_machine":source_machine,"child":child,"call":call.id,"task":task,"cwd":text(request,"cwd"),"provider":text(request,"provider"),"model":text(request,"model"),"effort":text(request,"effort"),"permissions":owner.state.session["settings"]["permissions"],"status":"starting","tree_budget":true,"max_active_subagents":limit});
                self.append(
                    &mut owner,
                    "delegation",
                    "delegation",
                    intent.clone(),
                    AppendClass::Normal,
                )?;
                drop(owner);
                self.follow_delegation(intent);
                return Ok(delegation_result(
                    &child,
                    "starting",
                    "scheduled; results arrive automatically at a safe turn boundary",
                ));
            }
            if child.is_empty() || !["", "stop"].contains(&action) {
                return Err(SessionError::invalid(
                    "subagent needs a task, an owned session to wait on, or action=stop with session",
                ));
            }
            {
                let owner = lock(&self.inner);
                if !owner
                    .state
                    .view
                    .delegations
                    .iter()
                    .any(|d| d.child == child)
                {
                    return Err(SessionError::invalid("session is not an owned delegation"));
                }
            }
            if action == "stop" {
                let machine = {
                    let owner = lock(&self.inner);
                    owner
                        .state
                        .view
                        .delegations
                        .iter()
                        .find(|d| d.child == child)
                        .map(|d| d.machine.clone())
                        .unwrap_or_default()
                };
                if !machine.is_empty() {
                    self.config
                        .remote_children
                        .as_ref()
                        .ok_or_else(|| SessionError::unavailable("remote transport unavailable"))?
                        .stop(&remote_handle(&machine, child), cancel)?;
                    return Ok(delegation_result(child, "interrupted", "stop requested"));
                }
                let manager = self.manager()?;
                let child_session = manager.get(child)?;
                let info = child_session.info();
                child_session.interrupt("parent", text(&info, "turn"))?;
                return Ok(delegation_result(child, "interrupted", "stop requested"));
            }
            let until = Instant::now() + Duration::from_secs(60);
            loop {
                let owner = lock(&self.inner);
                let state = owner
                    .state
                    .view
                    .delegations
                    .iter()
                    .find(|d| d.child == child)
                    .expect("owned delegation");
                // steering input and peer mail both wait for the next boundary.
                if state.terminal()
                    || cancel.load(Ordering::Acquire)
                    || owner.state.queue().iter().any(|i| i.mode == "steer")
                    || owner.state.pending_mail().next().is_some()
                    || Instant::now() > until
                {
                    return Ok(delegation_result(
                        child,
                        &state.status,
                        "results are delivered automatically at a safe turn boundary",
                    ));
                }
                let remaining = until.saturating_duration_since(Instant::now());
                drop(
                    self.changed
                        .wait_timeout(owner, remaining.min(crate::RECHECK))
                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                );
            }
        })();
        result.unwrap_or_else(ev_tools::ToolResult::failure)
    }
    pub(crate) fn resume_delegations(self: &Arc<Self>) {
        let intents =
            {
                let owner = lock(&self.inner);
                if owner.closing || owner.stopping || owner.state.closed {
                    return;
                }
                owner
                    .journal
                    .mentioning("\"delegation\"")
                    .filter(|e| {
                        text(e, "type") == "delegation"
                            && text(&e["delegation"], "action") == "start"
                            && owner.state.view.delegations.iter().any(|d| {
                                d.child == text(&e["delegation"], "child") && !d.terminal()
                            })
                    })
                    .map(|e| e["delegation"].clone())
                    .collect::<Vec<_>>()
            };
        for intent in intents {
            self.follow_delegation(intent);
        }
    }
    fn follow_delegation(self: &Arc<Self>, intent: Value) {
        if !text(&intent, "machine").is_empty() {
            self.follow_remote(intent);
            return;
        }
        if let Ok(manager) = self.manager() {
            manager.followers.launch(Arc::downgrade(self), intent);
        }
    }
    fn update_delegation(self: &Arc<Self>, id: &str, status: &str, body: &str) {
        let mut owner = lock(&self.inner);
        if owner.stopping
            || owner.state.closed
            || owner.broken.is_some()
            || owner
                .state
                .view
                .delegations
                .iter()
                .any(|d| d.child == id && d.terminal())
        {
            return;
        }
        if self.append(&mut owner,"delegation","delegation",json!({"action":"update","child":id,"status":status,"text":ev_tools::cap_at(body,64<<10)}),AppendClass::Normal).is_err(){return;}
        drop(owner);
        self.start_turn();
    }
    /// Forward the approval `child` waits for in the task's turn, or
    /// withdraw one it no longer waits for.
    pub(crate) fn reconcile_child_approval(
        &self,
        child: &Session,
        id: &str,
        task_turn: Option<&str>,
    ) {
        // read the child under the parent's lock: unlocked, a decision
        // forwarded meanwhile would let a stale approval be raised again.
        let mut owner = lock(&self.inner);
        if owner.forwarding || owner.stopping {
            return;
        }
        let approval = {
            let source = lock(&child.inner);
            source
                .state
                .approval
                .clone()
                .filter(|_| source.state.turn.as_deref() == task_turn)
        };
        self.reconcile_approval_locked(&mut owner, id, approval);
    }
    pub(crate) fn forward_decision(&self, child: &str, decision: Decision) -> Result<()> {
        self.manager()?.get(child)?.decide("parent", decision)
    }
}
pub(crate) fn derive(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))[..32].into()
}
fn delegation_result(child: &str, status: &str, body: &str) -> ev_tools::ToolResult {
    ev_tools::ToolResult {
        text: format!("subagent {child}: {body}; status {status}"),
        facts: serde_json::from_value(json!({"subagent":{"child":child,"status":status}})).ok(),
        ..Default::default()
    }
}
pub(crate) fn subagent_spec() -> ev_protocol::model::ToolSpec {
    ev_protocol::model::ToolSpec {name:"subagent".into(),description:"Schedule a self-contained task in a child session and return its handle promptly. Children start with no context and may delegate. One shared tree budget defaults to 50 active subagents, not a ceiling. A positive integer max_active_subagents on a new task changes it for the whole tree; lowering cancels nothing. Results arrive automatically at safe turn boundaries. Omit task and give session to wait; action=stop stops an owned child; action=models lists provider choices.".into(),parameters:json!({"type":"object","properties":{"action":{"type":"string","enum":["stop","models"]},"task":{"type":"string","maxLength":32768},"session":{"type":"string"},"machine":{"type":"string"},"cwd":{"type":"string"},"provider":{"type":"string"},"model":{"type":"string"},"effort":{"type":"string"},"max_active_subagents":{"type":"integer","minimum":1,"maximum":u32::MAX,"description":"Change the shared tree limit for this new task; default 50, not a ceiling. Lowering cancels nothing."}}})}
}

fn remote_handle(machine: &str, child: &str) -> RemoteHandle {
    RemoteHandle {
        machine: machine.into(),
        session: child.into(),
        client: format!("ev-parent-{child}"),
    }
}
impl Session {
    #[expect(
        clippy::too_many_lines,
        reason = "one worker owns the complete remote launch and reconnect lifetime"
    )]
    fn follow_remote(self: &Arc<Self>, intent: Value) {
        let weak = Arc::downgrade(self);
        let remote = self.config.remote_children.clone();
        let cancel = self.observer_cancel.clone();
        thread::spawn(move || {
            let Some(session) = weak.upgrade() else {
                return;
            };
            let id = text(&intent, "child").to_owned();
            let Some(remote) = remote else {
                session.update_delegation(&id, "error", "remote transport is unavailable");
                return;
            };
            let parent_id = text(&lock(&session.inner).state.session, "id").to_owned();
            let machine = text(&intent, "source_machine");
            if machine.trim().is_empty() {
                session.update_delegation(
                    &id,
                    "error",
                    "this machine has no reachable identity for remote delegation",
                );
                return;
            }
            let description = json!({"id":id,"cwd":text(&intent,"cwd"),"provider":text(&intent,"provider"),"model":text(&intent,"model"),"effort":text(&intent,"effort"),"permissions":intent["permissions"],"parent":{"session":parent_id,"call":intent["call"],"machine":machine}});
            let input = Input {
                id: derive(&format!("{id}/task")),
                text: text(&intent, "task").into(),
                mode: "queue".into(),
                ..Default::default()
            };
            drop(session);
            let mut attempts = 0_u32;
            let handle = loop {
                if cancel.is_set() {
                    return;
                }
                let Some(session) = weak.upgrade() else {
                    return;
                };
                {
                    let owner = lock(&session.inner);
                    if owner.closing || owner.stopping || owner.state.closed {
                        return;
                    }
                }
                let reservation = session.reserve_subagent_intent(
                    ev_protocol::peer::PeerAddress {
                        session: id.clone(),
                        machine: text(&intent, "machine").into(),
                    },
                    text(&intent, "call"),
                    cancel.flag(),
                );
                let reservation = match reservation {
                    Ok(Some(reservation)) => reservation,
                    Ok(None) => {
                        session.update_delegation(&id, "error", CLOSED_TREE);
                        return;
                    }
                    Err(error) => {
                        session.update_delegation(
                            &id,
                            "unreachable",
                            &format!("tree admission unavailable; reconnect and retry: {error}"),
                        );
                        drop(session);
                        if cancel.wait(REMOTE_OBSERVE_EVERY) {
                            return;
                        }
                        continue;
                    }
                };
                if reservation.decision == "refused" {
                    session.update_delegation(&id, "error", "shared tree capacity reached; wait for or stop an owned child, then start a new task or raise max_active_subagents");
                    return;
                }
                drop(session);
                if reservation.decision == "released" {
                    // a released retry may observe existing accepted work, but
                    // must never create a child or submit another input.
                    match remote.coordinate(
                        text(&intent, "machine"),
                        &id,
                        &ev_protocol::coordination::CoordinationRequest::Task {
                            task: input.text.clone(),
                        },
                        Duration::from_secs(3),
                        cancel.flag(),
                    ) {
                        Ok(ev_protocol::coordination::CoordinationResponse::Task(task))
                            if task.accepted =>
                        {
                            break remote_handle(text(&intent, "machine"), &id);
                        }
                        _ => {
                            if let Some(session) = weak.upgrade() {
                                session.update_delegation(&id, "error", "reservation released; existing accepted task unavailable, no launch retried");
                            }
                            return;
                        }
                    }
                }
                match remote.launch(
                    text(&intent, "machine"),
                    description.clone(),
                    input.clone(),
                    cancel.flag(),
                ) {
                    Ok(handle) => break handle,
                    Err(error) => {
                        attempts = attempts.saturating_add(1);
                        if let Some(session) = weak.upgrade() {
                            session.update_delegation(
                                &id,
                                if matches!(
                                    error.code,
                                    ErrorCode::Invalid
                                        | ErrorCode::Conflict
                                        | ErrorCode::Forbidden
                                        | ErrorCode::Closed
                                ) {
                                    "error"
                                } else {
                                    "unreachable"
                                },
                                &error.to_string(),
                            );
                        }
                        if matches!(
                            error.code,
                            ErrorCode::Invalid
                                | ErrorCode::Conflict
                                | ErrorCode::Forbidden
                                | ErrorCode::Closed
                        ) {
                            return;
                        }
                        let backoff = Duration::from_secs(1) * 2_u32.pow(attempts.min(5));
                        if cancel.wait(backoff) {
                            return;
                        }
                    }
                }
            };
            while !cancel.is_set() {
                match remote.observe(&handle, cancel.flag()) {
                    Ok(info) => {
                        let Some(session) = weak.upgrade() else {
                            return;
                        };
                        for activity in info["activities"].as_array().into_iter().flatten() {
                            session.child_activity(&id, &handle.machine, activity.clone());
                        }
                        session.reconcile_approval(
                            &id,
                            info["approval"]
                                .as_object()
                                .map(|_| info["approval"].clone()),
                        );
                        if info["ended"].is_object()
                            && info["turn"].as_str().is_none_or(str::is_empty)
                        {
                            let status = text(&info["ended"], "status");
                            let error = text(&info["ended"], "error");
                            let answer = text(&info, "text");
                            let result = if error.is_empty() {
                                answer.to_owned()
                            } else if answer.is_empty() {
                                error.to_owned()
                            } else {
                                format!("{answer}\n\n{error}")
                            };
                            session.finish_delegated_approval(&id);
                            session.update_delegation(
                                &id,
                                if status.is_empty() { "done" } else { status },
                                &result,
                            );
                            return;
                        }
                        let needs_update = {
                            let owner = lock(&session.inner);
                            owner
                                .state
                                .view
                                .delegations
                                .iter()
                                .any(|d| d.child == id && d.status != "running")
                        };
                        if needs_update {
                            session.update_delegation(&id, "running", "");
                        }
                    }
                    Err(error) => {
                        if let Some(session) = weak.upgrade() {
                            session.update_delegation(&id, "unreachable", &error.to_string());
                        } else {
                            return;
                        }
                    }
                }
                // a close, unload, or shutdown sets the flag and wakes this.
                if cancel.wait(REMOTE_OBSERVE_EVERY) {
                    return;
                }
            }
        });
    }
    fn child_activity(&self, child: &str, machine: &str, mut activity: Value) {
        let mut owner = lock(&self.inner);
        if owner.stopping {
            return;
        }
        activity["child"] = json!(child);
        activity["machine"] = json!(machine);
        self.broadcast(
            &mut owner,
            crate::frame("child.activity", "child_activity", activity),
        );
    }
    fn finish_delegated_approval(&self, id: &str) {
        let mut owner = lock(&self.inner);
        while owner.forwarding && !owner.stopping {
            owner = self
                .changed
                .wait(owner)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        drop(owner);
        self.reconcile_approval(id, None);
    }
    /// Make the parent's approval for child `id` match the child's.
    fn reconcile_approval(&self, id: &str, approval: Option<Value>) {
        let mut owner = lock(&self.inner);
        if owner.forwarding || owner.stopping {
            return;
        }
        self.reconcile_approval_locked(&mut owner, id, approval);
    }
    fn reconcile_approval_locked(&self, owner: &mut Inner, id: &str, approval: Option<Value>) {
        let current = owner
            .state
            .approval
            .clone()
            .filter(|a| text(a, "delegation") == id);
        if current.is_none() && approval.is_none() {
            return;
        }
        if let Some(current) = current
            && approval
                .as_ref()
                .is_none_or(|a| text(a, "id") != text(&current, "id"))
        {
            let _=self.append(owner,"decision","decision",json!({"approval":current["id"],"approved":false,"reason":"the child no longer waits for this approval"}),AppendClass::Normal);
        }
        if owner.state.approval.is_none()
            && let Some(mut approval) = approval
        {
            approval["delegation"] = json!(id);
            let _ = self.append(owner, "approval", "approval", approval, AppendClass::Normal);
        }
    }
}
