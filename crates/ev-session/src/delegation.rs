//! Durable local child intent and observations; detaching never cancels a child.
use crate::journal::AppendClass;
mod follow;
pub(crate) mod launch;
#[cfg(all(test, feature = "perf"))]
mod perf;
mod remote;
mod request;
pub(crate) mod task;
pub(crate) use follow::Followers;
#[cfg(test)]
pub(crate) use follow::{WORKERS as FOLLOW_WORKERS, faults};
pub(crate) use remote::remote_handle;
#[cfg(test)]
pub(crate) use remote::{OBSERVER_PARKED, RECOVERED_STOP_GATE};
use request::{Request, SCOPE_ITEM_BYTES, SCOPE_ITEMS, Start, TASK_BYTES};

use crate::{
    Arc, AtomicBool, Duration, Inner, Input, Manager, Ordering, Result, Session, SessionError,
    Value, json, lock, text,
};
use ev_protocol::model::ToolCall;
use ev_protocol::{DelegationState, Facts, RemoteLaunch, SubagentFacts, TURN_INTERRUPTED};
use sha2::{Digest as _, Sha256};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    fmt::Write as _,
    sync::Weak,
    thread,
    time::Instant,
};

/// The longest pause between retries of a local child launch that failed
/// for lack of a resource; the retries span under 4 s.
const LAUNCH_RETRY: Duration = Duration::from_secs(2);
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
const NOT_STARTED: &str = "stopped before it started";
const CLOSED_TREE: &str = "tree root is closed; this task was not admitted; fork this session to start a new independent tree";
/// What a stop sends the child, as steering input. It names no tool, so
/// it holds whatever the child is offered.
pub(crate) const STOP_REQUEST: &str = "Stop request from your parent session: stop now and start nothing new. End this turn with a short report of what is done, what is not, and where the work is.";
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
        let mut refill = Refill::default();
        let mut jobs = std::mem::take(&mut *lock(&launches.ready));
        for session in sessions {
            if !refill.deferred(&session) && session.refill_remote_launches(launches, &mut jobs) {
                refill.defer(&session);
            }
        }
        for job in jobs {
            refill.launch(
                #[cfg(test)]
                launches,
                job,
            );
        }
        let Refill { retry, mut waiting } = refill;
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

/// One pass over the remote launches that are ready.
#[derive(Default)]
struct Refill {
    /// When the first of the deferred sessions may be tried again.
    retry: Option<Instant>,
    /// The jobs to try again in a later pass.
    waiting: Vec<launch::Job>,
}
impl Refill {
    /// How long a session that could not launch is left alone.
    const DELAY: Duration = Duration::from_millis(100);

    /// Whether `session` is still left alone after an earlier failure.
    fn deferred(&mut self, session: &Session) -> bool {
        let mut deadline = lock(&session.remote_retry);
        *deadline = deadline.filter(|at| *at > Instant::now());
        if let Some(at) = *deadline {
            self.retry_at(at);
        }
        deadline.is_some()
    }

    fn defer(&mut self, session: &Session) {
        let at = Instant::now() + Self::DELAY;
        *lock(&session.remote_retry) = Some(at);
        self.retry_at(at);
    }

    fn retry_at(&mut self, at: Instant) {
        self.retry = Some(self.retry.map_or(at, |first| first.min(at)));
    }

    /// Keep `job` for a later pass, or have its session's journal offer it
    /// again if its claim is no longer waiting.
    fn hold(&mut self, session: &Session, job: launch::Job) {
        if job.claim.waiting() {
            self.waiting.push(job);
        } else {
            session.remote_refill.store(true, Ordering::Release);
        }
    }

    fn launch(&mut self, #[cfg(test)] launches: &Arc<launch::Launches>, job: launch::Job) {
        let Some(session) = job.session.upgrade() else {
            return;
        };
        if self.deferred(&session) {
            return self.hold(&session, job);
        }
        let wanted = session.inner.try_lock().ok().map(|owner| {
            !owner.ending()
                && !owner.unloaded
                && owner
                    .state
                    .view
                    .delegation(text(&job.intent, "child"))
                    .is_some_and(|d| !d.terminal())
        });
        let Some(wanted) = wanted else {
            // a contended owner can refill from its journal; do not
            // park a run claim behind its lock.
            self.hold(&session, job);
            return self.defer(&session);
        };
        if !wanted {
            return;
        }
        if !job.claim.try_run() {
            self.waiting.push(job);
        } else if remote::spawn(
            #[cfg(test)]
            launches,
            &session,
            job,
        )
        .is_err()
        {
            session.remote_refill.store(true, Ordering::Release);
            self.defer(&session);
        }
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
        let mut claims = HashMap::new();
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
            claims.insert(child.child.as_str(), claim);
        }
        for intent in start_intents(&owner, claims.keys().copied().collect()) {
            let child = text(&intent, "child");
            let Some(claim) = claims.remove(child) else {
                continue;
            };
            let stopped = lock(&self.recovered_remote_stops).contains(child);
            jobs.push(launch::Job {
                session: Arc::downgrade(self),
                intent,
                stopped,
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

    pub(crate) fn subagent_with_settings(
        self: &Arc<Self>,
        call: &ToolCall,
        cancel: &AtomicBool,
        turn_settings: Option<&crate::Settings>,
    ) -> ev_tools::ToolResult {
        Request::parse(&call.arguments)
            .and_then(|request| match request {
                Request::Models { machine } => self.child_models(machine, cancel),
                Request::Start(start) => self.start_child(&start, &call.id, turn_settings),
                Request::Stop { child, now } => self.stop_child(child, now, cancel, &Instant::now),
                Request::Wait { child, sessions } => {
                    let awaited =
                        awaited(lock(&self.inner).state.view.delegations(), child, sessions)?;
                    Ok(self.wait_for_children(&awaited, cancel, WAIT_CAP))
                }
            })
            .unwrap_or_else(ev_tools::ToolResult::failure)
    }

    fn child_models(&self, machine: &str, cancel: &AtomicBool) -> Result<ev_tools::ToolResult> {
        let models = if machine.is_empty() {
            self.config
                .provider
                .store()
                .catalog()
                .map_err(|e| SessionError::unavailable(e.to_string()))?
        } else {
            self.config
                .remote_children
                .as_ref()
                .ok_or_else(|| SessionError::unavailable("remote transport is unavailable"))?
                .models(machine, cancel)?
        };
        Ok(ev_tools::ToolResult::text(models.to_string()))
    }

    /// Record a child's launch, then leave it to a worker.
    fn start_child(
        self: &Arc<Self>,
        start: &Start<'_>,
        call: &str,
        turn_settings: Option<&crate::Settings>,
    ) -> Result<ev_tools::ToolResult> {
        let remote = !start.machine.is_empty();
        let source_machine = match &self.config.machine {
            Some(machine) if remote => machine(),
            _ => String::new(),
        };
        if remote && source_machine.trim().is_empty() {
            return Err(SessionError::unavailable(
                "this machine has no identity for remote delegation",
            ));
        }
        let task = scoped_task(start.task, &start.owns, &start.excludes);
        let (mut provider, mut model, mut effort) = (start.provider, start.model, start.effort);
        if model == "inherit"
            && let Some(settings) = turn_settings
        {
            model = &settings.model;
            if provider.is_empty() {
                provider = &settings.provider;
            }
            if effort.is_empty() {
                effort = &settings.effort;
            }
        }
        let mut owner = lock(&self.inner);
        if owner.ending() || owner.cascading {
            return Err(SessionError::closed());
        }
        let parent = text(&owner.state.session, "id").to_owned();
        let child = ev_protocol::child_id(&parent, call);
        let mut intent = json!({
            "action": "start",
            "machine": start.machine,
            "source_machine": source_machine,
            "child": child,
            "call": call,
            "task": task,
            "cwd": start.cwd,
            "provider": provider,
            "model": model,
            "effort": effort,
            "status": "starting",
            "tree_budget": true,
            "max_active_subagents": start.max_active,
        });
        // a start that owns nothing records what it always did.
        if !start.owns.is_empty() {
            intent["owns"] = json!(start.owns);
        }
        let admission = if remote {
            intent["remote_launch"] = json!(RemoteLaunch::Pending);
            let manager = self.manager()?;
            manager.start_remote_launches()?;
            let launches = manager.launches.clone();
            let key = launch::Key {
                parent,
                child: child.clone(),
            };
            let claim = launches
                .claim(key, start.machine)
                .map_err(|_| SessionError::unavailable("remote launch busy; retry this start"))?;
            Some((launches, claim))
        } else {
            None
        };
        self.append(
            &mut owner,
            "delegation",
            "delegation",
            intent.clone(),
            AppendClass::Normal,
        )?;
        drop(owner);
        if let Some((launches, claim)) = admission {
            launches.publish(launch::Job {
                session: Arc::downgrade(self),
                intent,
                stopped: false,
                claim,
            });
        } else {
            self.follow_delegation(intent);
        }
        Ok(delegation_result(
            &child,
            "starting",
            "scheduled; results arrive automatically at a safe turn boundary",
        ))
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
                return self.cancel_remote_launch(owner, child, message);
            }
            let machine = delegation.machine.clone();
            if !machine.is_empty() {
                retired = self.bind_remote_stop(&owner, child, &machine)?;
            }
            // a launch already creating the child rechecks this stop before submitting.
            let local_starting =
                machine.is_empty() && delegation.status != ev_protocol::DELEGATION_RUNNING;
            let unlaunched = local_starting && !self.manager()?.path(child).try_exists()?;
            let record = if machine.is_empty() && !unlaunched {
                // A created journal does not mean the delegated task has been accepted.
                !now || (local_starting && !delegation.stop_requested)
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
            if unlaunched {
                let stopped = delegation_result(child, TURN_INTERRUPTED, NOT_STARTED);
                return error.map_or(Ok(stopped), Err);
            }
            if !machine.is_empty() {
                let generations = &mut owner.remote_stop_generations;
                let generation = generations.entry(child.to_owned()).or_default();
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

    /// End a remote child whose launch was not sent yet, as `message` says.
    fn cancel_remote_launch(
        self: &Arc<Self>,
        mut owner: std::sync::MutexGuard<'_, Inner>,
        child: &str,
        message: &str,
    ) -> Result<ev_tools::ToolResult> {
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
        Ok(delegation_result(child, TURN_INTERRUPTED, message))
    }

    fn bind_remote_stop(
        &self,
        owner: &Inner,
        child: &str,
        machine: &str,
    ) -> Result<Option<crate::remote_children::RetiredObservation>> {
        let intent = start_intent(owner, child)
            .ok_or_else(|| SessionError::unavailable("remote child has no durable start intent"))?;
        let binding = json!({"session":owner.state.session["id"],"call":intent["call"],"machine":intent["source_machine"]});
        let input = Input {
            id: task_id(child),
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
            now,
            ..
        } = *stop;
        // the turn's flag may be set by now, or while the request is sent,
        // and the transport sends nothing under a set flag: the interrupt
        // goes under the session's, which only a close or unload sets.
        let lasting = self.observer_cancel.flag();
        let interrupted = |how: &str| match self.interrupt_child(child, lasting, stop)? {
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
        child: &str,
        cancel: &AtomicBool,
        stop: &StopDelivery<'_>,
    ) -> Result<Option<task::Outcome>> {
        let StopDelivery {
            machine,
            generation,
            deadline,
            ..
        } = *stop;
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
        // A launch that passed its last stop check must finish submitting
        // before we inspect the journal. Later launches see the durable stop.
        drop(lock(&session.local_launch));
        let mut task = child_task(&session, child);
        let input = task_id(child);
        if task.turn.is_none() && task.outcome.is_none() {
            let owner = lock(&session.inner);
            // Repair can accept an input. Check its absence and the health
            // of the journal together before relying on the durable stop.
            if !owner.state.seen(&input) {
                crate::check_loaded(&owner)?;
                if stop.now || stop.record_error.is_some() || owner.journal.pending() {
                    return Err(SessionError::unavailable(
                        "delegated input has not been accepted; interruption is not verified",
                    ));
                }
                return Ok(None);
            }
            drop(owner);
            // a discard of input delivered meanwhile succeeds, and its turn
            // is interrupted below.
            session.discard_for("parent", &input, "stopped by the parent")?;
            task = child_task(&session, child);
        }
        if task.outcome.is_some() {
            // one without a turn is a discard, as this stop's, or a close.
            return Ok(task.outcome.filter(|_| task.turn.is_some()));
        }
        let turn = task.turn.ok_or_else(|| {
            SessionError::unavailable("delegated input has no verified turn or discard")
        })?;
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
        let intents = {
            let owner = lock(&self.inner);
            if owner.ending() {
                return;
            }
            let delegations = owner.state.view.delegations().iter();
            let unfinished = delegations.filter(|d| !d.terminal() && d.machine.is_empty());
            start_intents(&owner, unfinished.map(|d| d.child.as_str()).collect())
        };
        for intent in intents {
            self.follow_delegation(intent);
        }
        self.enable_remote_refill();
    }
    pub(crate) fn enable_remote_refill(&self) {
        self.remote_refill.store(true, Ordering::Release);
        self.wake_remote_launches();
    }
    fn wake_remote_launches(&self) {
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
        let Some(delegation) = owner.state.view.delegation(id) else {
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
}
/// What the parent's journal recorded when it started `child`, which can hold
/// more than the view keeps.
fn start_intent(owner: &Inner, child: &str) -> Option<Value> {
    let needle = format!("\"{child}\"");
    owner.journal.mentioning(&needle).find_map(|mut record| {
        let change = &record["delegation"];
        (text(&record, "type") == "delegation"
            && text(change, "action") == "start"
            && text(change, "child") == child)
            .then(|| record["delegation"].take())
    })
}
/// The same for each of `children`, in the order they started. One pass from
/// the journal's end finds them all: a child still unfinished is recent, and
/// a pass for each would read the journal once per child under the lock.
fn start_intents(owner: &Inner, mut children: HashSet<&str>) -> Vec<Value> {
    let mut intents = Vec::with_capacity(children.len());
    let mut records = owner.journal.mentioning("\"delegation\"").rev();
    while !children.is_empty()
        && let Some(mut record) = records.next()
    {
        let change = &record["delegation"];
        if text(&record, "type") == "delegation"
            && text(change, "action") == "start"
            && children.remove(text(change, "child"))
        {
            intents.push(record["delegation"].take());
        }
    }
    intents.reverse();
    intents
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
        status: ev_protocol::TURN_FAILED.into(),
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
    let mut task = task::Task::new(task_id(id));
    // read the lines under the child's lock and decode them after it.
    let lines = lock(&child.inner).journal.lines().to_vec();
    task.follow(lines.len(), &lines);
    task
}
/// The id of the input that gives `child` its task, the same on a retry.
pub(crate) fn task_id(child: &str) -> String {
    derive(&format!("{child}/task"))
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
    ev_protocol::model::ToolSpec {
        name: "subagent".into(),
        description: include_str!("../prompts/subagent-tool.md").into(),
        parameters: json!({"type":"object","properties":{"action":{"type":"string","enum":["stop","models"]},"task":{"type":"string","maxLength":TASK_BYTES},"session":{"type":"string"},"now":{"type":"boolean","description":"With action=stop: interrupt the child at once, without asking it for a report."},"sessions":{"type":"array","items":{"type":"string"},"description":"Owned children to wait on; the wait returns when any of them finishes."},"machine":{"type":"string"},"cwd":{"type":"string"},"provider":{"type":"string"},"model":{"type":"string"},"effort":{"type":"string"},"owns":{"type":"array","maxItems":SCOPE_ITEMS,"items":{"type":"string","minLength":1,"maxLength":SCOPE_ITEM_BYTES},"description":"With a new task: the questions or deliverables this child must answer, each a short distinct phrase of at most 200 bytes."},"excludes":{"type":"array","maxItems":SCOPE_ITEMS,"items":{"type":"string","minLength":1,"maxLength":SCOPE_ITEM_BYTES},"description":"With a new task: what this child must leave alone."},"max_active_subagents":{"type":"integer","minimum":1,"maximum":u32::MAX,"description":"Change the shared tree limit for this new task; default 50, not a ceiling. Lowering cancels nothing."}}}).into(),
    }
}

impl Manager {
    /// What the task delegated to the local `child` reported, whole: read
    /// from the child's journal without loading it. `None` until the task
    /// ends.
    pub(crate) fn task_report(&self, child: &str) -> Result<Option<String>> {
        // copies that share the journal's bytes, decoded after the child's
        // lock is released.
        let lines = self.passive(child, |_, lines| lines.to_vec())?;
        let mut task = task::Task::new(task_id(child));
        task.follow(lines.len(), &lines);
        Ok(task.outcome.map(|outcome| outcome.text))
    }
}
