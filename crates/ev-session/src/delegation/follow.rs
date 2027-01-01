//! Local children's launches and observations, on a few threads a
//! Manager shares. A child mostly waits, for a launch slot or for its
//! session to record something; a thread for each would keep a stack
//! per child for that wait, a thousand for fifty parents of twenty.
//!
//! Remote children keep a thread each (`follow_remote`): they poll another
//! server. Every followed child is observed once a second together, a
//! small herd this leaves as it is.
use super::task::Task;
use crate::journal::AppendClass;
use crate::{
    Arc, Duration, ErrorCode, HashMap, Inner, Input, Manager, Mutex, Ordering, Parent, Result,
    Session, SessionError, Value, json, lock, text,
};
use std::collections::{HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Condvar, Weak};
use std::thread;
use std::time::Instant;

/// The most threads that launch and observe children at once.
pub(crate) const WORKERS: usize = 32;
/// The most launches in flight. A launch waits for the Manager's
/// admissions, behind a fork or another fence, then for one of its slots;
/// the threads left over keep observing children meanwhile.
const LAUNCHING: usize = crate::operations::WORKERS;
/// How often every followed child is observed, whether or not it recorded
/// anything: a parent's own changes, such as an approval it forwards,
/// do not signal.
const SWEEP: Duration = Duration::from_secs(1);
/// How long a thread with nothing to do stays for more.
const IDLE: Duration = Duration::from_secs(5);
/// The first wait before a launch that failed for lack of a resource is
/// tried again; each later one doubles, up to `LAUNCH_RETRY`.
const FIRST_RETRY: Duration = Duration::from_millis(250);
/// How long `stop` waits for the threads to finish their current work.
const STOP_WAIT: Duration = Duration::from_secs(10);

/// The children a Manager's parents follow.
#[derive(Default)]
pub(crate) struct Followers {
    state: Mutex<State>,
    work: Condvar,
    /// Signalled when a thread exits.
    exited: Condvar,
}
#[derive(Default)]
struct State {
    /// Delegations to launch, in the order they were made.
    launches: VecDeque<Launch>,
    /// Launches that failed for lack of a resource, until their retry.
    retries: Vec<Launch>,
    launching: usize,
    /// Running children by id.
    follows: HashMap<String, Slot>,
    /// Children that recorded something since they were last observed.
    dirty: VecDeque<String>,
    /// Parents whose children a thread observes now: one thread a parent,
    /// so a parent slow to lock or to sync holds one thread, not all.
    observing: HashSet<String>,
    workers: usize,
    /// The most workers that ran at once.
    peak: usize,
    /// Threads waiting for work, and of them those already woken.
    waiting: usize,
    woken: usize,
    next_sweep: Option<Instant>,
    stopped: bool,
    /// `IDLE`, or a test's.
    idle: Option<Duration>,
}
struct Launch {
    parent: Weak<Session>,
    intent: Value,
    /// The wait before the next try, once one failed.
    delay: Duration,
    ready: Option<Instant>,
}
pub(crate) struct Follow {
    parent: Weak<Session>,
    parent_id: String,
    child: Arc<Session>,
    id: String,
    task: Task,
    /// Whether the parent recorded this child running.
    running: bool,
}
enum Slot {
    Waiting {
        follow: Box<Follow>,
        dirty: bool,
    },
    /// A worker observes it; `again` if it recorded more meanwhile.
    Observing {
        again: bool,
    },
}
/// What a launch came to.
enum Started {
    Following(Follow),
    Retry(Launch),
    Over,
}

impl Followers {
    /// Launch the child `intent` names for `parent`, then follow it until
    /// its task has an outcome.
    pub(crate) fn launch(self: &Arc<Self>, parent: Weak<Session>, intent: Value) {
        let mut state = lock(&self.state);
        if state.stopped {
            return;
        }
        state.launches.push_back(Launch {
            parent,
            intent,
            delay: FIRST_RETRY,
            ready: None,
        });
        self.offer(&mut state);
    }
    /// `child` recorded something: observe it again.
    pub(crate) fn touch(self: &Arc<Self>, child: &str) {
        let mut state = lock(&self.state);
        let State { follows, dirty, .. } = &mut *state;
        match follows.get_mut(child) {
            Some(Slot::Waiting {
                dirty: marked @ false,
                ..
            }) => {
                *marked = true;
                dirty.push_back(child.to_owned());
                self.offer(&mut state);
            }
            Some(Slot::Observing { again }) => *again = true,
            _ => {}
        }
    }
    /// Stop: drop what waits, let each thread finish what it does, and
    /// wait for them to exit, so nothing they do outlives the Manager.
    pub(crate) fn stop(&self) {
        let mut state = lock(&self.state);
        state.stopped = true;
        state.launches.clear();
        state.retries.clear();
        state.dirty.clear();
        let follows: Vec<_> = state.follows.drain().collect();
        self.work.notify_all();
        let deadline = Instant::now() + STOP_WAIT;
        while state.workers > 0 {
            let now = Instant::now();
            if now >= deadline {
                eprintln!(
                    "ev subagents: {} threads still running at shutdown",
                    state.workers
                );
                break;
            }
            state = self
                .exited
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        drop(state);
        for (_, slot) in follows {
            if let Slot::Waiting { follow, .. } = slot {
                follow.child.clear_follower();
            }
        }
    }
    /// One more thing to do: wake a waiting thread that is not woken yet,
    /// or start one while fewer than `WORKERS` run.
    fn offer(self: &Arc<Self>, state: &mut State) {
        if state.waiting > state.woken {
            state.woken += 1;
            self.work.notify_one();
            return;
        }
        if state.stopped || state.workers >= WORKERS {
            return;
        }
        let followers = self.clone();
        let started = thread::Builder::new()
            .name("ev-subagents".into())
            .spawn(move || followers.work());
        if started.is_ok() {
            state.workers += 1;
            state.peak = state.peak.max(state.workers);
        }
    }
    fn work(self: Arc<Self>) {
        let mut state = lock(&self.state);
        loop {
            if state.stopped {
                break;
            }
            // observations first: they are short, and a launch can wait.
            if let Some(batch) = take_batch(&mut state) {
                drop(state);
                let parent = batch.parent_id.clone();
                let observed = observe_batch(batch);
                state = lock(&self.state);
                let ended = self.observed(&mut state, &parent, observed);
                drop(state);
                for child in ended {
                    child.clear_follower();
                }
                state = lock(&self.state);
                continue;
            }
            let now = Instant::now();
            let State {
                retries, launches, ..
            } = &mut *state;
            for launch in retries.extract_if(.., |l| l.ready.is_some_and(|ready| ready <= now)) {
                launches.push_back(launch);
            }
            if state.launching < LAUNCHING
                && let Some(launch) = state.launches.pop_front()
            {
                state.launching += 1;
                drop(state);
                let started = start_guarded(launch);
                state = lock(&self.state);
                state.launching -= 1;
                match started {
                    Started::Following(follow) => self.register(&mut state, follow),
                    Started::Retry(launch) if !state.stopped => state.retries.push(launch),
                    Started::Retry(_) | Started::Over => {}
                }
                continue;
            }
            if let Some(sweep) = state.next_sweep
                && sweep <= now
            {
                self.sweep(&mut state, now);
                continue;
            }
            let retry = state.retries.iter().filter_map(|l| l.ready).min();
            let until = [state.next_sweep, retry].into_iter().flatten().min();
            let wait = until.map_or(state.idle.unwrap_or(IDLE), |until| until - now);
            state.waiting += 1;
            let (next, timeout) = self
                .work
                .wait_timeout(state, wait)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state = next;
            state.waiting -= 1;
            state.woken = state.woken.saturating_sub(1).min(state.waiting);
            if timeout.timed_out()
                && state.next_sweep.is_none()
                && state.launches.is_empty()
                && state.retries.is_empty()
                && state.dirty.is_empty()
            {
                break;
            }
        }
        state.workers -= 1;
        self.exited.notify_all();
    }
    /// Put back the follows a batch of `parent` observed; the children
    /// whose following is over.
    fn observed(
        self: &Arc<Self>,
        state: &mut State,
        parent: &str,
        observed: Vec<(Follow, bool)>,
    ) -> Vec<Arc<Session>> {
        state.observing.remove(parent);
        let mut ended = Vec::new();
        for (follow, finished) in observed {
            let id = follow.id.clone();
            let again = matches!(
                state.follows.get(&id),
                Some(Slot::Observing { again: true })
            );
            if finished || state.stopped {
                state.follows.remove(&id);
                ended.push(follow.child);
            } else {
                if again {
                    state.dirty.push_back(id.clone());
                }
                state.follows.insert(
                    id,
                    Slot::Waiting {
                        follow: Box::new(follow),
                        dirty: again,
                    },
                );
            }
        }
        // children of this parent that recorded meanwhile wait for a thread.
        if !state.dirty.is_empty() {
            self.offer(state);
        }
        ended
    }
    /// Mark every followed child to be observed.
    fn sweep(self: &Arc<Self>, state: &mut State, now: Instant) {
        if state.follows.is_empty() {
            state.next_sweep = None;
            return;
        }
        state.next_sweep = Some(now + SWEEP);
        let State { follows, dirty, .. } = &mut *state;
        for (id, slot) in follows.iter_mut() {
            if let Slot::Waiting {
                dirty: marked @ false,
                ..
            } = slot
            {
                *marked = true;
                dirty.push_back(id.clone());
            }
        }
        // other parents' children can be observed beside this.
        for _ in 1..state.dirty.len().min(WORKERS) {
            self.offer(state);
        }
    }
    /// Follow a child just launched; observe it at once, since it may
    /// have finished before anything could signal it.
    fn register(self: &Arc<Self>, state: &mut State, follow: Follow) {
        if state.stopped {
            return;
        }
        let id = follow.id.clone();
        // a parent that loads again follows its children again; a follow
        // of a parent gone or replaced gives way.
        let current = match state.follows.get(&id) {
            Some(Slot::Waiting {
                follow: existing, ..
            }) => existing.parent.strong_count() > 0 && existing.parent_id == follow.parent_id,
            Some(Slot::Observing { .. }) => true,
            None => false,
        };
        if current {
            return;
        }
        follow.child.follow_with(self, &id);
        state.dirty.retain(|dirty| dirty != &id);
        state.dirty.push_back(id.clone());
        state.follows.insert(
            id,
            Slot::Waiting {
                follow: Box::new(follow),
                dirty: true,
            },
        );
        state
            .next_sweep
            .get_or_insert_with(|| Instant::now() + SWEEP);
        self.offer(state);
    }
}

/// The dirty children of one parent no thread observes now.
struct Batch {
    parent_id: String,
    follows: Vec<Follow>,
}
fn take_batch(state: &mut State) -> Option<Batch> {
    let State {
        dirty,
        follows,
        observing,
        ..
    } = state;
    let mut parent = None;
    let mut taken = Vec::new();
    let mut kept = VecDeque::with_capacity(dirty.len());
    for id in dirty.drain(..) {
        let Some(slot @ Slot::Waiting { .. }) = follows.get_mut(&id) else {
            continue;
        };
        let Slot::Waiting { follow, .. } = &*slot else {
            unreachable!("the slot was waiting");
        };
        let busy = observing.contains(&follow.parent_id);
        let same = parent
            .as_ref()
            .is_none_or(|p: &String| p == &follow.parent_id);
        if busy || !same {
            kept.push_back(id);
            continue;
        }
        parent.get_or_insert_with(|| follow.parent_id.clone());
        let Slot::Waiting { follow, .. } =
            std::mem::replace(slot, Slot::Observing { again: false })
        else {
            unreachable!("the slot was waiting");
        };
        taken.push(*follow);
    }
    *dirty = kept;
    let parent_id = parent?;
    observing.insert(parent_id.clone());
    Some(Batch {
        parent_id,
        follows: taken,
    })
}

#[cfg(test)]
impl Followers {
    /// The most workers that ran at once, the workers now, and the
    /// children followed now.
    pub(crate) fn census(&self) -> (usize, usize, usize) {
        let state = lock(&self.state);
        (state.peak, state.workers, state.follows.len())
    }
    pub(crate) fn set_idle(&self, idle: Duration) {
        lock(&self.state).idle = Some(idle);
    }
    pub(crate) fn reset_peak(&self) {
        let mut state = lock(&self.state);
        state.peak = state.workers;
    }
    /// Hold back observing `parent`'s children, as if a thread observed
    /// them; false while one does.
    pub(crate) fn hold(&self, parent: &str) -> bool {
        lock(&self.state).observing.insert(parent.to_owned())
    }
    /// Observe `parent`'s children again, all that are dirty together.
    pub(crate) fn release(self: &Arc<Self>, parent: &str) {
        let mut state = lock(&self.state);
        state.observing.remove(parent);
        self.offer(&mut state);
    }
}
impl Session {
    /// Let `followers` know when this child records something.
    fn follow_with(&self, followers: &Arc<Followers>, id: &str) {
        let mut follower = lock(&self.follower);
        *follower = Some((Arc::downgrade(followers), id.to_owned()));
    }
    /// Stop telling the followers: following this child is over.
    fn clear_follower(&self) {
        lock(&self.follower).take();
    }
    /// Wake the observer of this child, if a parent follows it.
    pub(crate) fn touch_follower(&self) {
        // released first: a worker takes it while it holds the followers.
        let follower = lock(&self.follower).clone();
        if let Some((followers, id)) = follower
            && let Some(followers) = followers.upgrade()
        {
            followers.touch(&id);
        }
    }
}

/// `start`, with a panic recorded as the delegation's error.
fn start_guarded(launch: Launch) -> Started {
    let parent = launch.parent.clone();
    let id = text(&launch.intent, "child").to_owned();
    catch_unwind(AssertUnwindSafe(|| start(launch))).unwrap_or_else(|_| {
        failed(&parent, &id);
        Started::Over
    })
}
/// Record that following child `id` failed inside ev.
fn failed(parent: &Weak<Session>, id: &str) {
    eprintln!("ev subagents: following child {id} panicked");
    if let Some(session) = parent.upgrade() {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            session.update_delegation(id, "error", "internal error: follower panicked");
        }));
    }
}

/// Try to launch a delegation's child once.
fn start(mut launch: Launch) -> Started {
    let Some(session) = launch.parent.upgrade() else {
        return Started::Over;
    };
    let Ok(manager) = session.manager() else {
        return Started::Over;
    };
    // shutdown refuses the launch; recording it would end a delegation
    // that resumes when the parent loads again.
    if manager.stopped.load(Ordering::Acquire) {
        return Started::Over;
    }
    {
        let owner = lock(&session.inner);
        if owner.ending() {
            return Started::Over;
        }
    }
    let intent = &launch.intent;
    let id = text(intent, "child").to_owned();
    if cancelled(&session, &manager, &id) {
        return Started::Over;
    }
    let reservation = match session.reserve_subagent_intent(
        ev_protocol::peer::PeerAddress {
            session: id.clone(),
            machine: String::new(),
        },
        text(intent, "call"),
        session.observer_cancel.flag(),
    ) {
        Ok(Some(reservation)) => reservation,
        Ok(None) => {
            session.update_delegation(&id, "error", super::CLOSED_TREE);
            return Started::Over;
        }
        Err(error) => {
            // admission may have committed at an unavailable root. Keep the
            // original identity and intent until that decision can be read.
            session.update_delegation(
                &id,
                "unreachable",
                &format!("tree admission unavailable; reconnect and retry: {error}"),
            );
            launch.ready = Some(Instant::now() + launch.delay);
            launch.delay = (launch.delay * 2).min(super::LAUNCH_RETRY);
            return Started::Retry(launch);
        }
    };
    if reservation.is_refused() {
        session.update_delegation(&id, "error", "shared tree capacity reached; wait for or stop an owned child, then start a new task or raise max_active_subagents");
        return Started::Over;
    }
    // admission can take seconds, and a stop may have come meanwhile.
    if cancelled(&session, &manager, &id) {
        return Started::Over;
    }
    match launch_child(&session, &manager, intent, reservation.is_released()) {
        // the first observation records it running, with other children's
        // updates; until then a restart resumes it from "starting".
        Ok(child) => {
            let parent_id = text(&lock(&session.inner).state.session, "id").to_owned();
            Started::Following(Follow {
                parent: launch.parent,
                parent_id,
                child,
                task: Task::new(super::derive(&format!("{id}/task"))),
                id,
                running: false,
            })
        }
        Err(_) if manager.stopped.load(Ordering::Acquire) => Started::Over,
        // storage can run short of descriptors in a burst, so try again
        // later before recording a failure as final.
        Err(error)
            if error.code == ErrorCode::Unavailable && launch.delay <= super::LAUNCH_RETRY =>
        {
            launch.ready = Some(Instant::now() + launch.delay);
            launch.delay *= 2;
            Started::Retry(launch)
        }
        Err(error) => {
            session.update_delegation(&id, "error", &error.to_string());
            Started::Over
        }
    }
}

/// Whether a stop came before child `id` was created; its delegation then
/// ends here, with nothing launched.
fn cancelled(session: &Arc<Session>, manager: &Manager, id: &str) -> bool {
    if !stop_requested(session, id) || !matches!(manager.path(id).try_exists(), Ok(false)) {
        return false;
    }
    session.update_delegation(id, ev_protocol::TURN_INTERRUPTED, super::NOT_STARTED);
    true
}
fn stop_requested(session: &Session, id: &str) -> bool {
    lock(&session.inner)
        .state
        .view
        .delegations()
        .iter()
        .any(|d| d.child == id && d.stop_requested)
}

/// The child of `intent`, loaded or created, with its task submitted.
fn launch_child(
    session: &Arc<Session>,
    manager: &Manager,
    intent: &Value,
    released: bool,
) -> Result<Arc<Session>> {
    let id = text(intent, "child");
    #[cfg(test)]
    if faults::take_unavailable(id) {
        return Err(SessionError::unavailable("injected: too many open files"));
    }
    let (parent_id, parent_cwd, environment) = {
        let owner = lock(&session.inner);
        (
            text(&owner.state.session, "id").to_owned(),
            text(&owner.state.session, "cwd").to_owned(),
            owner
                .environment
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>(),
        )
    };
    let mut settings = session
        .config
        .provider
        .store()
        .defaults()
        .unwrap_or_default();
    for key in ["provider", "model", "effort"] {
        let value = text(intent, key);
        if !value.is_empty() {
            match key {
                "provider" => {
                    settings.provider = value.into();
                    if text(intent, "model").is_empty() {
                        settings.model.clear();
                    }
                }
                "model" => settings.model = value.into(),
                "effort" => settings.effort = value.into(),
                _ => {}
            }
        }
    }
    let cwd = if text(intent, "cwd").is_empty() {
        parent_cwd.as_str()
    } else {
        text(intent, "cwd")
    };
    let parent = Parent {
        session: parent_id,
        call: text(intent, "call").into(),
        machine: String::new(),
    };
    // a new child has no journal: create it rather than first fail to
    // load it, a second admission and slot. One that exists loads as it
    // is, without the checks of a new session's directory.
    let existing = if manager.path(id).exists() {
        manager.get(id)
    } else {
        Err(SessionError::not_found())
    };
    let child = match existing {
        Ok(child) => child,
        Err(error) if error.code == ErrorCode::NotFound && !released => {
            manager.create(id, cwd, environment, settings, Some(parent.clone()))?
        }
        Err(error) => return Err(error),
    };
    submit_local_task(session, &child, &parent, intent, released)?;
    Ok(child)
}

fn submit_local_task(
    session: &Session,
    child: &Arc<Session>,
    parent: &Parent,
    intent: &Value,
    released: bool,
) -> Result<()> {
    let id = text(intent, "child");
    let task = super::derive(&format!("{id}/task"));
    let _launch = lock(&child.local_launch);
    {
        let owner = lock(&child.inner);
        let binding: Option<Parent> =
            serde_json::from_value(owner.state.session["parent"].clone())?;
        if binding.as_ref() != Some(parent) {
            return Err(SessionError::conflict(
                "child session belongs to another parent or tool call",
            ));
        }
        if owner.state.seen(&task) {
            return Ok(());
        }
    }
    if released {
        return Err(SessionError::conflict(
            "released reservation cannot resubmit an unaccepted task",
        ));
    }
    let input = Input {
        id: task,
        text: text(intent, "task").into(),
        mode: "queue".into(),
        from: ev_protocol::INPUT_FROM_PARENT.into(),
        ..Default::default()
    };
    if !stop_requested(session, id) {
        return child.submit("parent", input);
    }
    // Creation raced a stop. Give the follower and the capacity ledger a
    // terminal task record without ever starting a turn for this input.
    let mut owner = lock(&child.inner);
    crate::check_loaded(&owner)?;
    child.action(&owner, "parent")?;
    if owner.state.seen(&input.id) {
        return Ok(());
    }
    child.append_group_all(
        &mut owner,
        [
            ("input", "input", json!(input)),
            (
                "discard",
                "discard",
                json!({"input":input.id,"reason":super::NOT_STARTED}),
            ),
        ],
        AppendClass::Normal,
    )
}

/// Observe one parent's children, and pass what they recorded since the
/// last time to it; each with whether following it is over.
fn observe_batch(batch: Batch) -> Vec<(Follow, bool)> {
    let Some(follow) = batch.follows.first() else {
        return Vec::new();
    };
    let parent = follow.parent.clone();
    let session = 'over: {
        let Some(session) = parent.upgrade() else {
            break 'over None;
        };
        // a broken parent keeps following: a repair writes what its failed
        // write held, and a later observation records the rest.
        {
            let owner = lock(&session.inner);
            if owner.stopping || owner.state.closed {
                break 'over None;
            }
        }
        matches!(session.manager(), Ok(manager) if !manager.stopped.load(Ordering::Acquire))
            .then_some(session)
    };
    let Some(session) = session else {
        return batch.follows.into_iter().map(|f| (f, true)).collect();
    };
    let mut observed: Vec<_> = batch
        .follows
        .into_iter()
        .map(|mut follow| {
            let panicked =
                catch_unwind(AssertUnwindSafe(|| observe(&session, &mut follow))).is_err();
            if panicked {
                failed(&follow.parent, &follow.id);
            }
            (follow, panicked)
        })
        .collect();
    let recorded = catch_unwind(AssertUnwindSafe(|| record(&session, &mut observed)))
        .unwrap_or_else(|_| {
            for (follow, finished) in &mut observed {
                if !*finished {
                    failed(&follow.parent, &follow.id);
                    *finished = true;
                }
            }
            true
        });
    if recorded {
        session.start_turn();
    }
    observed
}

/// Observe what `follow`'s child recorded since the last time, and pass
/// its activity to the parent `session`.
fn observe(session: &Session, follow: &mut Follow) {
    #[cfg(test)]
    if faults::PANIC
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|ids| ids.contains(&follow.id))
    {
        panic!("injected follower panic");
    }
    // decoded after the child's lock: it may wait to sync a record.
    let (end, lines) = follow
        .task
        .unobserved(lock(&follow.child.inner).journal.lines());
    follow.task.follow(end, &lines);
    for activity in follow.task.activities() {
        session.child_activity(&mut lock(&session.inner), &follow.id, "", activity);
    }
}

/// Record on the parent `session`, in one write, the children `observed`
/// now running and the outcomes of those that finished. A child with an
/// outcome is finished once its record is durable, or no longer wanted;
/// after a failed or refused write, the rest stay followed. Whether any
/// update was recorded.
fn record(session: &Session, observed: &mut [(Follow, bool)]) -> bool {
    // whether the parent still lacks this update of child `id`.
    fn wanted(owner: &Inner, id: &str, status: &str) -> bool {
        owner
            .state
            .view
            .delegations()
            .iter()
            .any(|d| d.child == id && !d.terminal() && d.status != status)
    }
    let mut owner = lock(&session.inner);
    if owner.stopping || owner.state.closed || owner.broken.is_some() {
        return false;
    }
    let updates: Vec<_> = observed
        .iter()
        .enumerate()
        .filter(|(_, (_, finished))| !finished)
        .filter_map(|(index, (follow, _))| match &follow.task.outcome {
            Some(outcome) => Some((index, outcome.status.clone(), outcome.text.clone())),
            None if !follow.running => Some((index, "running".to_owned(), String::new())),
            None => None,
        })
        .collect();
    let update = |id: &str, status: &str, body: &str| json!({"action":"update","child":id,"status":status,"text":ev_tools::cap_at(body,super::REPORT_CAP)});
    let records: Vec<_> = updates
        .iter()
        .map(|(index, status, body)| (&observed[*index].0.id, status, body))
        .filter(|(id, status, _)| wanted(&owner, id, status))
        .map(|(id, status, body)| ("delegation", "delegation", update(id, status, body)))
        .collect();
    let failed = !records.is_empty()
        && session
            .append_group(&mut owner, records, AppendClass::Normal)
            .is_err();
    if failed && owner.broken.is_none() {
        // refused, as by a full journal, rather than failed: record each
        // alone, as before, so one refusal does not hold back the rest.
        for (index, status, body) in &updates {
            let id = &observed[*index].0.id;
            if wanted(&owner, id, status) {
                let _ = session.append(
                    &mut owner,
                    "delegation",
                    "delegation",
                    update(id, status, body),
                    AppendClass::Normal,
                );
            }
        }
    }
    let mut recorded = false;
    for (index, status, _) in updates {
        let (follow, finished) = &mut observed[index];
        // after a refused or failed write the state holds only durable
        // records: an update it still lacks is retried on a sweep. a child's
        // turn ends as done, error, or interrupted, which an update always
        // admits, so none is refused for good.
        let settled = !failed || !wanted(&owner, &follow.id, &status);
        if follow.task.outcome.is_some() {
            *finished = settled;
        } else {
            follow.running = settled;
        }
        recorded |= settled;
    }
    recorded
}

#[cfg(test)]
pub(crate) mod faults {
    use std::collections::{HashMap, HashSet};
    use std::sync::Mutex;
    /// Children whose observation panics.
    pub(crate) static PANIC: Mutex<Option<HashSet<String>>> = Mutex::new(None);
    /// Children whose launch still fails this many times, as if out of
    /// descriptors.
    pub(crate) static UNAVAILABLE: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);
    pub(crate) fn panic_on(child: &str) {
        PANIC
            .lock()
            .unwrap()
            .get_or_insert_default()
            .insert(child.into());
    }
    pub(crate) fn unavailable(child: &str, times: usize) {
        UNAVAILABLE
            .lock()
            .unwrap()
            .get_or_insert_default()
            .insert(child.into(), times);
    }
    pub(crate) fn take_unavailable(child: &str) -> bool {
        let mut faults = UNAVAILABLE.lock().unwrap();
        let Some(left) = faults.as_mut().and_then(|f| f.get_mut(child)) else {
            return false;
        };
        let fail = *left > 0;
        *left = left.saturating_sub(1);
        fail
    }
}
