//! The task of a [`TimelineWatch`]: it follows the session with its spans
//! kept and, with "Subagent details" on, the child sessions its subagent
//! calls name; it lays the spans out when one of them changed.
//!
//! Each followed session has a waiter that turns its slot's publishes
//! into one message to the task; the task loads the slots and compares
//! their spans by pointer. A publish that changed no span (a streamed
//! delta, a status) reuses child discovery and layout; follow reconciliation
//! still depends on the number of followed children.

use std::sync::Arc;

use tokio::runtime::Handle;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::SessionTimeline;
use super::layout::{Children, Layout, TimelineSnap};
use crate::directory::SessionKey;
use crate::hub::TimelineHub;
use crate::session::{SessionSnap, Status};
use crate::slot::{Slot, Wakes};

/// A watch of a session's timeline: see [`Hub::watch_timeline`](
/// crate::Hub::watch_timeline). Dropping it ends its task, which releases
/// the follows it held.
pub struct TimelineWatch {
    slot: Option<Slot<TimelineSnap>>,
    hub: TimelineHub,
    asks: UnboundedSender<bool>,
    cancel: CancellationToken,
    #[cfg(feature = "probe")]
    probe: TimelineProbe,
}

impl Drop for TimelineWatch {
    fn drop(&mut self) {
        #[cfg(feature = "probe")]
        self.probe.tasks.close();
        self.cancel.cancel();
        if let Some(slot) = self.slot.take() {
            self.hub.retire(crate::hub::Retired::TimelineSlot(slot));
        }
    }
}

impl TimelineWatch {
    pub(crate) fn start(
        hub: TimelineHub,
        tasks: &TaskTracker,
        handle: &Handle,
        wakes: &Wakes,
        cancel: CancellationToken,
        root: &SessionKey,
    ) -> Self {
        let slot = Slot::new(Arc::new(TimelineSnap::default()), wakes);
        let (asks, asked) = mpsc::unbounded_channel();
        #[cfg(feature = "probe")]
        let probe = TimelineProbe::default();
        #[cfg(feature = "probe")]
        let lifetime = probe.tasks.token();
        let task = run(
            hub.clone(),
            tasks.clone(),
            root.clone(),
            slot.clone(),
            asked,
            cancel.clone(),
            #[cfg(feature = "probe")]
            probe.clone(),
        );
        #[cfg(feature = "probe")]
        let task = async move {
            let _lifetime = lifetime;
            task.await;
        };
        tasks.spawn_on(task, handle);
        Self {
            slot: Some(slot),
            hub,
            asks,
            cancel,
            #[cfg(feature = "probe")]
            probe,
        }
    }

    /// The newest layout.
    pub fn slot(&self) -> &Slot<TimelineSnap> {
        self.slot
            .as_ref()
            .expect("a watch retains its slot until drop")
    }

    /// Hands a replaced layout to the hub's bounded retirement queue.
    /// The same overload rule as [`crate::Hub::retire`] applies.
    pub fn retire(&self, old: Arc<TimelineSnap>) {
        self.hub.retire(old.into());
    }

    /// The last generation whose publication, including its wake, ended.
    #[cfg(feature = "probe")]
    pub fn published_generation(&self) -> u64 {
        self.probe.generation()
    }

    /// Publication and task completion barriers for tests.
    #[cfg(feature = "probe")]
    pub fn probe(&self) -> TimelineProbe {
        self.probe.clone()
    }

    /// Opens subagent calls into their sessions' work, or closes them: the
    /// watch follows the children while it is on. The next layout says
    /// which it was built with ([`TimelineSnap::details`]).
    pub fn set_details(&self, on: bool) {
        let _ = self.asks.send(on);
    }
}

/// Per-watch completion witnesses; they do not retain the snapshot slot.
#[cfg(feature = "probe")]
#[derive(Clone, Default)]
pub struct TimelineProbe {
    published: Arc<std::sync::atomic::AtomicU64>,
    notify: Arc<tokio::sync::Notify>,
    tasks: TaskTracker,
}

#[cfg(feature = "probe")]
impl TimelineProbe {
    /// Last completed publication, including wake dispatch and old snapshot drop.
    pub fn generation(&self) -> u64 {
        self.published.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Waits for publication completion after `seen`.
    pub async fn published_after(&self, seen: u64) {
        loop {
            let mut waiting = std::pin::pin!(self.notify.notified());
            waiting.as_mut().enable();
            if self.generation() > seen {
                return;
            }
            waiting.await;
        }
    }

    /// Waits until the dropped watch's owner and every waiter have ended.
    pub async fn stopped(&self) {
        self.tasks.wait().await;
    }
}

/// A session the task follows.
struct Followed {
    key: SessionKey,
    slot: Slot<SessionSnap>,
    /// The spans the layout was last built from.
    spans: Arc<SessionTimeline>,
    waiter: CancellationToken,
}

struct Task {
    hub: TimelineHub,
    tasks: TaskTracker,
    handle: Handle,
    cancel: CancellationToken,
    /// The session first, then the children.
    followed: Vec<Followed>,
    changed: UnboundedSender<()>,
    layout: Layout,
    /// The children the session's subagent calls name.
    kids: ChildKeys,
    details: bool,
    ready: bool,
    built: bool,
    #[cfg(feature = "probe")]
    probe: TimelineProbe,
}

async fn run(
    hub: TimelineHub,
    tasks: TaskTracker,
    root: SessionKey,
    slot: Slot<TimelineSnap>,
    mut asked: UnboundedReceiver<bool>,
    cancel: CancellationToken,
    #[cfg(feature = "probe")] probe: TimelineProbe,
) {
    let (woke, mut wakes) = mpsc::unbounded_channel();
    let mut task = Task {
        hub,
        tasks,
        handle: Handle::current(),
        cancel: cancel.clone(),
        followed: Vec::new(),
        changed: woke,
        layout: Layout::default(),
        kids: ChildKeys::default(),
        details: false,
        ready: false,
        built: false,
        #[cfg(feature = "probe")]
        probe: probe.clone(),
    };
    if !task.follow(root) {
        return;
    }
    loop {
        if let Some(snap) = task.sync(&slot.load()) {
            slot.publish(Arc::new(snap));
            #[cfg(feature = "probe")]
            {
                probe
                    .published
                    .store(slot.generation(), std::sync::atomic::Ordering::Release);
                probe.notify.notify_waiters();
            }
        }
        tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            ask = asked.recv() => match ask {
                Some(on) => {
                    // the last of a burst of toggles wins
                    let mut on = on;
                    while let Ok(next) = asked.try_recv() {
                        on = next;
                    }
                    if on != task.details {
                        task.details = on;
                        task.built = false;
                    }
                }
                None => break,
            },
            Some(()) = wakes.recv() => {
                while wakes.try_recv().is_ok() {}
            }
        }
    }
    for followed in std::mem::take(&mut task.followed) {
        followed.waiter.cancel();
        task.hub.close_timeline(&followed.key);
    }
}

/// The child sessions a session's subagent calls name, each once, kept
/// for the spans they were found in: a publish that changed no span (a
/// streamed delta, a status) finds them again by a pointer comparison,
/// not a walk of the session.
#[derive(Default)]
pub(crate) struct ChildKeys {
    keys: Vec<SessionKey>,
    of: Option<(Arc<SessionTimeline>, SessionKey)>,
}

impl ChildKeys {
    /// The children `spans` names, other than `root` itself.
    pub(crate) fn of(&mut self, spans: &Arc<SessionTimeline>, root: &SessionKey) -> &[SessionKey] {
        if self
            .of
            .as_ref()
            .is_some_and(|(seen, key)| Arc::ptr_eq(seen, spans) && key == root)
        {
            return &self.keys;
        }
        self.keys.clear();
        for turn in &spans.turns {
            for node in &turn.nodes {
                let Some((machine, id)) = &node.child else {
                    continue;
                };
                let key = SessionKey {
                    machine: if machine.is_empty() {
                        Arc::clone(&root.machine)
                    } else {
                        Arc::clone(machine)
                    },
                    id: Arc::clone(id),
                };
                if key != *root && !self.keys.contains(&key) {
                    self.keys.push(key);
                }
            }
        }
        self.of = Some((Arc::clone(spans), root.clone()));
        &self.keys
    }
}

struct Kids<'a>(&'a [Followed]);

impl Children for Kids<'_> {
    fn get(&self, machine: &str, id: &str) -> Option<&SessionTimeline> {
        let own = &self.0.first()?.key.machine;
        let machine = if machine.is_empty() { &**own } else { machine };
        self.0
            .iter()
            .skip(1)
            .find(|f| *f.key.machine == *machine && *f.key.id == *id)
            .map(|f| &*f.spans)
    }
}

impl Task {
    /// Follows `key` with its spans kept, and wakes the task at each of
    /// its publishes. False when the hub is gone.
    fn follow(&mut self, key: SessionKey) -> bool {
        let Some(slot) = self.hub.open_timeline(&key) else {
            return false;
        };
        let waiter = self.cancel.child_token();
        let (watch, stop, tx) = (slot.clone(), waiter.clone(), self.changed.clone());
        // the generation before the task's first read of the slot: a
        // publish after it wakes the task, even one that comes before the
        // waiter first runs
        let mut seen = slot.generation();
        #[cfg(feature = "probe")]
        let gate = held(&key.id);
        #[cfg(feature = "probe")]
        let lifetime = self.probe.tasks.token();
        self.tasks.spawn_on(
            async move {
                #[cfg(feature = "probe")]
                let _lifetime = lifetime;
                #[cfg(feature = "probe")]
                if let Some(gate) = gate {
                    let _ = gate.acquire().await;
                }
                loop {
                    tokio::select! {
                        () = stop.cancelled() => return,
                        () = watch.changed(seen) => {}
                    }
                    seen = watch.generation();
                    if tx.send(()).is_err() {
                        return;
                    }
                }
            },
            &self.handle,
        );
        self.followed.push(Followed {
            key,
            slot,
            spans: super::unwatched(),
            waiter,
        });
        true
    }

    /// Follows the children the session's subagent calls name while
    /// details are on and releases the others; returns a new layout when
    /// anything it is built from changed.
    fn sync(&mut self, previous: &TimelineSnap) -> Option<TimelineSnap> {
        let root = self.followed.first()?.slot.load();
        let wanted: Vec<SessionKey> = if self.details {
            self.kids.of(&root.timeline, &self.followed[0].key).to_vec()
        } else {
            Vec::new()
        };
        let mut dirty = !self.built;
        let before = self.followed.len();
        let mut at = 1;
        while at < self.followed.len() {
            if wanted.contains(&self.followed[at].key) {
                at += 1;
            } else {
                let gone = self.followed.remove(at);
                gone.waiter.cancel();
                self.hub.close_timeline(&gone.key);
            }
        }
        dirty |= self.followed.len() != before;
        for key in wanted {
            if !self.followed.iter().any(|f| f.key == key) {
                if !self.follow(key) {
                    return None;
                }
                dirty = true;
            }
        }
        for followed in &mut self.followed {
            let snap = followed.slot.load();
            if !Arc::ptr_eq(&followed.spans, &snap.timeline) {
                followed.spans = Arc::clone(&snap.timeline);
                dirty = true;
            }
        }
        let ready =
            root.timeline.watched && !matches!(root.status, Status::Connecting | Status::Replaying);
        dirty |= ready != self.ready;
        self.ready = ready;
        if !dirty {
            return None;
        }
        self.built = true;
        let spans = Arc::clone(&self.followed[0].spans);
        let kids = Kids(&self.followed);
        Some(
            self.layout
                .build(&spans, &kids, self.details, ready, Some(previous)),
        )
    }
}

#[cfg(feature = "probe")]
type Gates = std::sync::Mutex<Vec<(Arc<str>, Arc<tokio::sync::Semaphore>)>>;

/// The sessions whose waiters wait at a gate before their first look at
/// the slot, for a test.
#[cfg(feature = "probe")]
static GATES: Gates = std::sync::Mutex::new(Vec::new());

/// Makes the waiter of the next follow of session `id` wait, before its
/// first look at the slot, until the returned semaphore gets a permit:
/// a test puts a publish between the task's first read and that look.
#[cfg(feature = "probe")]
pub fn hold_first_look(id: &str) -> Arc<tokio::sync::Semaphore> {
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    GATES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push((id.into(), Arc::clone(&gate)));
    gate
}

#[cfg(feature = "probe")]
fn held(id: &str) -> Option<Arc<tokio::sync::Semaphore>> {
    let mut gates = GATES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let at = gates.iter().position(|(held, _)| **held == *id)?;
    Some(gates.remove(at).1)
}
