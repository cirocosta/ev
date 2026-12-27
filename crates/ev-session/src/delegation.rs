//! Durable local child intent and observations; detaching never cancels a child.
use crate::ErrorCode;
use crate::journal::AppendClass;
use crate::remote_children::parent_client;
mod follow;
pub(crate) mod launch;
pub(crate) mod task;
pub(crate) use follow::Followers;
#[cfg(test)]
pub(crate) use follow::{WORKERS as FOLLOW_WORKERS, faults};

use crate::{
    Arc, AtomicBool, Duration, Inner, Input, Manager, Ordering, RemoteHandle, Result, Session,
    SessionError, Value, json, lock, text,
};
use ev_protocol::model::ToolCall;
use ev_protocol::{
    DelegationReason, DelegationState, Facts, RemoteLaunch, SubagentFacts, TURN_FAILED,
    TURN_INTERRUPTED,
};
use sha2::{Digest as _, Sha256};
use std::{borrow::Cow, fmt::Write as _, sync::Weak, thread, time::Instant};

/// The longest pause between retries of a local child launch that failed
/// for lack of a resource; the retries span under 4 s.
const LAUNCH_RETRY: Duration = Duration::from_secs(2);
/// How often a remote child's progress is asked for.
const REMOTE_OBSERVE_EVERY: Duration = Duration::from_secs(1);
#[cfg(test)]
pub(crate) static OBSERVER_PARKED: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, std::sync::mpsc::Sender<()>>>,
> = std::sync::LazyLock::new(Default::default);
#[cfg(test)]
pub(crate) type RecoveredStopGate = (
    std::sync::mpsc::Sender<()>,
    std::sync::mpsc::Receiver<()>,
    std::sync::mpsc::Sender<bool>,
);
#[cfg(test)]
pub(crate) static RECOVERED_STOP_GATE: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, RecoveredStopGate>>,
> = std::sync::LazyLock::new(Default::default);
/// How long a wait holds a turn before it reports that no child finished;
/// the model may wait again.
const WAIT_CAP: Duration = Duration::from_secs(3600);

/// How long a stop waits for the child's report before it interrupts. The
/// request reaches the child at its next step, so the grace covers a model
/// call in flight and the short one that writes the report; a child deep
/// in a long command, or one that ignores the request, is not worth
/// holding the parent's turn for longer.
pub(crate) const STOP_GRACE: Duration = Duration::from_secs(30);
/// The most of a child's report that its parent stores; a longer one
/// loses its middle.
pub(crate) const REPORT_CAP: usize = 64 << 10;
const NOT_OWNED: &str = "session is not an owned delegation";
const DELIVERY: &str = "results are delivered automatically at a safe turn boundary";
const CLOSED_TREE: &str = "tree root is closed; this task was not admitted; fork this session to start a new independent tree";
/// What a stop sends the child, as steering input. It names no tool, so
/// it holds whatever the child is offered.
pub(crate) const STOP_REQUEST: &str = "Stop request from your parent session: stop now and start nothing new. End this turn with a short report of what is done, what is not, and where the work is.";
/// The most items `owns` or `excludes` holds, and the longest item in
/// bytes: a scope names questions, it does not restate the task.
const SCOPE_ITEMS: usize = 16;
const SCOPE_ITEM_BYTES: usize = 200;
/// What follows a task given a scope, before the items it owns, before
/// the items it excludes, and after both. They name no tool, so they hold
/// whatever the child is offered.
pub(crate) const SCOPE_OWNS: &str = "You own these items: answer each one, or say why not.";
pub(crate) const SCOPE_EXCLUDES: &str = "Leave these alone:";
/// The parent checks the report for each owned item's exact text, so the
/// child is asked to repeat it.
pub(crate) const SCOPE_REPORT: &str = "Begin your report with one line per owned item: the item exactly as given above, then done, partial, or not done, and a few words.";

#[cfg(test)]
thread_local! {
    pub(crate) static FAIL_REFILL_START: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl Manager {
    pub(crate) fn start_remote_launches(&self) -> Result<()> {
        let mut started = lock(&self.launches.started);
        if *started {
            return Ok(());
        }
        #[cfg(test)]
        if FAIL_REFILL_START.replace(false) {
            return Err(std::io::Error::other("injected coordinator startup failure").into());
        }
        let manager = Arc::downgrade(&self.0);
        let launches = self.launches.clone();
        thread::Builder::new()
            .name("remote-launch-refill".into())
            .spawn(move || run_remote_refill(&manager, &launches))?;
        *started = true;
        Ok(())
    }
}

fn run_remote_refill(manager: &Weak<crate::ManagerState>, launches: &Arc<launch::Launches>) {
    let mut offset = 0usize;
    while let Some(generation) = launches.generation() {
        let Some(manager) = manager.upgrade() else {
            break;
        };
        let mut sessions: Vec<_> = lock(&manager.sessions).values().cloned().collect();
        if !sessions.is_empty() {
            let len = sessions.len();
            sessions.rotate_left(offset % len);
            offset = offset.wrapping_add(1);
        }
        drop(manager);
        let mut retry = None::<Instant>;
        let mut deferred = |session: &Session, delay: bool| {
            let mut deadline = lock(&session.remote_retry);
            let now = Instant::now();
            if delay {
                *deadline = Some(now + Duration::from_millis(100));
            }
            if let Some(at) = *deadline
                && at > now
            {
                retry = Some(retry.map_or(at, |old| old.min(at)));
                true
            } else {
                *deadline = None;
                false
            }
        };
        let mut jobs = std::mem::take(&mut *lock(&launches.ready));
        for session in sessions {
            if !deferred(&session, false) && session.refill_remote_launches(launches, &mut jobs) {
                deferred(&session, true);
            }
        }
        let mut waiting = Vec::new();
        for job in jobs {
            let Some(session) = job.session.upgrade() else {
                continue;
            };
            if deferred(&session, false) {
                if job.claim.waiting() {
                    waiting.push(job);
                } else {
                    session.remote_refill.store(true, Ordering::Release);
                }
                continue;
            }
            let valid = match session.inner.try_lock() {
                Ok(owner) => Some(
                    !owner.ending()
                        && !owner.unloaded
                        && owner
                            .state
                            .view
                            .delegations()
                            .iter()
                            .any(|d| d.child == text(&job.intent, "child") && !d.terminal()),
                ),
                Err(_) => None,
            };
            // a contended owner can refill from its journal; do not
            // park a run claim behind its lock.
            if valid != Some(true) {
                if valid.is_none() {
                    if job.claim.waiting() {
                        waiting.push(job);
                    } else {
                        session.remote_refill.store(true, Ordering::Release);
                    }
                    deferred(&session, true);
                }
                continue;
            }
            if !job.claim.try_run() {
                waiting.push(job);
            } else if session
                .follow_remote(
                    #[cfg(test)]
                    launches,
                    job.intent,
                    job.stopped,
                    job.claim,
                )
                .is_err()
            {
                session.remote_refill.store(true, Ordering::Release);
                deferred(&session, true);
            }
        }
        {
            let mut ready = lock(&launches.ready);
            if launches.generation().is_some() {
                waiting.append(&mut ready);
                *ready = waiting;
            }
        }
        launches.wait(
            generation,
            retry.map(|at| at.saturating_duration_since(Instant::now())),
        );
    }
}

struct StopDelivery<'a> {
    place: usize,
    machine: &'a str,
    record_error: Option<&'a SessionError>,
    generation: u64,
    until: Instant,
    deadline: Option<Instant>,
    now: bool,
}

impl Session {
    pub(crate) fn capture_recovered_stops(&self) {
        let owner = lock(&self.inner);
        *lock(&self.recovered_remote_stops) = owner
            .state
            .view
            .delegations()
            .iter()
            .filter(|d| !d.machine.is_empty() && !d.terminal() && d.stop_requested)
            .map(|d| d.child.clone())
            .collect();
    }

    fn refill_remote_launches(
        self: &Arc<Self>,
        launches: &Arc<launch::Launches>,
        jobs: &mut Vec<launch::Job>,
    ) -> bool {
        if !self.remote_refill.swap(false, Ordering::AcqRel) {
            return false;
        }
        let Ok(owner) = self.inner.try_lock() else {
            self.remote_refill.store(true, Ordering::Release);
            return true;
        };
        if owner.ending() || owner.unloaded || owner.broken.is_some() {
            return false;
        }
        for child in owner.state.view.delegations() {
            if child.machine.is_empty() || child.terminal() {
                continue;
            }
            let claim = match launches.claim(
                launch::Key {
                    parent: text(&owner.state.session, "id").into(),
                    child: child.child.clone(),
                },
                &child.machine,
            ) {
                Ok(claim) => claim,
                Err(launch::Refusal::Full) => {
                    self.remote_refill.store(true, Ordering::Release);
                    continue;
                }
                Err(_) => continue,
            };
            let needle = format!("\"{}\"", child.child);
            let Some(mut record) = owner.journal.mentioning(&needle).find(|record| {
                text(record, "type") == "delegation"
                    && text(&record["delegation"], "action") == "start"
                    && text(&record["delegation"], "child") == child.child
            }) else {
                continue;
            };
            jobs.push(launch::Job {
                session: Arc::downgrade(self),
                intent: record["delegation"].take(),
                stopped: lock(&self.recovered_remote_stops).contains(&child.child),
                claim,
            });
        }
        false
    }

    pub(crate) fn manager(&self) -> Result<Manager> {
        lock(&self.manager)
            .as_ref()
            .and_then(Weak::upgrade)
            .map(Manager)
            .ok_or_else(|| SessionError::unavailable("session manager is shutting down"))
    }
    pub(crate) fn has_delegation_result(owner: &Inner) -> bool {
        owner
            .state
            .view
            .delegations()
            .iter()
            .any(undelivered_result)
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
            .delegations()
            .iter()
            .filter(|d| undelivered_result(d))
            .map(|d| json!({"role":"user","delegation":d.child,"text":d.result_text()}))
            .collect()
    }
    #[cfg(test)]
    pub(crate) fn subagent(
        self: &Arc<Self>,
        call: &ToolCall,
        cancel: &AtomicBool,
    ) -> ev_tools::ToolResult {
        self.subagent_with_settings(call, cancel, None)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "durable launch admission and owned-handle operations share one dispatcher"
    )]
    pub(crate) fn subagent_with_settings(
        self: &Arc<Self>,
        call: &ToolCall,
        cancel: &AtomicBool,
        turn_settings: Option<&crate::Settings>,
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
            let owns = scope(request, "owns")?;
            let excludes = scope(request, "excludes")?;
            if task.is_empty() && !(owns.is_empty() && excludes.is_empty()) {
                return Err(SessionError::invalid(
                    "owns and excludes require a new task",
                ));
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
                let task = scoped_task(task, &owns, &excludes);
                let mut owner = lock(&self.inner);
                if owner.ending() || owner.cascading {
                    return Err(SessionError::closed());
                }
                let child = ev_protocol::child_id(text(&owner.state.session, "id"), &call.id);
                let mut intent = json!({"action":"start","machine":text(request,"machine"),"source_machine":source_machine,"child":child,"call":call.id,"task":task,"cwd":text(request,"cwd"),"provider":text(request,"provider"),"model":text(request,"model"),"effort":text(request,"effort"),"permissions":owner.state.session["settings"]["permissions"],"status":"starting","tree_budget":true,"max_active_subagents":limit});
                if text(request, "model") == "inherit"
                    && let Some(settings) = turn_settings
                {
                    intent["model"] = json!(settings.model);
                    if text(request, "provider").is_empty() {
                        intent["provider"] = json!(settings.provider);
                    }
                    if text(request, "effort").is_empty() {
                        intent["effort"] = json!(settings.effort);
                    }
                }
                // a start that owns nothing records what it always did.
                if !owns.is_empty() {
                    intent["owns"] = json!(owns);
                }
                if !text(&intent, "machine").is_empty() {
                    intent["remote_launch"] = json!(RemoteLaunch::Pending);
                }
                let remote_admission = if text(&intent, "machine").is_empty() {
                    None
                } else {
                    let manager = self.manager()?;
                    manager.start_remote_launches()?;
                    let launches = manager.launches.clone();
                    let claim = launches
                        .claim(
                            launch::Key {
                                parent: text(&owner.state.session, "id").into(),
                                child: child.clone(),
                            },
                            text(&intent, "machine"),
                        )
                        .map_err(|_| {
                            SessionError::unavailable("remote launch busy; retry this start")
                        })?;
                    Some((launches, claim))
                };
                self.append(
                    &mut owner,
                    "delegation",
                    "delegation",
                    intent.clone(),
                    AppendClass::Normal,
                )?;
                drop(owner);
                if let Some((launches, claim)) = remote_admission {
                    launches.publish(launch::Job {
                        session: Arc::downgrade(self),
                        intent,
                        stopped: false,
                        claim,
                    });
                } else {
                    self.follow_delegation(intent);
                }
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
            let awaited = awaited(lock(&self.inner).state.view.delegations(), child, sessions)?;
            Ok(self.wait_for_children(&awaited, cancel, WAIT_CAP))
        })();
        result.unwrap_or_else(ev_tools::ToolResult::failure)
    }
    /// Stop the owned `child`, or return its recorded terminal outcome.
    /// Unless `now`, a child in a turn is first
    /// asked to end it with a report, and the stop holds the turn for
    /// that: until `STOP_GRACE` from the start of the call passes on
    /// `clock`, or `cancel` is set. Then, as with no turn to ask, the child
    /// is interrupted.
    pub(crate) fn stop_child(
        self: &Arc<Self>,
        child: &str,
        now: bool,
        cancel: &AtomicBool,
        clock: &dyn Fn() -> Instant,
    ) -> Result<ev_tools::ToolResult> {
        self.stop_child_before(child, now, cancel, clock, None)
    }

    pub(crate) fn stop_child_before(
        self: &Arc<Self>,
        child: &str,
        now: bool,
        cancel: &AtomicBool,
        clock: &dyn Fn() -> Instant,
        deadline: Option<Instant>,
    ) -> Result<ev_tools::ToolResult> {
        // read before the request is sent: whoever sees the request knows
        // the grace has begun.
        let until = clock() + STOP_GRACE;
        // own the displaced replay outside the owner guard, even on unwind.
        let mut retired = None;
        let (place, machine, record_error, generation) = {
            let mut owner = lock(&self.inner);
            let delegations = owner.state.view.delegations();
            let place = delegations
                .iter()
                .position(|d| d.child == child)
                .ok_or_else(|| SessionError::invalid(NOT_OWNED))?;
            let delegation = &delegations[place];
            if delegation.terminal() {
                return Ok(delegation_result(
                    child,
                    &delegation.status,
                    &delegation.text,
                ));
            }
            if delegation.remote_launch == Some(RemoteLaunch::Pending) {
                let message = if delegation.remote_reservation_ready {
                    "cancelled before remote dispatch"
                } else {
                    "cancelled before remote admission"
                };
                self.append(
                    &mut owner,
                    "delegation",
                    "delegation",
                    json!({"action":"update","child":child,"status":TURN_INTERRUPTED,"text":message}),
                    AppendClass::Finalization,
                )?;
                drop(owner);
                self.wake_remote_launches();
                self.start_turn();
                return Ok(delegation_result(child, TURN_INTERRUPTED, message));
            }
            let machine = delegation.machine.clone();
            if !machine.is_empty() {
                retired = self.bind_remote_stop(&owner, child, &machine)?;
            }
            let record = if machine.is_empty() {
                !now
            } else {
                !delegation.stop_requested
            };
            let error = if record {
                let update = json!({"action":"update","child":child,"status":delegation.status,"text":delegation.text,"stop":true});
                self.append(
                    &mut owner,
                    "delegation",
                    "delegation",
                    update,
                    AppendClass::Normal,
                )
                .err()
            } else {
                None
            };
            if !machine.is_empty() {
                let generation = owner
                    .remote_stop_generations
                    .entry(child.to_owned())
                    .or_default();
                *generation = generation
                    .checked_add(1)
                    .expect("remote Stop generation exhausted");
                lock(&self.recovered_remote_stops).remove(child);
            }
            (
                place,
                machine,
                error,
                owner
                    .remote_stop_generations
                    .get(child)
                    .copied()
                    .unwrap_or_default(),
            )
        };
        drop(retired);
        self.deliver_stop(
            child,
            cancel,
            clock,
            &StopDelivery {
                place,
                machine: &machine,
                record_error: record_error.as_ref(),
                generation,
                until,
                deadline,
                now,
            },
        )
    }

    fn bind_remote_stop(
        &self,
        owner: &Inner,
        child: &str,
        machine: &str,
    ) -> Result<Option<crate::remote_children::RetiredObservation>> {
        let needle = format!("\"{child}\"");
        let intent = owner
            .journal
            .mentioning(&needle)
            .find_map(|record| {
                let d = &record["delegation"];
                (text(&record, "type") == "delegation"
                    && text(d, "action") == "start"
                    && text(d, "child") == child)
                    .then(|| d.clone())
            })
            .ok_or_else(|| SessionError::unavailable("remote child has no durable start intent"))?;
        let binding = json!({"session":owner.state.session["id"],"call":intent["call"],"machine":intent["source_machine"]});
        let input = Input {
            id: derive(&format!("{child}/task")),
            text: text(&intent, "task").into(),
            mode: "queue".into(),
            ..Default::default()
        };
        self.remote_children()?
            .bind_stop_task(&remote_handle(machine, child), &binding, &input)
    }

    fn deliver_stop(
        self: &Arc<Self>,
        child: &str,
        cancel: &AtomicBool,
        clock: &dyn Fn() -> Instant,
        stop: &StopDelivery<'_>,
    ) -> Result<ev_tools::ToolResult> {
        let StopDelivery {
            place,
            machine,
            record_error,
            generation,
            until,
            deadline,
            now,
        } = *stop;
        // the turn's flag may be set by now, or while the request is sent,
        // and the transport sends nothing under a set flag: the interrupt
        // goes under the session's, which only a close or unload sets.
        let lasting = self.observer_cancel.flag();
        let interrupted = |how: &str| match self
            .interrupt_child(machine, child, lasting, deadline, generation)?
        {
            // the task's turn ended before the stop reached it, though this
            // session has not recorded that yet: nothing was interrupted.
            Some(outcome) => Ok(delegation_result(
                child,
                &outcome.status,
                &format!("its turn ended before the stop reached it; {DELIVERY}"),
            )),
            None => Ok(delegation_result(child, "interrupted", how)),
        };
        if let Some(error) = record_error.filter(|_| !machine.is_empty()) {
            return interrupted(&format!(
                "interrupted at once; unable to record the stop for reconnect: {error}"
            ));
        }
        if now || record_error.is_some() {
            return interrupted("interrupted at once");
        }
        let asked = self.ask_to_stop(machine, child, cancel, generation);
        let reported = match &asked {
            Ok(Some(turn)) => {
                let local = machine.is_empty().then_some(turn.as_str());
                self.stopped_status(place, child, local, cancel, clock, until)
            }
            Ok(None) => return interrupted("stop requested"),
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
    /// Send `child` the stop request, as steering input for its task's
    /// turn: that turn, for a local child. None, with nothing
    /// sent, when that turn does not run: the request would start one, or
    /// steer work that is not the task's.
    fn ask_to_stop(
        &self,
        machine: &str,
        child: &str,
        cancel: &AtomicBool,
        generation: u64,
    ) -> Result<Option<String>> {
        if !machine.is_empty() {
            let fence = |action: &mut dyn FnMut()| {
                let owner = lock(&self.inner);
                if owner
                    .remote_stop_generations
                    .get(child)
                    .copied()
                    .unwrap_or_default()
                    != generation
                    || owner.unloaded
                    || owner.state.closed
                {
                    return false;
                }
                action();
                true
            };
            return self
                .remote_children()?
                .request_stop_fenced(&remote_handle(machine, child), cancel, &fence)
                .map(|sent| sent.then(String::new));
        }
        let session = self.manager()?.get(child)?;
        let task = child_task(&session, child);
        let Some(turn) = task.turn.filter(|_| task.outcome.is_none()) else {
            return Ok(None);
        };
        match session.submit("parent", stop_request(child, &turn)) {
            Ok(()) => Ok(Some(turn)),
            // the turn ended meanwhile, and the request with it.
            Err(_) if lock(&session.inner).state.turn.as_deref() != Some(turn.as_str()) => Ok(None),
            Err(error) => Err(error),
        }
    }
    /// Interrupt the turn of `child`'s task, or withdraw the task while
    /// it waits queued. Its end withdraws a stop request it did not read.
    /// A local child's task outcome instead, with nothing interrupted, when
    /// that turn already ended: a later turn is not the task's to stop.
    fn interrupt_child(
        &self,
        machine: &str,
        child: &str,
        cancel: &AtomicBool,
        deadline: Option<Instant>,
        generation: u64,
    ) -> Result<Option<task::Outcome>> {
        if !machine.is_empty() {
            let remote = self.remote_children()?;
            let handle = remote_handle(machine, child);
            let fence = |action: &mut dyn FnMut()| {
                let owner = lock(&self.inner);
                if owner
                    .remote_stop_generations
                    .get(child)
                    .copied()
                    .unwrap_or_default()
                    != generation
                    || owner.unloaded
                    || owner.state.closed
                {
                    return false;
                }
                action();
                true
            };
            return remote
                .stop_fenced(&handle, cancel, deadline, &fence)
                .map(|()| None);
        }
        let session = self.manager()?.get(child)?;
        let mut task = child_task(&session, child);
        let input = derive(&format!("{child}/task"));
        if task.turn.is_none() && task.outcome.is_none() && lock(&session.inner).state.seen(&input)
        {
            // a discard of input delivered meanwhile succeeds, and its turn
            // is interrupted below.
            session.discard_for("parent", &input, "stopped by the parent")?;
            task = child_task(&session, child);
        }
        if task.outcome.is_some() {
            // one without a turn is a discard, as this stop's, or a close.
            return Ok(task.outcome.filter(|_| task.turn.is_some()));
        }
        // a task never submitted has no turn, and any the child runs is not
        // the task's.
        let Some(turn) = task.turn else {
            return Ok(None);
        };
        match session.interrupt("parent", &turn) {
            Ok(()) => Ok(None),
            // refused because the turn ended meanwhile.
            Err(error) => child_task(&session, child).outcome.map(Some).ok_or(error),
        }
    }
    fn remote_children(&self) -> Result<&dyn crate::RemoteChildren> {
        self.config
            .remote_children
            .as_deref()
            .ok_or_else(|| SessionError::unavailable("remote transport unavailable"))
    }
    /// Wait for the child at `place` among the delegations, asked to stop,
    /// to finish: its status then. `None` when `clock` reaches `until`
    /// first, or `cancel` is set. Each record wakes the wait, and it reads
    /// the state again, and so does each recheck of a local child's task
    /// `turn`.
    fn stopped_status(
        &self,
        place: usize,
        child: &str,
        turn: Option<&str>,
        cancel: &AtomicBool,
        clock: &dyn Fn() -> Instant,
        until: Instant,
    ) -> Option<String> {
        let local = turn.and_then(|turn| Some((self.manager().ok()?.get(child).ok()?, turn)));
        loop {
            // this session's record may lag behind the child's own: a local
            // child's turn tells first. one lock at a time.
            if let Some((session, turn)) = &local {
                let moved = lock(&session.inner).state.turn.as_deref() != Some(*turn);
                if moved && let Some(outcome) = child_task(session, child).outcome {
                    return Some(outcome.status);
                }
            }
            let owner = lock(&self.inner);
            let delegation = owner.state.view.delegations().get(place)?;
            if delegation.terminal() {
                return Some(delegation.status.clone());
            }
            let remaining = until.saturating_duration_since(clock());
            if remaining.is_zero() || cancel.load(Ordering::Acquire) {
                return None;
            }
            drop(
                self.changed
                    .wait_timeout(owner, remaining.min(crate::RECHECK))
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
        }
    }
    /// Hold the turn until a child among `awaited`, places among the
    /// delegations, has a result to deliver, or none of them still runs.
    /// A cancel, steering input, peer mail, and `WAIT_CAP` end the wait
    /// sooner. Each record wakes it, and it reads the state again.
    pub(crate) fn wait_for_children(
        &self,
        awaited: &[usize],
        cancel: &AtomicBool,
        cap: Duration,
    ) -> ev_tools::ToolResult {
        let until = Instant::now() + cap;
        loop {
            let owner = lock(&self.inner);
            let delegations = owner.state.view.delegations();
            let children = || awaited.iter().filter_map(|place| delegations.get(*place));
            let running = children().filter(|d| !d.terminal()).count();
            // steering input and peer mail both wait for the next boundary.
            if running == 0
                || children().any(undelivered_result)
                || cancel.load(Ordering::Acquire)
                || owner.state.queue().iter().any(|i| i.mode == "steer")
                || owner.state.pending_mail().next().is_some()
                || Instant::now() >= until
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
        let mut intents = Vec::new();
        {
            let owner = lock(&self.inner);
            if owner.ending() {
                return;
            }
            for record in owner.journal.mentioning("\"delegation\"") {
                let intent = &record["delegation"];
                if text(&record, "type") != "delegation" || text(intent, "action") != "start" {
                    continue;
                }
                let child = text(intent, "child");
                if owner
                    .state
                    .view
                    .delegations()
                    .iter()
                    .any(|d| d.child == child && !d.terminal() && d.machine.is_empty())
                {
                    intents.push(intent.clone());
                }
            }
        }
        for intent in intents {
            self.follow_delegation(intent);
        }
        self.enable_remote_refill();
    }
    pub(crate) fn enable_remote_refill(&self) {
        self.remote_refill.store(true, Ordering::Release);
        self.wake_remote_launches();
    }
    pub(crate) fn wake_remote_launches(&self) {
        if let Ok(manager) = self.manager() {
            manager.launches.dirty();
        }
    }
    fn follow_delegation(self: &Arc<Self>, intent: Value) {
        if let Ok(manager) = self.manager() {
            manager.followers.launch(Arc::downgrade(self), intent);
        }
    }
    fn update_delegation(self: &Arc<Self>, id: &str, status: &str, body: &str) {
        self.update_delegation_if(id, status, body, |_| true);
    }
    fn update_delegation_if(
        self: &Arc<Self>,
        id: &str,
        status: &str,
        body: &str,
        allowed: impl FnOnce(&ev_protocol::DelegationState) -> bool,
    ) -> bool {
        let updated =
            self.update_delegation_locked(&mut lock(&self.inner), id, status, body, allowed);
        if updated {
            self.start_turn();
        }
        updated
    }

    fn update_delegation_locked(
        &self,
        owner: &mut Inner,
        id: &str,
        status: &str,
        body: &str,
        allowed: impl FnOnce(&ev_protocol::DelegationState) -> bool,
    ) -> bool {
        if owner.stopping || owner.state.closed || owner.broken.is_some() {
            return false;
        }
        let Some(delegation) = owner
            .state
            .view
            .delegations()
            .iter()
            .find(|d| d.child == id)
        else {
            return false;
        };
        if delegation.terminal() || !allowed(delegation) {
            return false;
        }
        let body = ev_tools::cap_at(body, REPORT_CAP);
        if delegation.status == status && delegation.text == body {
            return true;
        }
        self.append(
            owner,
            "delegation",
            "delegation",
            json!({"action":"update","child":id,"status":status,"text":body}),
            AppendClass::Normal,
        )
        .is_ok()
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
/// The `key` list of a new task's scope, each item trimmed: none when
/// absent, else at most `SCOPE_ITEMS` one-line items of 1 to
/// `SCOPE_ITEM_BYTES` bytes.
fn scope<'a>(request: &'a Value, key: &str) -> Result<Vec<&'a str>> {
    let invalid = || {
        SessionError::invalid(format!(
            "{key} must be a list of at most {SCOPE_ITEMS} one-line items of 1 to {SCOPE_ITEM_BYTES} bytes"
        ))
    };
    let items = match request.get(key) {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(items)) if items.len() <= SCOPE_ITEMS => items,
        Some(_) => return Err(invalid()),
    };
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::trim)
                .filter(|item| {
                    (1..=SCOPE_ITEM_BYTES).contains(&item.len()) && !item.contains(char::is_control)
                })
                .ok_or_else(invalid)
        })
        .collect()
}
/// `task` as its child receives it: unchanged without a scope, else
/// followed by the items it owns and excludes in a fixed form.
fn scoped_task<'a>(task: &'a str, owns: &[&str], excludes: &[&str]) -> Cow<'a, str> {
    if owns.is_empty() && excludes.is_empty() {
        return Cow::Borrowed(task);
    }
    let mut scoped = format!("{}\n", task.trim_end());
    for (heading, items) in [(SCOPE_OWNS, owns), (SCOPE_EXCLUDES, excludes)] {
        if !items.is_empty() {
            let _ = write!(scoped, "\n{heading}");
            for item in items {
                let _ = write!(scoped, "\n- {item}");
            }
        }
    }
    if !owns.is_empty() {
        let _ = write!(scoped, "\n{SCOPE_REPORT}");
    }
    Cow::Owned(scoped)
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
        return waited_child(only);
    }
    let mut finished = children.filter(|d| undelivered_result(d)).peekable();
    let Some(first) = finished.next() else {
        return ev_tools::ToolResult::text(if running == 0 {
            "no awaited subagent has a result to deliver".to_owned()
        } else {
            format!("no awaited subagent has finished; still running: {running}")
        });
    };
    let mut result = waited_child(first);
    let facts = result.facts.as_mut().expect("waited child facts");
    if finished.peek().is_some() {
        facts.subagents.push(wait_facts(first));
    }
    for d in finished {
        facts.subagents.push(wait_facts(d));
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

fn wait_facts(child: &DelegationState) -> SubagentFacts {
    SubagentFacts {
        child: child.child.clone(),
        status: child.status.clone(),
        reason: child.reason,
        ..Default::default()
    }
}

fn waited_child(child: &DelegationState) -> ev_tools::ToolResult {
    ev_tools::ToolResult {
        text: format!(
            "subagent {}: {DELIVERY}; status {}",
            child.child, child.status
        ),
        facts: Some(Facts {
            subagent: Some(wait_facts(child)),
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[cfg(test)]
#[test]
fn multi_child_wait_keeps_discovery_busy_on_its_child() {
    let unreachable = ev_protocol::DelegationState {
        child: "unreachable-child".into(),
        status: TURN_FAILED.into(),
        ..Default::default()
    };
    let mut busy = serde_json::to_value(&unreachable).unwrap();
    busy["child"] = json!("busy-child");
    busy["reason"] = json!("discovery_busy");
    let busy = serde_json::from_value(busy).unwrap();
    let result = wait_result([&unreachable, &busy].into_iter(), 0);
    let facts = serde_json::to_value(result.facts).unwrap();
    assert_eq!(facts["subagent"]["child"], "unreachable-child");
    assert!(facts["subagent"].get("reason").is_none());
    assert_eq!(facts["subagents"][1]["child"], "busy-child");
    assert_eq!(facts["subagents"][1]["reason"], "discovery_busy");
}

/// The task delegated to the local child `id`, as its journal tells now:
/// a stop binds to the task's turn, which the parent may not have seen
/// end.
fn child_task(child: &Session, id: &str) -> task::Task {
    let mut task = task::Task::new(derive(&format!("{id}/task")));
    // read the lines under the child's lock and decode them after it.
    let lines = lock(&child.inner).journal.lines().to_vec();
    task.follow(lines.len(), &lines);
    task
}
pub(crate) fn derive(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))[..32].into()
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
        from: ev_protocol::INPUT_FROM_PARENT.into(),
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
    ev_protocol::model::ToolSpec {name:"subagent".into(),description:"Schedule a self-contained task in a child session and return its handle promptly. Children start with no context and may delegate. One shared tree budget defaults to 50 active subagents, not a ceiling. A positive integer max_active_subagents on a new task changes it for the whole tree; lowering cancels nothing. Results arrive automatically at safe turn boundaries; a report over 8 KiB arrives clipped, and session_read with report=true reads the rest. Omit task to wait: session names one owned child, sessions several, and neither means every owned child whose result is undelivered. A wait returns when any awaited child finishes, and names it. Cancel, steering, or peer mail ends it early. If none finishes within one hour, the wait returns without stopping any child. On a new task, model=inherit copies this turn’s model and any provider or effort not supplied explicitly. action=stop asks an owned child to end its turn with a report, waits up to 30 seconds for it, then interrupts the child; now=true interrupts at once. Its result says which happened. action=models lists provider choices. owns and excludes, with a new task, list up to 16 short items the child must answer and must leave alone; its report begins with a line per owned item, and the delivery names each owned item whose exact text the report lacks.".into(),parameters:json!({"type":"object","properties":{"action":{"type":"string","enum":["stop","models"]},"task":{"type":"string","maxLength":32768},"session":{"type":"string"},"now":{"type":"boolean","description":"With action=stop: interrupt the child at once, without asking it for a report."},"sessions":{"type":"array","items":{"type":"string"},"description":"Owned children to wait on; the wait returns when any of them finishes."},"machine":{"type":"string"},"cwd":{"type":"string"},"provider":{"type":"string"},"model":{"type":"string"},"effort":{"type":"string"},"owns":{"type":"array","maxItems":SCOPE_ITEMS,"items":{"type":"string","minLength":1,"maxLength":SCOPE_ITEM_BYTES},"description":"With a new task: the questions or deliverables this child must answer, each a short distinct phrase of at most 200 bytes."},"excludes":{"type":"array","maxItems":SCOPE_ITEMS,"items":{"type":"string","minLength":1,"maxLength":SCOPE_ITEM_BYTES},"description":"With a new task: what this child must leave alone."},"max_active_subagents":{"type":"integer","minimum":1,"maximum":u32::MAX,"description":"Change the shared tree limit for this new task; default 50, not a ceiling. Lowering cancels nothing."}}})}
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
    /// The parent lock decides between a pending cancellation and any admission.
    fn advance_remote_pending(
        self: &Arc<Self>,
        id: &str,
        preparation: Option<&SessionError>,
    ) -> Result<bool> {
        let mut owner = lock(&self.inner);
        let Some(delegation) = owner
            .state
            .view
            .delegations()
            .iter()
            .find(|d| d.child == id)
        else {
            return Ok(false);
        };
        if owner.ending() || delegation.terminal() {
            return Ok(false);
        }
        if delegation.remote_launch != Some(RemoteLaunch::Pending)
            || delegation.remote_reservation_ready
        {
            return Ok(true);
        }
        let update = if let Some(error) = preparation {
            let detail = ev_tools::cap_at(&error.to_string(), REPORT_CAP);
            let mut update =
                json!({"action":"update","child":id,"status":TURN_FAILED,"text":detail});
            let busy = DelegationReason::DiscoveryBusy;
            if error.reason == Some(busy.as_str()) {
                update["reason"] = json!(busy);
            }
            update
        } else if owner.state.view.session.parent.is_none() {
            // root close and admission share this journal's lock. A nested parent
            // can be deleted after a separate root validates a late reservation.
            json!({"action":"update","child":id,"status":delegation.status,"text":delegation.text,"remote_reservation_ready":true})
        } else {
            json!({"action":"update","child":id,"status":delegation.status,"text":delegation.text,"remote_launch":RemoteLaunch::Admitting})
        };
        self.append(
            &mut owner,
            "delegation",
            "delegation",
            update,
            AppendClass::Normal,
        )?;
        if preparation.is_some() {
            drop(owner);
            self.start_turn();
        }
        Ok(preparation.is_none())
    }

    /// Persist the first possible send under the same lock as Stop, then release it before I/O.
    fn claim_remote_dispatch(&self, id: &str) -> Result<bool> {
        let mut owner = lock(&self.inner);
        if owner.ending() || crate::check_loaded(&owner).is_err() {
            return Ok(false);
        }
        let Some(delegation) = owner
            .state
            .view
            .delegations()
            .iter()
            .find(|d| d.child == id && !d.terminal() && !d.stop_requested)
        else {
            return Ok(false);
        };
        if delegation.remote_launch == Some(RemoteLaunch::Pending) {
            if !delegation.remote_reservation_ready {
                return Ok(false);
            }
            let update = json!({"action":"update","child":id,"status":delegation.status,"text":delegation.text,"remote_launch":RemoteLaunch::Admitting});
            self.append(
                &mut owner,
                "delegation",
                "delegation",
                update,
                AppendClass::Normal,
            )?;
        }
        Ok(true)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one worker owns the complete remote launch and reconnect lifetime"
    )]
    fn follow_remote(
        self: &Arc<Self>,
        #[cfg(test)] launches: &launch::Launches,
        intent: Value,
        stopped: bool,
        claim: launch::Claim,
    ) -> std::io::Result<()> {
        let weak = Arc::downgrade(self);
        let remote = self.config.remote_children.clone();
        let cancel = self.observer_cancel.clone();
        let work = move || {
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
            let target = text(&intent, "machine");
            let (handle, observe_stopped) = loop {
                if cancel.is_set() || !claim.active() {
                    return;
                }
                let Some(session) = weak.upgrade() else {
                    return;
                };
                let pending = {
                    let owner = lock(&session.inner);
                    let Some(delegation) = owner
                        .state
                        .view
                        .delegations()
                        .iter()
                        .find(|d| d.child == id)
                    else {
                        return;
                    };
                    if owner.ending() || owner.unloaded || delegation.terminal() {
                        return;
                    }
                    if owner.broken.is_some() {
                        drop(owner);
                        drop(session);
                        if cancel.wait(REMOTE_OBSERVE_EVERY) {
                            return;
                        }
                        continue;
                    }
                    if delegation.stop_requested {
                        break (remote_handle(target, &id), true);
                    }
                    delegation.remote_launch == Some(RemoteLaunch::Pending)
                        && !delegation.remote_reservation_ready
                };
                let prepared = if pending {
                    let launch = remote.prepare_launch(
                        target,
                        description.clone(),
                        input.clone(),
                        cancel.flag(),
                    );
                    if cancel.is_set()
                        || !claim.active()
                        || !matches!(
                            session.advance_remote_pending(&id, launch.as_ref().err()),
                            Ok(true)
                        )
                    {
                        return;
                    }
                    let Ok(launch) = launch else {
                        return;
                    };
                    Some(launch)
                } else {
                    None
                };
                if cancel.is_set() || !claim.active() {
                    return;
                }
                let reservation = session.reserve_subagent_intent(
                    ev_protocol::peer::PeerAddress {
                        session: id.clone(),
                        machine: target.into(),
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
                if reservation.is_released() {
                    drop(session);
                    // a released retry may observe existing accepted work, but
                    // must never create a child or submit another input.
                    match remote.coordinate(
                        target,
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
                            break (remote_handle(target, &id), false);
                        }
                        _ => {
                            if let Some(session) = weak.upgrade() {
                                session.update_delegation(&id, "error", "reservation released; existing accepted task unavailable, no launch retried");
                            }
                            return;
                        }
                    }
                }
                let prepared = match prepared {
                    Some(launch) => Ok(launch),
                    None => remote.prepare_launch(
                        target,
                        description.clone(),
                        input.clone(),
                        cancel.flag(),
                    ),
                };
                drop(session);
                // claim each outbound mutation under the same lock as Stop.
                // one already claimed may have been sent when Stop wins.
                let claim_dispatch = || {
                    if !claim.active() {
                        return Ok(false);
                    }
                    weak.upgrade()
                        .map_or(Ok(false), |session| session.claim_remote_dispatch(&id))
                };
                let result = prepared.and_then(|launch| launch(cancel.flag(), &claim_dispatch));
                match result {
                    Ok(Some(handle)) => break (handle, false),
                    Ok(None) => {}
                    Err(error) => {
                        attempts = attempts.saturating_add(1);
                        let fatal = matches!(
                            error.code,
                            ErrorCode::Invalid
                                | ErrorCode::Conflict
                                | ErrorCode::Forbidden
                                | ErrorCode::Closed
                        );
                        let Some(session) = weak.upgrade() else {
                            return;
                        };
                        let recorded = session.update_delegation_if(
                            &id,
                            if fatal { TURN_FAILED } else { "unreachable" },
                            &error.to_string(),
                            |d| !d.stop_requested,
                        );
                        drop(session);
                        if fatal && recorded {
                            return;
                        }
                        let backoff = if recorded {
                            Duration::from_secs(1) * 2_u32.pow(attempts.min(5))
                        } else {
                            REMOTE_OBSERVE_EVERY
                        };
                        if cancel.wait(backoff) {
                            return;
                        }
                    }
                }
            };
            claim.observe();
            // only replay can finish a stop automatically. a live graceful
            // stop still owns its report window in `stop_child`.
            let mut finish_stop = stopped;
            while !cancel.is_set() {
                let current = |owner: &Inner| {
                    (!owner.ending() && !owner.unloaded && owner.broken.is_none())
                        .then(|| {
                            owner
                                .state
                                .view
                                .delegations()
                                .iter()
                                .find(|d| d.child == id && !d.terminal())
                                .map(|d| {
                                    (
                                        d.stop_requested,
                                        owner
                                            .remote_stop_generations
                                            .get(&id)
                                            .copied()
                                            .unwrap_or_default(),
                                    )
                                })
                        })
                        .flatten()
                };
                let generation = {
                    let Some(session) = weak.upgrade() else {
                        return;
                    };
                    let owner = lock(&session.inner);
                    if owner.broken.is_some() && !owner.ending() && !owner.unloaded {
                        // retain the observing claim so repair cannot redispatch this child.
                        #[cfg(test)]
                        if let Some(parked) = lock(&OBSERVER_PARKED).remove(&id) {
                            parked.send(()).unwrap();
                        }
                        drop(owner);
                        drop(session);
                        if cancel.wait(REMOTE_OBSERVE_EVERY) {
                            return;
                        }
                        continue;
                    }
                    let Some(generation) = current(&owner) else {
                        return;
                    };
                    generation
                };
                let fence = |action: &mut dyn FnMut()| {
                    let Some(session) = weak.upgrade() else {
                        return false;
                    };
                    let owner = lock(&session.inner);
                    if current(&owner) != Some(generation) || cancel.is_set() {
                        return false;
                    }
                    action();
                    true
                };
                if let Some(mut evidence) = remote.observe_bound(
                    &handle,
                    &description["parent"],
                    &input,
                    observe_stopped,
                    cancel.flag(),
                    &fence,
                ) {
                    let recovered_fence = |action: &mut dyn FnMut()| {
                        fence(&mut || {
                            if weak.upgrade().is_some_and(|session| {
                                lock(&session.recovered_remote_stops).contains(&id)
                            }) {
                                action();
                            }
                        })
                    };
                    if finish_stop && generation.0 {
                        #[cfg(test)]
                        let gate = lock(&RECOVERED_STOP_GATE).remove(&id);
                        #[cfg(test)]
                        if let Some((entered, release, _)) = &gate {
                            entered.send(()).unwrap();
                            release.recv_timeout(Duration::from_secs(5)).unwrap();
                        }
                        let sent =
                            matches!(evidence.interrupt(&handle, &recovered_fence), Ok(true));
                        #[cfg(test)]
                        if let Some((_, _, done)) = gate {
                            done.send(sent).unwrap();
                        }
                        #[cfg(test)]
                        let sent = sent
                            || matches!(
                                remote.interrupt_fixture(&handle, cancel.flag(), &recovered_fence),
                                Ok(true)
                            );
                        finish_stop = !sent;
                    }
                    let Some(session) = weak.upgrade() else {
                        return;
                    };
                    let mut owner = lock(&session.inner);
                    let mut updated = false;
                    let mut terminal = false;
                    if current(&owner) == Some(generation) && !cancel.is_set() {
                        evidence.with_current(|observed| {
                            let (status, body) = match observed {
                                Ok(info) => {
                                    for mut activity in info["activities"].as_array().into_iter().flatten().cloned() {
                                        activity["child"] = json!(id);
                                        activity["machine"] = json!(handle.machine);
                                        session.broadcast(&mut owner, crate::frame("child.activity", "child_activity", activity));
                                    }
                                    terminal = info["ended"].is_object() && info["turn"].as_str().is_none_or(str::is_empty);
                                    if !owner.forwarding {
                                        session.reconcile_approval_locked(&mut owner, &id,
                                            (!terminal && info["approval"].is_object()).then(|| info["approval"].clone()));
                                    } else if terminal {
                                        terminal = false;
                                        return;
                                    }
                                    if terminal {
                                        let status = text(&info["ended"], "status");
                                        let error = text(&info["ended"], "error");
                                        let answer = text(info, "text");
                                        let body = if error.is_empty() { answer.to_owned() } else if answer.is_empty() { error.to_owned() } else { format!("{answer}\n\n{error}") };
                                        (if status.is_empty() { "done" } else { status }, body)
                                    } else if observe_stopped && info["turn"].as_str().is_none() {
                                        ("unreachable", "stop recorded; the remote task has no confirmed turn or outcome yet".into())
                                    } else {
                                        ("running", String::new())
                                    }
                                }
                                Err(error) => ("unreachable", error.to_string()),
                            };
                            updated = session.update_delegation_locked(&mut owner, &id, status, &body, |_| true);
                        });
                    }
                    drop(owner);
                    if updated {
                        session.start_turn();
                        if terminal {
                            return;
                        }
                    }
                }
                // a close, unload, or shutdown sets the flag and wakes this.
                if cancel.wait(REMOTE_OBSERVE_EVERY) {
                    return;
                }
            }
        };
        launch::Launches::spawn(
            #[cfg(test)]
            launches,
            work,
        )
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
        if !owner.stopping {
            self.reconcile_approval_locked(&mut owner, id, None);
        }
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
