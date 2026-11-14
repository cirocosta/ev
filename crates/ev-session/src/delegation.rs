//! Durable local child intent and observations; detaching never cancels a child.
use crate::ErrorCode;
use crate::journal::AppendClass;
use crate::remote_children::parent_client;
mod follow;
pub(crate) mod task;
pub(crate) use follow::Followers;
#[cfg(test)]
pub(crate) use follow::{WORKERS as FOLLOW_WORKERS, faults};

use crate::{
    Arc, AtomicBool, Duration, Inner, Input, Manager, Ordering, RemoteHandle, Result, Session,
    SessionError, Value, json, lock, text,
};
use ev_protocol::model::ToolCall;
use sha2::{Digest as _, Sha256};
use std::{fmt::Write as _, sync::Weak, thread, time::Instant};

/// The longest pause between retries of a local child launch that failed
/// for lack of a resource; the retries span under 4 s.
const LAUNCH_RETRY: Duration = Duration::from_secs(2);
/// How often a remote child's progress is asked for.
const REMOTE_OBSERVE_EVERY: Duration = Duration::from_secs(1);
/// How long a wait holds a turn before it reports that no child finished;
/// the model may wait again.
const WAIT_CAP: Duration = Duration::from_secs(60);
/// How long a stop waits for the child's report before it interrupts. The
/// request reaches the child at its next step, so the grace covers a model
/// call in flight and the short one that writes the report; a child deep
/// in a long command, or one that ignores the request, is not worth
/// holding the parent's turn for longer.
pub(crate) const STOP_GRACE: Duration = Duration::from_secs(30);
/// The first wait before a stop's failed interrupt is tried again; each
/// later one doubles, up to `STOP_RETRY`.
const STOP_FIRST_RETRY: Duration = Duration::from_millis(250);
/// The longest wait between tries of a stop's interrupt, as for a machine
/// out of reach: a few times the second between observations of a remote
/// child, so that a child reached again is stopped within seconds.
const STOP_RETRY: Duration = Duration::from_secs(5);
/// The most of a child's report that its parent stores; a longer one
/// loses its middle.
pub(crate) const REPORT_CAP: usize = 64 << 10;
const NOT_OWNED: &str = "session is not an owned delegation";
const DELIVERY: &str = "results are delivered automatically at a safe turn boundary";
const CLOSED_TREE: &str = "tree root is closed; this task was not admitted; fork this session to start a new independent tree";
/// What a stop sends the child, as steering input. It names no tool, so
/// it holds whatever the child is offered.
pub(crate) const STOP_REQUEST: &str = "Stop request from your parent session: stop now and start nothing new. End this turn with a short report of what is done, what is not, and where the work is.";

impl Session {
    pub(crate) fn manager(&self) -> Result<Manager> {
        lock(&self.manager)
            .as_ref()
            .and_then(Weak::upgrade)
            .map(Manager)
            .ok_or_else(|| SessionError::unavailable("session manager is shutting down"))
    }
    pub(crate) fn has_delegation_result(owner: &Inner) -> bool {
        owner.state.view.delegations.iter().any(undelivered_result)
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
            .filter(|d| undelivered_result(d))
            .map(|d| json!({"role":"user","delegation":d.child,"text":d.result_text()}))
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
            let sessions = match request.get("sessions") {
                None | Some(Value::Null) => &[][..],
                Some(Value::Array(sessions)) if sessions.iter().all(Value::is_string) => sessions,
                Some(_) => {
                    return Err(SessionError::invalid(
                        "sessions must be a list of session ids",
                    ));
                }
            };
            let named = !child.is_empty() || !sessions.is_empty();
            let now = match request.get("now") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(now)) => *now,
                Some(_) => return Err(SessionError::invalid("now must be true or false")),
            };
            if now && action != "stop" {
                return Err(SessionError::invalid("now requires action=stop"));
            }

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
            if limit.is_some() && (task.is_empty() || named || !action.is_empty()) {
                return Err(SessionError::invalid(
                    "max_active_subagents requires a new task",
                ));
            }
            if action == "models" {
                if !task.is_empty() || named {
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
                let catalog = self
                    .config
                    .provider
                    .store()
                    .catalog()
                    .map_err(|e| SessionError::unavailable(e.to_string()))?;
                return Ok(ev_tools::ToolResult::text(catalog.to_string()));
            }
            if !task.is_empty() && named {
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
                if owner.ending() {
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
            // launch settings with no task and no session stay the error
            // they were: only a bare call waits on every owned child.
            let launch = ["machine", "cwd", "provider", "model", "effort"];
            let stop = match action {
                "" if named || launch.iter().all(|key| text(request, key).is_empty()) => false,
                "stop" if !child.is_empty() && sessions.is_empty() => true,
                _ => {
                    return Err(SessionError::invalid(
                        "subagent needs a task, owned sessions to wait on, or action=stop with one session",
                    ));
                }
            };
            if stop {
                return self.stop_child(child, now, cancel, &Instant::now);
            }
            let awaited = awaited(&lock(&self.inner).state.view.delegations, child, sessions)?;
            Ok(self.wait_for_children(&awaited, cancel))
        })();
        result.unwrap_or_else(ev_tools::ToolResult::failure)
    }
    /// Stop the owned `child`. Unless `now`, a child in a turn is first
    /// asked to end it with a report, and the stop holds the turn for
    /// that: until `STOP_GRACE` passes on `clock`, or `cancel` is set.
    /// Then, as with no turn to ask, the child is interrupted.
    pub(crate) fn stop_child(
        self: &Arc<Self>,
        child: &str,
        now: bool,
        cancel: &AtomicBool,
        clock: &dyn Fn() -> Instant,
    ) -> Result<ev_tools::ToolResult> {
        let (place, machine, finished, recorded) = {
            let mut owner = lock(&self.inner);
            let delegations = &owner.state.view.delegations;
            let place = delegations
                .iter()
                .position(|d| d.child == child)
                .ok_or_else(|| SessionError::invalid(NOT_OWNED))?;
            let delegation = &delegations[place];
            let machine = delegation.machine.clone();
            let finished = delegation.terminal();
            // recorded before the request is sent, so that a restart, which
            // ends this wait, does not end the grace: see `resume_stops`.
            // it repeats the status and text, which an older reader keeps.
            let update = json!({"action":"update","child":child,"status":delegation.status,"text":delegation.text,"stop":true});
            let recorded = now
                || finished
                || self
                    .append(
                        &mut owner,
                        "delegation",
                        "delegation",
                        update,
                        AppendClass::Normal,
                    )
                    .is_ok();
            (place, machine, finished, recorded)
        };
        // the turn's flag may be set by now, or while the request is sent,
        // and the transport sends nothing under a set flag: the interrupt
        // goes under the session's, which only a close or unload sets.
        let lasting = self.observer_cancel.flag();
        // a stop it recorded is not given up when the interrupt fails, as
        // for a machine out of reach: it is tried again, as after a restart.
        let asked_for = !now && !finished && recorded;
        let interrupted = |how: &str| match self.interrupt_child(&machine, child, lasting) {
            Ok(()) => Ok(delegation_result(child, "interrupted", how)),
            Err(error) if asked_for => {
                self.enforce_stop(child, retry_at(STOP_FIRST_RETRY));
                Err(SessionError::new(
                    error.code,
                    format!("{}; the server tries the interrupt again", error.message),
                ))
            }
            Err(error) => Err(error),
        };
        if now || !recorded {
            return interrupted("interrupted at once");
        }
        // a finished child has no turn to ask.
        let asked = if finished {
            Ok(false)
        } else {
            self.ask_to_stop(&machine, child, cancel)
        };
        let reported = match asked {
            Ok(true) => self.stopped_status(place, cancel, clock),
            Ok(false) => return interrupted("stop requested"),
            // refused, as by a server that cannot take the request or for
            // a child another client controls.
            Err(_) => None,
        };
        if let Some(status) = reported {
            return Ok(delegation_result(
                child,
                &status,
                &format!("its turn ended after the stop request; {DELIVERY}"),
            ));
        }
        if cancel.load(Ordering::Acquire) {
            return interrupted("interrupted with this turn, before it reported");
        }
        if asked.is_err() {
            return interrupted("interrupted at once");
        }
        interrupted(&format!(
            "sent no report within {} s of the stop request; interrupted",
            STOP_GRACE.as_secs()
        ))
    }
    /// Send `child` the stop request, as steering input for the turn it
    /// runs. False, with nothing sent, when it runs none: the request
    /// would start one.
    fn ask_to_stop(&self, machine: &str, child: &str, cancel: &AtomicBool) -> Result<bool> {
        if !machine.is_empty() {
            return self
                .remote_children()?
                .request_stop(&remote_handle(machine, child), cancel);
        }
        let session = self.manager()?.get(child)?;
        let Some(turn) = lock(&session.inner).state.turn.clone() else {
            return Ok(false);
        };
        match session.submit("parent", stop_request(child, &turn)) {
            Ok(()) => Ok(true),
            // the turn ended meanwhile, and the request with it.
            Err(_) if lock(&session.inner).state.turn.as_deref() != Some(turn.as_str()) => {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }
    /// Interrupt the turn `child` runs, as a stop always did. Its end
    /// withdraws a stop request it did not read.
    fn interrupt_child(&self, machine: &str, child: &str, cancel: &AtomicBool) -> Result<()> {
        if !machine.is_empty() {
            return self
                .remote_children()?
                .stop(&remote_handle(machine, child), cancel);
        }
        let session = self.manager()?.get(child)?;
        let info = session.info();
        session.interrupt("parent", text(&info, "turn"))
    }
    fn remote_children(&self) -> Result<&dyn crate::RemoteChildren> {
        self.config
            .remote_children
            .as_deref()
            .ok_or_else(|| SessionError::unavailable("remote transport unavailable"))
    }
    /// Wait for the child at `place` among the delegations, asked to stop,
    /// to finish: its status then. `None` when `STOP_GRACE` passes on
    /// `clock` first, or `cancel` is set. Each record wakes the wait, and
    /// it reads the state again.
    fn stopped_status(
        &self,
        place: usize,
        cancel: &AtomicBool,
        clock: &dyn Fn() -> Instant,
    ) -> Option<String> {
        let until = clock() + STOP_GRACE;
        let mut owner = lock(&self.inner);
        loop {
            let delegation = owner.state.view.delegations.get(place)?;
            if delegation.terminal() {
                return Some(delegation.status.clone());
            }
            let remaining = until.saturating_duration_since(clock());
            if remaining.is_zero() || cancel.load(Ordering::Acquire) {
                return None;
            }
            owner = self
                .changed
                .wait_timeout(owner, remaining.min(crate::RECHECK))
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }
    /// Hold the turn until a child among `awaited`, places among the
    /// delegations, has a result to deliver, or none of them still runs.
    /// A cancel, steering input, peer mail, and `WAIT_CAP` end the wait
    /// sooner. Each record wakes it, and it reads the state again.
    fn wait_for_children(&self, awaited: &[usize], cancel: &AtomicBool) -> ev_tools::ToolResult {
        let until = Instant::now() + WAIT_CAP;
        loop {
            let owner = lock(&self.inner);
            let delegations = &owner.state.view.delegations;
            let children = || awaited.iter().filter_map(|place| delegations.get(*place));
            let running = children().filter(|d| !d.terminal()).count();
            // steering input and peer mail both wait for the next boundary.
            if running == 0
                || children().any(undelivered_result)
                || cancel.load(Ordering::Acquire)
                || owner.state.queue().iter().any(|i| i.mode == "steer")
                || owner.state.pending_mail().next().is_some()
                || Instant::now() > until
            {
                return wait_result(children(), running);
            }
            let remaining = until.saturating_duration_since(Instant::now());
            drop(
                self.changed
                    .wait_timeout(owner, remaining.min(crate::RECHECK))
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
        }
    }
    pub(crate) fn resume_delegations(self: &Arc<Self>) {
        let intents =
            {
                let owner = lock(&self.inner);
                if owner.ending() {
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
        self.resume_stops();
    }
    /// Hold each unfinished child that was asked to stop to the grace from
    /// its request, as the stop that asked it did until a restart ended
    /// its wait.
    fn resume_stops(self: &Arc<Self>) {
        let grace = chrono::TimeDelta::from_std(STOP_GRACE).unwrap_or_default();
        let stops: Vec<_> = {
            let owner = lock(&self.inner);
            let delegations = owner.state.view.delegations.iter();
            let unfinished = delegations.filter(|d| !d.terminal());
            unfinished
                .filter_map(|d| Some((d.child.clone(), d.stop_requested? + grace)))
                .collect()
        };
        for (child, due) in stops {
            self.enforce_stop(&child, due);
        }
    }
    /// Interrupt `child` from `due` on, on a thread of its own: a stop is
    /// rare, and its wait is short unless the child's machine is out of
    /// reach. A child already being stopped keeps the thread it has, which
    /// tries again within `STOP_RETRY`: a child has one, so the threads are
    /// bounded by the children, and so are the tries.
    fn enforce_stop(self: &Arc<Self>, child: &str, due: ev_protocol::Time) {
        if !lock(&self.stops).insert(child.to_owned()) {
            return;
        }
        let weak = Arc::downgrade(self);
        let id = child.to_owned();
        let started = thread::Builder::new()
            .name("ev-stop".into())
            .spawn(move || {
                if let Some(session) = weak.upgrade() {
                    session.finish_stop(&id, due);
                    lock(&session.stops).remove(&id);
                }
            });
        if let Err(error) = started {
            lock(&self.stops).remove(child);
            eprintln!("ev subagents: cannot stop child: {error}");
        }
    }
    /// Interrupt `child` once `due` has passed, and again after each
    /// failure, waiting `STOP_FIRST_RETRY` and then twice as long each
    /// time, up to `STOP_RETRY`, until an interrupt lands, its task ends,
    /// or this session unloads.
    fn finish_stop(&self, child: &str, due: ev_protocol::Time) {
        let mut due = due;
        let mut delay = STOP_FIRST_RETRY;
        let mut failures = 0_u32;
        while let Some(machine) = self.stop_due(child, due) {
            match self.interrupt_child(&machine, child, self.observer_cancel.flag()) {
                Ok(()) => return,
                Err(error) => {
                    // once, rather than at every try for a machine gone long.
                    if failures == 0 {
                        eprintln!("ev subagents: cannot stop child {child} yet: {error}");
                    }
                    failures = failures.saturating_add(1);
                    due = retry_at(delay);
                    delay = (delay * 2).min(STOP_RETRY);
                }
            }
        }
    }
    /// Wait until `due` to interrupt `child`: the machine it runs on then,
    /// or `None` once its task ended or this session unloads. Each record
    /// wakes the wait, and it reads the state again.
    fn stop_due(&self, child: &str, due: ev_protocol::Time) -> Option<String> {
        let mut owner = lock(&self.inner);
        loop {
            if owner.ending() || self.observer_cancel.is_set() {
                return None;
            }
            let delegations = &owner.state.view.delegations;
            let delegation = delegations.iter().find(|d| d.child == child)?;
            if delegation.terminal() {
                return None;
            }
            // a deadline already past is no error: it leaves no time.
            let left = due.signed_duration_since(chrono::Utc::now());
            let left = left.to_std().unwrap_or_default();
            if left.is_zero() {
                return Some(delegation.machine.clone());
            }
            owner = self
                .changed
                .wait_timeout(owner, left.min(crate::RECHECK))
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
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
        if self.append(&mut owner,"delegation","delegation",json!({"action":"update","child":id,"status":status,"text":ev_tools::cap_at(body,REPORT_CAP)}),AppendClass::Normal).is_err(){return;}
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
}
/// A finished delegation whose result the parent is still owed.
fn undelivered_result(d: &ev_protocol::DelegationState) -> bool {
    d.terminal() && !d.delivered && !d.paused
}
/// The owned children a wait covers, as their places among `delegations`,
/// which only grow: the ones `session` and `sessions` name, or with none
/// named, every one whose result is not delivered yet.
fn awaited(
    delegations: &[ev_protocol::DelegationState],
    session: &str,
    sessions: &[Value],
) -> Result<Vec<usize>> {
    let mut places = sessions
        .iter()
        .filter_map(Value::as_str)
        .chain((!session.is_empty()).then_some(session))
        .map(|id| {
            delegations
                .iter()
                .position(|d| d.child == id)
                .ok_or_else(|| SessionError::invalid(NOT_OWNED))
        })
        .collect::<Result<Vec<_>>>()?;
    if places.is_empty() {
        places.extend((0..delegations.len()).filter(|place| !delegations[*place].delivered));
    }
    places.sort_unstable();
    places.dedup();
    Ok(places)
}
/// What a wait on `children` reports: each one with a result to deliver,
/// and how many are still `running`. A wait on one child reports that
/// child whatever its state, as it did before a wait took several.
fn wait_result<'a>(
    children: impl Iterator<Item = &'a ev_protocol::DelegationState> + Clone,
    running: usize,
) -> ev_tools::ToolResult {
    let mut all = children.clone();
    if let (Some(only), None) = (all.next(), all.next()) {
        return delegation_result(&only.child, &only.status, DELIVERY);
    }
    let mut finished = children.filter(|d| undelivered_result(d));
    let Some(first) = finished.next() else {
        return ev_tools::ToolResult::text(if running == 0 {
            "no awaited subagent has a result to deliver".to_owned()
        } else {
            format!("no awaited subagent has finished; still running: {running}")
        });
    };
    // the facts name the first; the text names each.
    let mut result = delegation_result(&first.child, &first.status, DELIVERY);
    for d in finished {
        let _ = write!(
            result.text,
            "\nsubagent {}: {DELIVERY}; status {}",
            d.child, d.status
        );
    }
    if running > 0 {
        let _ = write!(result.text, "\nawaited subagents still running: {running}");
    }
    result
}
pub(crate) fn derive(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))[..32].into()
}
/// The wall time `delay` from now, at which a stop's interrupt is tried.
fn retry_at(delay: Duration) -> ev_protocol::Time {
    chrono::Utc::now().fixed_offset() + chrono::TimeDelta::from_std(delay).unwrap_or_default()
}
/// The id of the stop request of `child`'s `turn`: one for a turn, so a
/// stop sent again is the same input.
pub(crate) fn stop_id(child: &str, turn: &str) -> String {
    derive(&format!("{child}/stop/{turn}"))
}
/// The steering input that asks `child` to end `turn` with a report. It is
/// bound to that turn: refused once the turn ends, and withdrawn by its end
/// if the turn did not read it, so it never starts a turn of its own.
pub(crate) fn stop_request(child: &str, turn: &str) -> Input {
    Input {
        id: stop_id(child, turn),
        text: STOP_REQUEST.into(),
        mode: "steer".into(),
        turn: Some(turn.into()),
        ..Default::default()
    }
}
fn delegation_result(child: &str, status: &str, body: &str) -> ev_tools::ToolResult {
    ev_tools::ToolResult {
        text: format!("subagent {child}: {body}; status {status}"),
        facts: serde_json::from_value(json!({"subagent":{"child":child,"status":status}})).ok(),
        ..Default::default()
    }
}
pub(crate) fn subagent_spec() -> ev_protocol::model::ToolSpec {
    ev_protocol::model::ToolSpec {name:"subagent".into(),description:"Schedule a self-contained task in a child session and return its handle promptly. Children start with no context and may delegate. One shared tree budget defaults to 50 active subagents, not a ceiling. A positive integer max_active_subagents on a new task changes it for the whole tree; lowering cancels nothing. Results arrive automatically at safe turn boundaries; a report over 8 KiB arrives clipped, and session_read with report=true reads the rest. Omit task to wait: session names one owned child, sessions several, and neither means every owned child whose result is undelivered. A wait returns when any awaited child finishes, and names it. action=stop asks an owned child to end its turn with a report, waits up to 30 seconds for it, then interrupts the child; now=true interrupts at once. Its result says which happened. action=models lists provider choices.".into(),parameters:json!({"type":"object","properties":{"action":{"type":"string","enum":["stop","models"]},"task":{"type":"string","maxLength":32768},"session":{"type":"string"},"now":{"type":"boolean","description":"With action=stop: interrupt the child at once, without asking it for a report."},"sessions":{"type":"array","items":{"type":"string"},"description":"Owned children to wait on; the wait returns when any of them finishes."},"machine":{"type":"string"},"cwd":{"type":"string"},"provider":{"type":"string"},"model":{"type":"string"},"effort":{"type":"string"},"max_active_subagents":{"type":"integer","minimum":1,"maximum":u32::MAX,"description":"Change the shared tree limit for this new task; default 50, not a ceiling. Lowering cancels nothing."}}})}
}

impl Manager {
    /// What the task delegated to the local `child` reported, whole: read
    /// from the child's journal without loading it. `None` until the task
    /// ends.
    pub(crate) fn task_report(&self, child: &str) -> Result<Option<String>> {
        // copies that share the journal's bytes, decoded after the child's
        // lock is released.
        let lines = self.passive(child, |_, lines| lines.to_vec())?;
        let mut task = task::Task::new(derive(&format!("{child}/task")));
        task.follow(lines.len(), &lines);
        Ok(task.outcome.map(|outcome| outcome.text))
    }
}

pub(crate) fn remote_handle(machine: &str, child: &str) -> RemoteHandle {
    RemoteHandle {
        machine: machine.into(),
        session: child.into(),
        client: parent_client(child),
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
                    if owner.ending() {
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
                if reservation.is_refused() {
                    session.update_delegation(&id, "error", "shared tree capacity reached; wait for or stop an owned child, then start a new task or raise max_active_subagents");
                    return;
                }
                drop(session);
                if reservation.is_released() {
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
                        let fatal = matches!(
                            error.code,
                            ErrorCode::Invalid
                                | ErrorCode::Conflict
                                | ErrorCode::Forbidden
                                | ErrorCode::Closed
                        );
                        if let Some(session) = weak.upgrade() {
                            session.update_delegation(
                                &id,
                                if fatal { "error" } else { "unreachable" },
                                &error.to_string(),
                            );
                        }
                        if fatal {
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
