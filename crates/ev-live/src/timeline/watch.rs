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
use tokio::sync::mpsc::{self, UnboundedSender};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::SessionTimeline;
use super::layout::{Children, Layout, TimelineSnap};
use crate::directory::SessionKey;
use crate::hub::{TimelineHub, TimelineLease};
use crate::slot::{Slot, Wakes};

/// A watch of a session's timeline: see [`Hub::watch_timeline`](
/// crate::Hub::watch_timeline). Dropping it ends its task, which releases
/// the follows it held.
pub struct TimelineWatch {
    slot: Option<Slot<TimelineSnap>>,
    hub: TimelineHub,
    demand: watch::Sender<Demand>,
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
        active: bool,
    ) -> Self {
        let slot = Slot::new(Arc::new(TimelineSnap::default()), wakes);
        let (demand, asked) = watch::channel(Demand {
            revision: 0,
            active,
            details: false,
        });
        #[cfg(feature = "probe")]
        let probe = TimelineProbe::default();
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
        let task = probe.tasks.track_future(task);
        tasks.spawn_on(task, handle);
        Self {
            slot: Some(slot),
            hub,
            demand,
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

    /// Starts or suspends this watch's owned runtime demand.
    pub fn set_active(&self, on: bool) {
        self.demand.send_modify(|demand| {
            if demand.active != on {
                demand.active = on;
                demand.revision += 1;
            }
        });
    }

    /// Current desired revision, for a scoped suspension barrier.
    #[cfg(feature = "probe")]
    pub fn demand_revision(&self) -> u64 {
        self.demand.borrow().revision
    }

    /// Opens subagent calls into their sessions' work, or closes them: the
    /// watch follows the children while it is on. The next layout says
    /// which it was built with ([`TimelineSnap::details`]).
    pub fn set_details(&self, on: bool) {
        self.demand.send_modify(|demand| {
            if demand.details != on {
                demand.details = on;
                demand.revision += 1;
            }
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Demand {
    revision: u64,
    active: bool,
    details: bool,
}

/// Work owned by this watch, independent of other consumers of its sessions.
#[cfg(feature = "probe")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TimelineWork {
    pub suspended: Option<u64>,
    pub owned: usize,
    pub builds: u64,
    pub indexed_spans: usize,
    pub working_rows: usize,
    pub pending_releases: usize,
}

/// Per-watch completion witnesses; they do not retain the snapshot slot.
#[cfg(feature = "probe")]
#[derive(Clone, Default)]
pub struct TimelineProbe {
    published: Arc<std::sync::atomic::AtomicU64>,
    notify: Arc<tokio::sync::Notify>,
    tasks: TaskTracker,
    work: Arc<std::sync::Mutex<TimelineWork>>,
    progress: Arc<tokio::sync::Notify>,
    build_gate: Arc<std::sync::Mutex<Option<Arc<BuildGate>>>>,
}

#[cfg(feature = "probe")]
impl TimelineProbe {
    /// Holds one prepared candidate before the latest-demand publication check.
    pub fn hold_next_build(&self) -> Arc<BuildGate> {
        let gate = Arc::new(BuildGate::default());
        let mut pending = self
            .build_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(pending.is_none(), "one held candidate per watch");
        *pending = Some(gate.clone());
        gate
    }

    async fn pass_build_gate(
        &self,
        asked: &watch::Receiver<Demand>,
        cancel: &CancellationToken,
    ) -> bool {
        let gate = self
            .build_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let Some(gate) = gate else {
            return true;
        };
        gate.entered
            .store(true, std::sync::atomic::Ordering::Release);
        gate.reached.notify_waiters();
        let mut observer = asked.clone();
        tokio::select! {
            biased;
            () = cancel.cancelled() => false,
            _ = observer.changed() => false,
            _ = gate.proceed.acquire() => true,
        }
    }

    /// Runtime counters scoped to this watch.
    pub fn work(&self) -> TimelineWork {
        *self
            .work
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Waits for joined waiters and cleared rows with owner receipts pending.
    pub async fn waiting_for_release(&self) {
        loop {
            let mut waiting = std::pin::pin!(self.progress.notified());
            waiting.as_mut().enable();
            let work = self.work();
            if work.pending_releases > 0 && work.owned == 0 && work.working_rows == 0 {
                return;
            }
            waiting.await;
        }
    }

    /// Resolves after leases released, waiters ended and working state cleared.
    pub async fn suspended(&self, revision: u64) {
        loop {
            let mut waiting = std::pin::pin!(self.progress.notified());
            waiting.as_mut().enable();
            if self.work().suspended.is_some_and(|seen| seen >= revision) {
                return;
            }
            waiting.await;
        }
    }

    fn update(&self, change: impl FnOnce(&mut TimelineWork)) {
        change(
            &mut self
                .work
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        self.progress.notify_waiters();
    }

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

/// A per-watch candidate gate; demand changes and cancellation release its task.
#[cfg(feature = "probe")]
pub struct BuildGate {
    entered: std::sync::atomic::AtomicBool,
    reached: tokio::sync::Notify,
    proceed: tokio::sync::Semaphore,
}
#[cfg(feature = "probe")]
impl Default for BuildGate {
    fn default() -> Self {
        Self {
            entered: std::sync::atomic::AtomicBool::new(false),
            reached: tokio::sync::Notify::new(),
            proceed: tokio::sync::Semaphore::new(0),
        }
    }
}
#[cfg(feature = "probe")]
impl BuildGate {
    /// Waits until a complete candidate is held before publication.
    pub async fn entered(&self) {
        loop {
            let mut waiting = std::pin::pin!(self.reached.notified());
            waiting.as_mut().enable();
            if self.entered.load(std::sync::atomic::Ordering::Acquire) {
                return;
            }
            waiting.await;
        }
    }
    /// Allows publication if the candidate's demand is still current.
    pub fn release(&self) {
        self.proceed.add_permits(1);
    }
}

/// A session the task follows.
struct Followed {
    lease: TimelineLease,
    /// The spans the layout was last built from.
    spans: Arc<SessionTimeline>,
    waiter: CancellationToken,
    join: tokio::task::JoinHandle<()>,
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
    closing: Vec<tokio::sync::oneshot::Receiver<()>>,
    joining: Vec<tokio::task::JoinHandle<()>>,
    #[cfg(feature = "probe")]
    probe: TimelineProbe,
}

async fn run(
    hub: TimelineHub,
    tasks: TaskTracker,
    root: SessionKey,
    slot: Slot<TimelineSnap>,
    mut asked: watch::Receiver<Demand>,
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
        closing: Vec::new(),
        joining: Vec::new(),
        #[cfg(feature = "probe")]
        probe: probe.clone(),
    };
    let mut interval = None;
    loop {
        if cancel.is_cancelled() {
            break;
        }
        let demand = *asked.borrow_and_update();
        if !demand.active || interval != Some(demand.revision) {
            task.suspend().await;
            interval = None;
            // all interval waiters ended before replacing their channel.
            let (changed, fresh) = mpsc::unbounded_channel();
            task.changed = changed;
            wakes = fresh;
            if cancel.is_cancelled() {
                break;
            }
            if *asked.borrow() != demand {
                continue;
            }
            if !demand.active {
                #[cfg(feature = "probe")]
                probe.update(|work| work.suspended = Some(demand.revision));
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => break,
                    changed = asked.changed() => if changed.is_err() { break; },
                }
                continue;
            }
            #[cfg(feature = "probe")]
            probe.update(|work| work.suspended = None);
            task.details = demand.details;
            if !task.follow(&root) {
                break;
            }
            interval = Some(demand.revision);
        }
        // never build under a demand read guard; a newer revision can
        // invalidate the synchronous build before it is published.
        if *asked.borrow() != demand {
            continue;
        }
        if let Some(snap) = task.sync(&slot.load()) {
            #[cfg(feature = "probe")]
            if !probe.pass_build_gate(&asked, &cancel).await {
                continue;
            }
            if cancel.is_cancelled() || *asked.borrow() != demand {
                continue;
            }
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
            changed = asked.changed() => if changed.is_err() { break; },
            () = activation(&mut task.followed) => {},
            () = completed(&mut task.closing, &mut task.joining) => {},
            Some(()) = wakes.recv() => { while wakes.try_recv().is_ok() {} }
        }
    }
    task.suspend().await;
}

async fn completed(
    closing: &mut Vec<tokio::sync::oneshot::Receiver<()>>,
    joining: &mut Vec<tokio::task::JoinHandle<()>>,
) {
    std::future::poll_fn(|cx| {
        let mut received = false;
        let mut at = 0;
        while at < closing.len() {
            if std::pin::Pin::new(&mut closing[at]).poll(cx).is_ready() {
                closing.swap_remove(at);
                received = true;
            } else {
                at += 1;
            }
        }
        let mut at = 0;
        while at < joining.len() {
            if std::pin::Pin::new(&mut joining[at]).poll(cx).is_ready() {
                drop(joining.swap_remove(at));
                received = true;
            } else {
                at += 1;
            }
        }
        if received {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    })
    .await;
}

/// Each receiver stays in its lease so release closes it before enqueueing.
async fn activation(followed: &mut [Followed]) {
    std::future::poll_fn(|cx| {
        let mut received = false;
        for followed in &mut *followed {
            if let Some(reply) = &mut followed.lease.activation
                && let std::task::Poll::Ready(result) = std::pin::Pin::new(reply).poll(cx)
            {
                followed.lease.activation.take();
                followed.lease.acquired = result.ok();
                received = true;
            }
        }
        if received {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    })
    .await;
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
        let own = &self.0.first()?.lease.key.machine;
        let machine = if machine.is_empty() { &**own } else { machine };
        self.0
            .iter()
            .skip(1)
            .find(|f| *f.lease.key.machine == *machine && *f.lease.key.id == *id)
            .map(|f| &*f.spans)
    }
}

impl Task {
    async fn suspend(&mut self) {
        for followed in &self.followed {
            followed.waiter.cancel();
        }
        // queue every release before waiting for any owner's receipt.
        for followed in std::mem::take(&mut self.followed) {
            self.release(followed);
        }
        for waiter in self.joining.drain(..) {
            let _ = waiter.await;
        }
        self.layout.clear();
        #[cfg(feature = "probe")]
        self.probe.update(|work| {
            work.working_rows = 0;
            work.pending_releases = self.closing.len();
        });
        self.kids = ChildKeys::default();
        self.built = false;
        self.ready = false;
        for closed in self.closing.drain(..) {
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => break,
                _ = closed => {},
            }
        }
        #[cfg(feature = "probe")]
        self.probe.update(|work| work.pending_releases = 0);
    }

    fn release(&mut self, followed: Followed) {
        followed.waiter.cancel();
        #[cfg(feature = "probe")]
        self.probe.update(|work| work.owned -= 1);
        self.closing.push(followed.lease.release());
        self.joining.push(followed.join);
    }

    /// Follows `key` with its spans kept, and wakes the task at each of
    /// its publishes. False when the hub is gone.
    fn follow(&mut self, key: &SessionKey) -> bool {
        let Some(lease) = self.hub.open_timeline(key) else {
            return false;
        };
        let slot = &lease.slot;
        let waiter = self.cancel.child_token();
        let (watch, stop, tx) = (slot.clone(), waiter.clone(), self.changed.clone());
        // the generation before the task's first read of the slot: a
        // publish after it wakes the task, even one that comes before the
        // waiter first runs
        let mut seen = slot.generation();
        #[cfg(feature = "probe")]
        let gate = held(&key.id);
        let waiting = async move {
            #[cfg(feature = "probe")]
            if let Some(gate) = gate {
                tokio::select! {
                    () = stop.cancelled() => return,
                    _ = gate.acquire() => {},
                }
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
        };
        #[cfg(feature = "probe")]
        let waiting = self.probe.tasks.track_future(waiting);
        let join = self.tasks.spawn_on(waiting, &self.handle);
        #[cfg(feature = "probe")]
        self.probe.update(|work| work.owned += 1);
        self.followed.push(Followed {
            lease,
            spans: super::unwatched(),
            waiter,
            join,
        });
        true
    }

    /// Follows the children the session's subagent calls name while
    /// details are on and releases the others; returns a new layout when
    /// anything it is built from changed.
    fn sync(&mut self, previous: &TimelineSnap) -> Option<TimelineSnap> {
        let first = self.followed.first()?;
        let root = first.lease.slot.load();
        if !first.lease.qualifies(&root) {
            for followed in self.followed.drain(1..).collect::<Vec<_>>() {
                self.release(followed);
            }
            self.kids = ChildKeys::default();
            self.built = false;
            self.ready = false;
            return self.layout.waiting(previous);
        }
        let wanted: Vec<SessionKey> = if self.details {
            self.kids
                .of(&root.timeline, &self.followed[0].lease.key)
                .to_vec()
        } else {
            Vec::new()
        };
        let mut dirty = !self.built;
        let before = self.followed.len();
        let mut at = 1;
        while at < self.followed.len() {
            if wanted.contains(&self.followed[at].lease.key) {
                at += 1;
            } else {
                let gone = self.followed.remove(at);
                self.release(gone);
            }
        }
        dirty |= self.followed.len() != before;
        for key in wanted {
            if !self.followed.iter().any(|f| f.lease.key == key) {
                if !self.follow(&key) {
                    return None;
                }
                dirty = true;
            }
        }
        let mut ready = true;
        for (n, followed) in self.followed.iter_mut().enumerate() {
            let snap = if n == 0 {
                Arc::clone(&root)
            } else {
                followed.lease.slot.load()
            };
            let qualified = followed.lease.qualifies(&snap);
            ready &= qualified && snap.timeline_provenance.is_some_and(|p| p.replay_complete);
            let spans = if qualified {
                Arc::clone(&snap.timeline)
            } else {
                super::unwatched()
            };
            if !Arc::ptr_eq(&followed.spans, &spans) {
                followed.spans = spans;
                dirty = true;
            }
        }
        dirty |= ready != self.ready;
        self.ready = ready;
        if !dirty {
            return None;
        }
        self.built = true;
        let spans = Arc::clone(&self.followed[0].spans);
        let kids = Kids(&self.followed);
        let snap = self
            .layout
            .build(&spans, &kids, self.details, ready, Some(previous));
        #[cfg(feature = "probe")]
        self.probe.update(|work| {
            work.builds += 1;
            work.working_rows = snap.row_count();
            work.indexed_spans += snap.index_build.rebuilt_spans;
        });
        Some(snap)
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
