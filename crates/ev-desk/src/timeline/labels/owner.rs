//! one owned blocking glyph job, one latest request and one coalesced hint.

use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

use ev_host::Waker;
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::protocol::Identity;
use super::{Kit, Label, build};
use crate::wiring::{Inbox, Mail};

#[derive(Clone)]
pub(super) struct Intent {
    pub epoch: u64,
    pub active: bool,
    pub identity: Option<Identity>,
    pub words: Option<Words>,
}

#[derive(Clone)]
pub(super) struct Words {
    pub keys: Arc<[Arc<str>]>,
    pub missing: Arc<[Arc<str>]>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Control {
    epoch: u64,
    active: bool,
    identity: Option<Identity>,
}

impl Intent {
    fn control(&self) -> Control {
        Control {
            epoch: self.epoch,
            active: self.active,
            identity: self.identity,
        }
    }
    pub fn inactive(epoch: u64) -> Self {
        Self::waiting(epoch, false)
    }

    pub fn waiting(epoch: u64, active: bool) -> Self {
        Self {
            epoch,
            active,
            identity: None,
            words: None,
        }
    }
}

pub(super) enum Answer {
    Built(Identity, Vec<(Arc<str>, Label)>),
    AtlasChanged(Identity),
    Failed(Identity),
}

impl Answer {
    fn identity(&self) -> Identity {
        match self {
            Self::Built(identity, _) | Self::AtlasChanged(identity) | Self::Failed(identity) => {
                *identity
            }
        }
    }
}

#[derive(Default)]
struct Permit {
    identity: Option<Identity>,
    latest: Option<Answer>,
    hinted: bool,
    available: bool,
    cancel: Option<CancellationToken>,
    closed: Option<u64>,
    final_joined: bool,
}

pub(super) struct Shared {
    permit: Mutex<Permit>,
    pub cancel: CancellationToken,
    pub tasks: TaskTracker,
    root: OnceLock<CancellationToken>,
    progress: Notify,
    #[cfg(feature = "probe")]
    pub probe: super::probe::Probe,
}

impl Shared {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            permit: Mutex::new(Permit::default()),
            cancel: CancellationToken::new(),
            tasks: TaskTracker::new(),
            root: OnceLock::new(),
            progress: Notify::new(),
            #[cfg(feature = "probe")]
            probe: super::probe::Probe::default(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Permit> {
        self.permit
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn root(&self, cancel: CancellationToken) {
        assert!(self.root.set(cancel).is_ok(), "one runtime root per owner");
    }

    /// no payload is destroyed under this lock or on the hiding UI thread.
    pub fn admit(&self, active: bool, identity: Option<Identity>) {
        let identity = identity.filter(|_| active);
        let mut permit = self.lock();
        if (!active || permit.identity != identity)
            && let Some(cancel) = &permit.cancel
        {
            cancel.cancel();
        }
        permit.identity = identity;
        permit.available = false;
    }

    pub fn take(&self) -> Option<Answer> {
        let mut permit = self.lock();
        if permit.identity.is_none() || !permit.available {
            return None;
        }
        permit.available = false;
        if permit
            .latest
            .as_ref()
            .is_some_and(|answer| Some(answer.identity()) == permit.identity)
        {
            permit.latest.take()
        } else {
            None
        }
    }

    /// validation and the complete Inbox push+waker form one posting turn.
    fn post(
        self: &Arc<Self>,
        answer: Answer,
        root: &CancellationToken,
        job: &CancellationToken,
        inbox: &Inbox,
        waker: &Waker,
    ) {
        let mut permit = self.lock();
        if permit.identity != Some(answer.identity())
            || root.is_cancelled()
            || self.cancel.is_cancelled()
            || job.is_cancelled()
        {
            drop(permit);
            return;
        }
        let previous = permit.latest.replace(answer);
        if !permit.hinted {
            permit.hinted = true;
            inbox.push(Mail::TimelineLabels(Hint(Arc::downgrade(self))), waker);
        }
        drop(permit);
        drop(previous);
        #[cfg(feature = "probe")]
        self.probe.update(|work| work.posts += 1);
    }

    fn clear(&self, closed: Option<u64>) {
        let old = {
            let mut permit = self.lock();
            permit.cancel = None;
            permit.available = false;
            permit.latest.take()
        };
        drop(old);
        if let Some(epoch) = closed {
            self.lock().closed = Some(epoch);
            self.progress.notify_waiters();
        }
    }

    fn discard_obsolete(&self, identity: Option<Identity>) {
        let old = {
            let mut permit = self.lock();
            if permit
                .latest
                .as_ref()
                .is_some_and(|answer| Some(answer.identity()) != identity)
            {
                permit.latest.take()
            } else {
                None
            }
        };
        drop(old);
    }

    #[cfg(feature = "probe")]
    pub async fn closed(&self, epoch: u64) {
        loop {
            let mut wait = std::pin::pin!(self.progress.notified());
            wait.as_mut().enable();
            if self.lock().closed.is_some_and(|closed| closed >= epoch) {
                return;
            }
            wait.await;
        }
    }

    #[cfg(feature = "probe")]
    pub async fn stopped(&self) {
        self.tasks.wait().await;
        assert!(
            self.lock().final_joined,
            "runtime ended without an actual join"
        );
    }
}

/// mail contains no glyph payload and never keeps its departed owner alive.
#[derive(Clone)]
pub struct Hint(Weak<Shared>);

impl Hint {
    #[cfg(feature = "probe")]
    pub(crate) fn dead() -> Self {
        Self(Arc::downgrade(&Shared::new()))
    }

    /// called outside Inbox's lock, before deciding whether to render.
    pub(crate) fn dispatch(&self) -> bool {
        let Some(shared) = self.0.upgrade() else {
            return false;
        };
        let mut permit = shared.lock();
        permit.hinted = false;
        let current = !shared.cancel.is_cancelled()
            && !shared
                .root
                .get()
                .is_some_and(CancellationToken::is_cancelled)
            && permit
                .latest
                .as_ref()
                .is_some_and(|answer| Some(answer.identity()) == permit.identity);
        permit.available = current;
        #[cfg(feature = "probe")]
        shared.probe.update(|work| work.hints += 1);
        current
    }
}

impl std::fmt::Debug for Hint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("TimelineLabels")
            .field(&self.0.as_ptr())
            .finish()
    }
}

impl PartialEq for Hint {
    fn eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.0, &other.0)
    }
}

struct Running {
    identity: Identity,
    cancel: CancellationToken,
    join: JoinHandle<()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

async fn join(job: &mut Option<Running>, shared: &Shared) -> Option<Identity> {
    let mut failed = None;
    if let Some(running) = job {
        if (&mut running.join).await.is_err() {
            failed = Some(running.identity);
        }
        #[cfg(feature = "probe")]
        shared.probe.update(|work| {
            work.active -= 1;
            work.joined += 1;
        });
    }
    job.take();
    shared.lock().cancel = None;
    failed
}

pub(super) async fn run(
    kit: Kit,
    shared: Arc<Shared>,
    mut asked: watch::Receiver<Intent>,
    root: CancellationToken,
) {
    let kit = Arc::new(kit);
    let mut epoch = None;
    let mut job: Option<Running> = None;
    let mut finished = None;
    let mut failure = None;
    loop {
        if root.is_cancelled() || shared.cancel.is_cancelled() {
            break;
        }
        // no key descriptor is retained across a cancellation/join wait.
        let control = asked.borrow_and_update().control();
        shared.discard_obsolete(control.identity);
        #[cfg(feature = "probe")]
        shared.probe.update(|work| {
            work.epoch = control.epoch;
            work.ticket = control.identity.map(|identity| identity.ticket);
            work.closing = !control.active;
        });
        if !control.active || epoch != Some(control.epoch) {
            if let Some(job) = &job {
                job.cancel.cancel();
            }
            let _ = join(&mut job, &shared).await;
            shared.clear(Some(if control.active {
                control.epoch.saturating_sub(1)
            } else {
                control.epoch
            }));
            epoch = Some(control.epoch);
            finished = None;
            if !control.active {
                tokio::select! {
                    biased;
                    () = root.cancelled() => break,
                    () = shared.cancel.cancelled() => break,
                    changed = asked.changed() => if changed.is_err() { break; },
                }
            }
            continue;
        }
        if let Some(running) = &job
            && Some(running.identity) != control.identity
        {
            running.cancel.cancel();
            let _ = join(&mut job, &shared).await;
            shared.clear(None);
            continue;
        }
        if let Some(identity) = failure.take()
            && control.identity == Some(identity)
        {
            shared.post(
                Answer::Failed(identity),
                &root,
                &shared.cancel,
                &kit.inbox,
                &kit.waker,
            );
        }
        if let Some(identity) = control.identity
            && job.is_none()
            && finished != Some(identity)
        {
            let intent = asked.borrow().clone();
            if intent.control() != control {
                continue;
            }
            finished = Some(identity);
            if intent.words.is_some() {
                job = Some(start(&kit, &shared, intent, &root));
            }
        }
        let running = job.is_some();
        tokio::select! {
            biased;
            () = root.cancelled() => break,
            () = shared.cancel.cancelled() => break,
            changed = asked.changed() => if changed.is_err() { break; },
            result = join(&mut job, &shared), if running => failure = result,
        }
    }
    #[cfg(feature = "probe")]
    shared.probe.update(|work| work.closing = true);
    if let Some(job) = &job {
        job.cancel.cancel();
    }
    let _ = join(&mut job, &shared).await;
    shared.clear(None);
    shared.lock().final_joined = true;
}

fn start(
    kit: &Arc<Kit>,
    service: &Arc<Shared>,
    intent: Intent,
    root: &CancellationToken,
) -> Running {
    let identity = intent.identity.expect("active glyph request");
    let cancel = service.cancel.child_token();
    service.lock().cancel = Some(cancel.clone());
    let (kit, shared, root, stop) = (
        Arc::clone(kit),
        Arc::clone(service),
        root.clone(),
        cancel.clone(),
    );
    #[cfg(feature = "probe")]
    shared.probe.update(|work| {
        work.jobs += 1;
        work.active += 1;
        work.peak_active = work.peak_active.max(work.active);
    });
    let join = tokio::task::spawn_blocking(move || {
        #[cfg(feature = "probe")]
        let completed = shared.probe.native_completion();
        run_native(kit, intent, stop, root, shared);
        // run_native consumes its inputs before this completion,
        // including when unwinding through its stack.
        #[cfg(feature = "probe")]
        drop(completed);
    });
    Running {
        identity,
        cancel,
        join,
    }
}

fn run_native(
    kit: Arc<Kit>,
    intent: Intent,
    stop: CancellationToken,
    root: CancellationToken,
    shared: Arc<Shared>,
) {
    let answer = build(
        &kit,
        &intent,
        &stop,
        &root,
        #[cfg(feature = "probe")]
        &shared,
    );
    if let Some(answer) = answer {
        shared.post(answer, &root, &stop, &kit.inbox, &kit.waker);
    }
    drop((kit, intent, stop, root, shared));
}
