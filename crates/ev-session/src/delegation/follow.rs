//! Local children's launches and observations, on a few threads a
//! Manager shares. A child mostly waits, for a launch slot or for its
//! session to record something; a thread for each would keep a stack
//! per child for that wait, a thousand for fifty parents of twenty.
use super::task::Task;
use crate::{
    Arc, Duration, ErrorCode, HashMap, Input, Manager, Mutex, Ordering, Parent, Result, Session,
    SessionError, Value, lock, text,
};
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Condvar, Weak};
use std::thread;
use std::time::Instant;

/// The most threads that launch and observe children at once. A launch
/// holds one for about 100 ms of process starts and syncs, so a burst of
/// launches takes longer on fewer: 25 parents of 20 children launch in
/// 1.08x the time of a thread each on 32, 1.4x on 16 (Linux).
pub(crate) const WORKERS: usize = 32;
/// How often every followed child is observed, whether or not it recorded
/// anything: a parent's own changes, such as an approval it forwards,
/// do not signal.
const SWEEP: Duration = Duration::from_secs(1);
/// How long a thread with nothing to do stays for more.
const IDLE: Duration = Duration::from_secs(5);

/// The children a Manager's parents follow.
#[derive(Default)]
pub(crate) struct Followers {
    state: Mutex<State>,
    work: Condvar,
}
#[derive(Default)]
struct State {
    /// Delegations not launched yet, in the order they were made.
    launches: VecDeque<Launch>,
    /// Running children by id.
    follows: HashMap<String, Slot>,
    /// Children that recorded something since they were last observed.
    dirty: VecDeque<String>,
    workers: usize,
    /// The most workers that ran at once.
    peak: usize,
    /// Workers waiting for work.
    waiting: usize,
    next_sweep: Option<Instant>,
}
struct Launch {
    parent: Weak<Session>,
    intent: Value,
}
pub(crate) struct Follow {
    parent: Weak<Session>,
    child: Arc<Session>,
    id: String,
    task: Task,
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

impl Followers {
    /// Launch the child `intent` names for `parent`, then follow it until
    /// its task has an outcome.
    pub(crate) fn launch(self: &Arc<Self>, parent: Weak<Session>, intent: Value) {
        let mut state = lock(&self.state);
        state.launches.push_back(Launch { parent, intent });
        self.offer(&mut state);
    }
    /// `child` recorded something: observe it again.
    pub(crate) fn touch(&self, child: &str) {
        let mut state = lock(&self.state);
        let State { follows, dirty, .. } = &mut *state;
        match follows.get_mut(child) {
            Some(Slot::Waiting {
                dirty: marked @ false,
                ..
            }) => {
                *marked = true;
                dirty.push_back(child.to_owned());
                self.work.notify_one();
            }
            Some(Slot::Observing { again }) => *again = true,
            _ => {}
        }
    }
    /// Wake a waiting worker for new work, or start one while fewer run
    /// than `WORKERS`.
    fn offer(self: &Arc<Self>, state: &mut State) {
        if state.waiting > 0 {
            self.work.notify_one();
            return;
        }
        if state.workers >= WORKERS {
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
            // observations first: they are short, and a launch can wait.
            if let Some(id) = state.dirty.pop_front() {
                let Some(slot @ Slot::Waiting { .. }) = state.follows.get_mut(&id) else {
                    continue;
                };
                let Slot::Waiting { mut follow, .. } =
                    std::mem::replace(slot, Slot::Observing { again: false })
                else {
                    unreachable!("the slot was waiting");
                };
                drop(state);
                // a panic ends this follow, not the thread the others share.
                let finished =
                    catch_unwind(AssertUnwindSafe(|| observe(&mut follow))).unwrap_or(true);
                state = lock(&self.state);
                let again = matches!(
                    state.follows.get(&id),
                    Some(Slot::Observing { again: true })
                );
                if finished {
                    state.follows.remove(&id);
                } else {
                    if again {
                        state.dirty.push_back(id.clone());
                    }
                    state.follows.insert(
                        id,
                        Slot::Waiting {
                            follow,
                            dirty: again,
                        },
                    );
                }
                continue;
            }
            if let Some(launch) = state.launches.pop_front() {
                drop(state);
                let follow = catch_unwind(AssertUnwindSafe(|| start(launch))).unwrap_or(None);
                state = lock(&self.state);
                if let Some(follow) = follow {
                    let id = follow.id.clone();
                    // a parent that loads again follows its children again.
                    if !state.follows.contains_key(&id) {
                        follow.child.follow_with(&self, &id);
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
                    }
                }
                continue;
            }
            let now = Instant::now();
            if let Some(sweep) = state.next_sweep
                && sweep <= now
            {
                if state.follows.is_empty() {
                    state.next_sweep = None;
                } else {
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
                }
                continue;
            }
            let wait = state.next_sweep.map_or(IDLE, |sweep| sweep - now);
            state.waiting += 1;
            let (next, timeout) = self
                .work
                .wait_timeout(state, wait)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state = next;
            state.waiting -= 1;
            if timeout.timed_out()
                && state.next_sweep.is_none()
                && state.launches.is_empty()
                && state.dirty.is_empty()
            {
                state.workers -= 1;
                return;
            }
        }
    }
}

#[cfg(test)]
impl Followers {
    /// The most workers that ran at once, and the children followed now.
    pub(crate) fn census(&self) -> (usize, usize) {
        let state = lock(&self.state);
        (state.peak, state.follows.len())
    }
}

impl Session {
    /// Let `followers` know when this child records something.
    fn follow_with(&self, followers: &Arc<Followers>, id: &str) {
        let mut follower = lock(&self.follower);
        *follower = Some((Arc::downgrade(followers), id.to_owned()));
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

/// Launch a delegation's child and start following it; none when the
/// launch failed, which the parent records, or no longer matters.
fn start(launch: Launch) -> Option<Follow> {
    let session = launch.parent.upgrade()?;
    let manager = session.manager().ok()?;
    let intent = &launch.intent;
    let id = text(intent, "child").to_owned();
    let mut delay = Duration::from_millis(250);
    let child = loop {
        match launch_child(&session, &manager, intent) {
            Ok(child) => break child,
            // shutdown refuses the launch; recording it would end a
            // delegation that resumes when the parent loads again.
            Err(_) if manager.stopped.load(Ordering::Acquire) => return None,
            // storage can run short of descriptors in a burst, so
            // retry before recording a failure as final.
            Err(error) if error.code == ErrorCode::Unavailable && delay <= super::LAUNCH_RETRY => {
                thread::sleep(delay);
                delay *= 2;
                let owner = lock(&session.inner);
                if owner.stopping || owner.state.closed {
                    return None;
                }
            }
            Err(error) => {
                session.update_delegation(&id, "error", &error.to_string());
                return None;
            }
        }
    };
    session.update_delegation(&id, "running", "");
    Some(Follow {
        parent: launch.parent,
        child,
        task: Task::new(super::derive(&format!("{id}/task"))),
        id,
    })
}

/// The child of `intent`, loaded or created, with its task submitted.
fn launch_child(session: &Arc<Session>, manager: &Manager, intent: &Value) -> Result<Arc<Session>> {
    let id = text(intent, "child");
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
    let factory = &session.config.provider;
    let mut settings = ev_provider::config::Store::new(
        factory.home.clone(),
        factory.codex_home.clone(),
        factory.environment.clone(),
    )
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
    settings.permissions = text(intent, "permissions").into();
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
    let child = match manager.get(id) {
        Ok(child) => child,
        Err(error) if error.code == ErrorCode::NotFound => {
            manager.create(id, cwd, environment, settings, Some(parent.clone()))?
        }
        Err(error) => return Err(error),
    };
    let accepted = {
        let owner = lock(&child.inner);
        let binding: Option<Parent> =
            serde_json::from_value(owner.state.session["parent"].clone())?;
        if binding.as_ref() != Some(&parent) {
            return Err(SessionError::conflict(
                "child session belongs to another parent or tool call",
            ));
        }
        owner.state.seen(&super::derive(&format!("{id}/task")))
    };
    if !accepted {
        child.submit(
            "parent",
            Input {
                id: super::derive(&format!("{id}/task")),
                text: text(intent, "task").into(),
                mode: "queue".into(),
                ..Default::default()
            },
        )?;
    }
    Ok(child)
}

/// Observe what `follow`'s child recorded since the last time, and pass
/// it to the parent; whether following it is over.
fn observe(follow: &mut Follow) -> bool {
    let Some(session) = follow.parent.upgrade() else {
        return true;
    };
    {
        let owner = lock(&session.inner);
        if owner.stopping || owner.state.closed || owner.broken.is_some() {
            return true;
        }
    }
    match session.manager() {
        Ok(manager) if !manager.stopped.load(Ordering::Acquire) => {}
        _ => return true,
    }
    {
        let source = lock(&follow.child.inner);
        follow.task.observe(source.journal.lines());
    }
    for activity in follow.task.activities() {
        session.child_activity(&follow.id, "", activity);
    }
    if let Some(outcome) = follow.task.outcome.clone() {
        session.update_delegation(&follow.id, &outcome.status, &outcome.text);
        session.finish_delegated_approval(&follow.id);
        return true;
    }
    session.reconcile_child_approval(&follow.child, &follow.id, follow.task.turn.as_deref());
    false
}
