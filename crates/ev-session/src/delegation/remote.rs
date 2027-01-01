//! Launches a task on another machine and follows it to its end.
use super::{CLOSED_TREE, REPORT_CAP, derive, launch};
use crate::{
    Arc, Duration, ErrorCode, Inner, Input, RemoteChildren, RemoteHandle, Result, Session,
    SessionError, Signal, Value,
    journal::AppendClass,
    json, lock,
    remote_children::{ObservationEvidence, ObservationFence, PreparedLaunch, parent_client},
    text,
};
use ev_protocol::{
    DelegationReason, RemoteLaunch, TURN_FAILED,
    coordination::{CoordinationRequest, CoordinationResponse},
    peer::PeerAddress,
};
use std::{ops::ControlFlow, sync::Weak};

/// How often a remote child's progress is asked for.
const OBSERVE_EVERY: Duration = Duration::from_secs(1);
/// How long to look for a task that a released reservation may have started.
const ACCEPTED_TIMEOUT: Duration = Duration::from_secs(3);
const TREE_FULL: &str = "shared tree capacity reached; wait for or stop an owned child, then start a new task or raise max_active_subagents";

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

/// Starts the worker that owns `job` until its child ends.
pub(super) fn spawn(
    #[cfg(test)] launches: &launch::Launches,
    session: &Arc<Session>,
    job: launch::Job,
) -> std::io::Result<()> {
    let remote = session.config.remote_children.clone();
    let cancel = session.observer_cancel.clone();
    launch::Launches::spawn(
        #[cfg(test)]
        launches,
        move || {
            if let Some(worker) = Worker::new(job.session, remote, cancel, job.claim, &job.intent) {
                worker.run(job.stopped);
            }
        },
    )
}

/// One remote child and what it takes to launch and follow it. The parent is
/// held weakly, so that a wait here doesn't keep it loaded.
struct Worker {
    parent: Weak<Session>,
    remote: Arc<dyn RemoteChildren>,
    cancel: Arc<Signal>,
    claim: launch::Claim,
    child: String,
    /// The parent's tool call that asked for the child.
    call: String,
    machine: String,
    description: Value,
    input: Input,
}

/// A child that accepted its task, or may have.
struct Launched {
    handle: RemoteHandle,
    /// The parent asked to stop it before this worker launched it.
    stopped: bool,
}

/// What one attempt to launch the child came to.
enum Attempt {
    Launched(Launched),
    RetryAfter(Duration),
    /// The delegation ended, or has no use for this worker.
    Over,
}

/// Where the parent's journal says a launch stands.
enum Admission {
    /// Nothing is left to launch.
    Over,
    /// The journal needs a repair before anything can be recorded.
    Broken,
    Stopped,
    /// The task must be validated before it takes a place in the tree.
    Unprepared,
    Ready,
}

/// What an observation must still find unchanged to be recorded.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Revision {
    stop_requested: bool,
    stops: u64,
}

/// A child's state as its parent records it.
struct Observed {
    status: String,
    body: String,
    ended: bool,
}

impl Worker {
    /// `None` if the child can't be reached at all, which its delegation says.
    fn new(
        parent: Weak<Session>,
        remote: Option<Arc<dyn RemoteChildren>>,
        cancel: Arc<Signal>,
        claim: launch::Claim,
        intent: &Value,
    ) -> Option<Self> {
        let session = parent.upgrade()?;
        let child = text(intent, "child").to_owned();
        let Some(remote) = remote else {
            session.update_delegation(&child, "error", "remote transport is unavailable");
            return None;
        };
        let source = text(intent, "source_machine");
        if source.trim().is_empty() {
            session.update_delegation(
                &child,
                "error",
                "this machine has no reachable identity for remote delegation",
            );
            return None;
        }
        let parent_id = text(&lock(&session.inner).state.session, "id").to_owned();
        let description = json!({
            "id":child,
            "cwd":text(intent, "cwd"),
            "provider":text(intent, "provider"),
            "model":text(intent, "model"),
            "effort":text(intent, "effort"),
            "parent":{"session":parent_id,"call":intent["call"],"machine":source}
        });
        let input = Input {
            id: derive(&format!("{child}/task")),
            text: text(intent, "task").into(),
            mode: "queue".into(),
            ..Default::default()
        };
        Some(Self {
            parent,
            remote,
            cancel,
            claim,
            call: text(intent, "call").to_owned(),
            machine: text(intent, "machine").to_owned(),
            child,
            description,
            input,
        })
    }

    fn run(&self, recovered_stop: bool) {
        if let Some(launched) = self.launch() {
            self.claim.observe();
            self.observe(&launched, recovered_stop);
        }
    }

    fn idle(&self) -> bool {
        self.cancel.is_set() || !self.claim.active()
    }

    fn launch(&self) -> Option<Launched> {
        let mut failures = 0;
        while !self.idle() {
            match self.attempt(&mut failures) {
                Attempt::Launched(launched) => return Some(launched),
                Attempt::RetryAfter(pause) if !self.cancel.wait(pause) => {}
                Attempt::RetryAfter(_) | Attempt::Over => break,
            }
        }
        None
    }

    fn attempt(&self, failures: &mut u32) -> Attempt {
        let Some(session) = self.parent.upgrade() else {
            return Attempt::Over;
        };
        // not in the match: its arms take the lock again.
        let admission = self.admission(&lock(&session.inner));
        let prepared = match admission {
            Admission::Over => return Attempt::Over,
            Admission::Broken => return Attempt::RetryAfter(OBSERVE_EVERY),
            Admission::Stopped => return self.launched(true),
            Admission::Ready => None,
            Admission::Unprepared => {
                let launch = self.prepare();
                let advanced = !self.idle()
                    && session
                        .advance_remote_pending(&self.child, launch.as_ref().err())
                        .unwrap_or(false);
                let (true, Ok(launch)) = (advanced, launch) else {
                    return Attempt::Over;
                };
                Some(launch)
            }
        };
        if self.idle() {
            return Attempt::Over;
        }
        let reservation = session.reserve_subagent_intent(
            PeerAddress {
                session: self.child.clone(),
                machine: self.machine.clone(),
            },
            &self.call,
            self.cancel.flag(),
        );
        let reservation = match reservation {
            Ok(Some(reservation)) => reservation,
            Ok(None) => return self.fail(&session, CLOSED_TREE),
            Err(error) => {
                let body = format!("tree admission unavailable; reconnect and retry: {error}");
                session.update_delegation(&self.child, "unreachable", &body);
                return Attempt::RetryAfter(OBSERVE_EVERY);
            }
        };
        if reservation.is_refused() {
            return self.fail(&session, TREE_FULL);
        }
        if reservation.is_released() {
            drop(session);
            return self.find_accepted();
        }
        let prepared = prepared.map_or_else(|| self.prepare(), Ok);
        drop(session);
        self.dispatch(prepared, failures)
    }

    fn admission(&self, owner: &Inner) -> Admission {
        let Some(delegation) = owner.state.view.delegation(&self.child) else {
            return Admission::Over;
        };
        if owner.ending() || owner.unloaded || delegation.terminal() {
            Admission::Over
        } else if owner.broken.is_some() {
            Admission::Broken
        } else if delegation.stop_requested {
            Admission::Stopped
        } else if delegation.remote_launch == Some(RemoteLaunch::Pending)
            && !delegation.remote_reservation_ready
        {
            Admission::Unprepared
        } else {
            Admission::Ready
        }
    }

    fn launched(&self, stopped: bool) -> Attempt {
        Attempt::Launched(Launched {
            handle: remote_handle(&self.machine, &self.child),
            stopped,
        })
    }

    fn fail(&self, session: &Arc<Session>, reason: &str) -> Attempt {
        session.update_delegation(&self.child, "error", reason);
        Attempt::Over
    }

    fn prepare(&self) -> Result<PreparedLaunch<'_>> {
        self.remote.prepare_launch(
            &self.machine,
            self.description.clone(),
            self.input.clone(),
            self.cancel.flag(),
        )
    }

    /// A released retry may observe existing accepted work, but must never
    /// create a child or submit another input.
    fn find_accepted(&self) -> Attempt {
        let request = CoordinationRequest::Task {
            task: self.input.text.clone(),
        };
        let found = self.remote.coordinate(
            &self.machine,
            &self.child,
            &request,
            ACCEPTED_TIMEOUT,
            self.cancel.flag(),
        );
        if matches!(found, Ok(CoordinationResponse::Task(task)) if task.accepted) {
            return self.launched(false);
        }
        self.parent.upgrade().map_or(Attempt::Over, |session| {
            self.fail(
                &session,
                "reservation released; existing accepted task unavailable, no launch retried",
            )
        })
    }

    fn dispatch(&self, prepared: Result<PreparedLaunch<'_>>, failures: &mut u32) -> Attempt {
        // claim each outbound mutation under the same lock as Stop.
        // one already claimed may have been sent when Stop wins.
        let claim_dispatch = || {
            if !self.claim.active() {
                return Ok(false);
            }
            self.parent.upgrade().map_or(Ok(false), |session| {
                session.claim_remote_dispatch(&self.child)
            })
        };
        match prepared.and_then(|launch| launch(self.cancel.flag(), &claim_dispatch)) {
            Ok(Some(handle)) => Attempt::Launched(Launched {
                handle,
                stopped: false,
            }),
            Ok(None) => Attempt::RetryAfter(Duration::ZERO),
            Err(error) => self.launch_failed(&error, failures),
        }
    }

    fn launch_failed(&self, error: &SessionError, failures: &mut u32) -> Attempt {
        *failures = failures.saturating_add(1);
        let fatal = matches!(
            error.code,
            ErrorCode::Invalid | ErrorCode::Conflict | ErrorCode::Forbidden | ErrorCode::Closed
        );
        let Some(session) = self.parent.upgrade() else {
            return Attempt::Over;
        };
        let recorded = session.update_delegation_if(
            &self.child,
            if fatal { TURN_FAILED } else { "unreachable" },
            &error.to_string(),
            |d| !d.stop_requested,
        );
        match (recorded, fatal) {
            (true, true) => Attempt::Over,
            (true, false) => {
                Attempt::RetryAfter(Duration::from_secs(1) * 2_u32.pow((*failures).min(5)))
            }
            (false, _) => Attempt::RetryAfter(OBSERVE_EVERY),
        }
    }

    /// Only replay can finish a stop automatically, as `recovered_stop` says.
    /// A live graceful stop still owns its report window in `stop_child`.
    fn observe(&self, launched: &Launched, mut recovered_stop: bool) {
        // a close, unload, or shutdown sets the flag and wakes the wait.
        while !self.cancel.is_set()
            && self
                .observe_once(launched, &mut recovered_stop)
                .is_continue()
            && !self.cancel.wait(OBSERVE_EVERY)
        {}
    }

    fn observe_once(&self, launched: &Launched, recovered_stop: &mut bool) -> ControlFlow<()> {
        let revision = {
            let Some(session) = self.parent.upgrade() else {
                return ControlFlow::Break(());
            };
            let owner = lock(&session.inner);
            if owner.broken.is_some() && !owner.ending() && !owner.unloaded {
                // retain the observing claim so repair cannot redispatch this child.
                #[cfg(test)]
                if let Some(parked) = lock(&OBSERVER_PARKED).remove(&self.child) {
                    parked.send(()).unwrap();
                }
                return ControlFlow::Continue(());
            }
            let Some(revision) = self.revision(&owner) else {
                return ControlFlow::Break(());
            };
            revision
        };
        let fence = |action: &mut dyn FnMut()| {
            let Some(session) = self.parent.upgrade() else {
                return false;
            };
            let owner = lock(&session.inner);
            if self.revision(&owner) != Some(revision) || self.cancel.is_set() {
                return false;
            }
            action();
            true
        };
        let Some(mut evidence) = self.remote.observe_bound(
            &launched.handle,
            &self.description["parent"],
            &self.input,
            launched.stopped,
            self.cancel.flag(),
            &fence,
        ) else {
            return ControlFlow::Continue(());
        };
        if *recovered_stop && revision.stop_requested {
            *recovered_stop = !self.finish_stop(&launched.handle, &mut evidence, &fence);
        }
        self.record(launched, revision, &evidence)
    }

    /// `None` once the delegation no longer needs to be followed.
    fn revision(&self, owner: &Inner) -> Option<Revision> {
        if owner.ending() || owner.unloaded || owner.broken.is_some() {
            return None;
        }
        let delegation = owner.state.view.delegation(&self.child)?;
        let stops = owner.remote_stop_generations.get(&self.child).copied();
        (!delegation.terminal()).then(|| Revision {
            stop_requested: delegation.stop_requested,
            stops: stops.unwrap_or_default(),
        })
    }

    /// Interrupt a child whose stop an earlier server recorded; whether the
    /// interrupt was sent.
    fn finish_stop(
        &self,
        handle: &RemoteHandle,
        evidence: &mut ObservationEvidence,
        fence: &ObservationFence<'_>,
    ) -> bool {
        let recovered = |action: &mut dyn FnMut()| {
            fence(&mut || {
                if self.parent.upgrade().is_some_and(|session| {
                    lock(&session.recovered_remote_stops).contains(&self.child)
                }) {
                    action();
                }
            })
        };
        #[cfg(test)]
        let gate = lock(&RECOVERED_STOP_GATE).remove(&self.child);
        #[cfg(test)]
        if let Some((entered, release, _)) = &gate {
            entered.send(()).unwrap();
            release.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        let sent = matches!(evidence.interrupt(handle, &recovered), Ok(true));
        #[cfg(test)]
        if let Some((_, _, done)) = gate {
            done.send(sent).unwrap();
        }
        #[cfg(test)]
        let sent = sent
            || matches!(
                self.remote
                    .interrupt_fixture(handle, self.cancel.flag(), &recovered),
                Ok(true)
            );
        sent
    }

    /// Record what `evidence` shows if nothing changed since `revision`.
    fn record(
        &self,
        launched: &Launched,
        revision: Revision,
        evidence: &ObservationEvidence,
    ) -> ControlFlow<()> {
        let Some(session) = self.parent.upgrade() else {
            return ControlFlow::Break(());
        };
        let mut owner = lock(&session.inner);
        if self.revision(&owner) != Some(revision) || self.cancel.is_set() {
            return ControlFlow::Continue(());
        }
        let (mut updated, mut ended) = (false, false);
        evidence.with_current(|result| {
            if let Ok(info) = result {
                for activity in info["activities"].as_array().into_iter().flatten() {
                    session.child_activity(
                        &mut owner,
                        &self.child,
                        &launched.handle.machine,
                        activity.clone(),
                    );
                }
            }
            let observed = Observed::new(result, launched.stopped);
            ended = observed.ended;
            updated = session.update_delegation_locked(
                &mut owner,
                &self.child,
                &observed.status,
                &observed.body,
                |_| true,
            );
        });
        drop(owner);
        if updated {
            session.start_turn();
            if ended {
                return ControlFlow::Break(());
            }
        }
        ControlFlow::Continue(())
    }
}

impl Observed {
    fn new(result: &Result<Value>, stopped: bool) -> Self {
        let open = |status: &str, body: String| Self {
            status: status.into(),
            body,
            ended: false,
        };
        let info = match result {
            Ok(info) => info,
            Err(error) => return open("unreachable", error.to_string()),
        };
        let turn = info["turn"].as_str();
        let end = &info["ended"];
        if end.is_object() && turn.is_none_or(str::is_empty) {
            let status = text(end, "status");
            return Self {
                status: if status.is_empty() { "done" } else { status }.into(),
                body: match (text(info, "text"), text(end, "error")) {
                    (answer, "") => answer.into(),
                    ("", error) => error.into(),
                    (answer, error) => format!("{answer}\n\n{error}"),
                },
                ended: true,
            };
        }
        if stopped && turn.is_none() {
            return open(
                "unreachable",
                "stop recorded; the remote task has no confirmed turn or outcome yet".into(),
            );
        }
        open("running", String::new())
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
        let Some(delegation) = owner.state.view.delegation(id) else {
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
        let delegation = owner.state.view.delegation(id);
        let Some(delegation) = delegation.filter(|d| !d.terminal() && !d.stop_requested) else {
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

    pub(super) fn child_activity(
        &self,
        owner: &mut Inner,
        child: &str,
        machine: &str,
        mut activity: Value,
    ) {
        if owner.stopping {
            return;
        }
        activity["child"] = json!(child);
        activity["machine"] = json!(machine);
        self.broadcast(
            owner,
            crate::frame("child.activity", "child_activity", activity),
        );
    }
}
