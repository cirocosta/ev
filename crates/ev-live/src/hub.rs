//! The runtime and the UI's handle to it.
//!
//! Contract: a [`Hub`] owns a small multi-thread runtime, the directory
//! task, and one follow (two tasks) per open session. The UI calls
//! `open` and `close` from its thread: they take a short lock that no
//! runtime task takes and spawn or cancel without waiting, so they never
//! block on the runtime. Every task runs under one tracker, so `close`
//! cancels a follow's tasks promptly and `shutdown` joins all of them.
//!
//! Limits: a session that is open keeps its follow; closed follows stay
//! for `retain_closed` closes (LRU) so a tab reopened soon shows at once.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use tokio::runtime::{Builder, Handle, Runtime};
use tokio::sync::mpsc::{self, Receiver};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::directory::{Directory, DirectorySnap, DirectoryUpdate, SessionKey};
use crate::pace::Pace;
use crate::session::{self, SessionSnap};
use crate::slot::{Slot, Wakes};
use crate::source::Source;
use crate::tree::Tree;

/// Batches in flight between a source and its folder: the back-pressure.
const CHANNEL: usize = 8;

/// How a hub runs.
#[derive(Clone, Debug)]
pub struct Config {
    /// Runtime worker threads.
    pub workers: usize,
    /// The least time between publishes of one slot while events arrive.
    pub publish_interval: Duration,
    /// Closed follows kept alive, newest first.
    pub retain_closed: usize,
}

impl Default for Config {
    fn default() -> Self {
        let cores = std::thread::available_parallelism().map_or(2, usize::from);
        Self {
            workers: (cores / 3).clamp(2, 4),
            publish_interval: Duration::from_millis(8),
            retain_closed: 4,
        }
    }
}

struct Entry {
    slot: Slot<SessionSnap>,
    cancel: CancellationToken,
    /// How many opens are not yet closed.
    opened: u32,
}

#[derive(Default)]
struct Follows {
    by_key: FxHashMap<SessionKey, Entry>,
    /// Closed follows, the oldest close first.
    closed: VecDeque<SessionKey>,
}

struct Inner {
    handle: Handle,
    source: Arc<dyn Source>,
    wakes: Wakes,
    config: Config,
    directory: Slot<DirectorySnap>,
    follows: Mutex<Follows>,
    tasks: TaskTracker,
    cancel: CancellationToken,
}

/// The runtime and the UI's handle to it.
pub struct Hub {
    runtime: Option<Runtime>,
    inner: Arc<Inner>,
}

impl Hub {
    /// Starts the runtime and the directory's follow. Slots wake the UI
    /// through `wakes` when they are watched.
    ///
    /// # Panics
    /// When the operating system refuses to start the runtime's threads.
    pub fn new(source: Arc<dyn Source>, wakes: Wakes, config: Config) -> Self {
        let runtime = Builder::new_multi_thread()
            .worker_threads(config.workers.max(1))
            .thread_name("ev-live")
            .enable_all()
            .build()
            .unwrap_or_else(|e| panic!("ev-live: cannot start the runtime: {e}"));
        let empty = DirectorySnap {
            rows: Tree::new(),
            running: 0,
            waiting: 0,
            total: 0,
            generation: 0,
        };
        let inner = Arc::new(Inner {
            handle: runtime.handle().clone(),
            source,
            directory: Slot::new(Arc::new(empty), &wakes),
            wakes,
            config,
            follows: Mutex::new(Follows::default()),
            tasks: TaskTracker::new(),
            cancel: CancellationToken::new(),
        });
        let (tx, rx) = mpsc::channel(CHANNEL);
        let watch = inner.source.watch(inner.cancel.clone(), tx);
        inner.tasks.spawn_on(watch, &inner.handle);
        inner.tasks.spawn_on(
            directory_task(
                rx,
                inner.directory.clone(),
                inner.cancel.clone(),
                inner.config.publish_interval,
            ),
            &inner.handle,
        );
        Self {
            runtime: Some(runtime),
            inner,
        }
    }

    /// The directory of every session.
    pub fn directory(&self) -> Slot<DirectorySnap> {
        self.inner.directory.clone()
    }

    /// The wakes the slots signal.
    pub fn wakes(&self) -> &Wakes {
        &self.inner.wakes
    }

    /// Runtime tasks alive: the directory's two, and two per follow.
    pub fn tasks(&self) -> usize {
        self.inner.tasks.len()
    }

    /// The slot of `session`, starting its follow if it has none. It
    /// returns at once, with a `Connecting` snapshot for a new follow.
    pub fn open(&self, session: SessionKey) -> Slot<SessionSnap> {
        let inner = &self.inner;
        let mut follows = inner.follows.lock();
        if let Some(entry) = follows.by_key.get_mut(&session) {
            entry.opened += 1;
            let slot = entry.slot.clone();
            // an open follow is not closed.
            follows.closed.retain(|key| *key != session);
            return slot;
        }
        let slot = Slot::new(
            Arc::new(SessionSnap::connecting(Arc::clone(&session.id))),
            &inner.wakes,
        );
        let cancel = inner.cancel.child_token();
        let (tx, rx) = mpsc::channel(CHANNEL);
        inner.tasks.spawn_on(
            inner.source.follow(session.clone(), 0, cancel.clone(), tx),
            &inner.handle,
        );
        inner.tasks.spawn_on(
            session::follow(
                Arc::clone(&session.id),
                rx,
                slot.clone(),
                cancel.clone(),
                inner.config.publish_interval,
            ),
            &inner.handle,
        );
        follows.by_key.insert(
            session,
            Entry {
                slot: slot.clone(),
                cancel,
                opened: 1,
            },
        );
        slot
    }

    /// Releases one open of `session`. When none is left the follow
    /// stays alive among the newest `retain_closed` closed ones; older
    /// ones are cancelled.
    pub fn close(&self, session: &SessionKey) {
        let mut follows = self.inner.follows.lock();
        let Some(entry) = follows.by_key.get_mut(session) else {
            return;
        };
        if entry.opened == 0 {
            return;
        }
        entry.opened -= 1;
        if entry.opened > 0 {
            return;
        }
        follows.closed.push_back(session.clone());
        while follows.closed.len() > self.inner.config.retain_closed {
            let Some(oldest) = follows.closed.pop_front() else {
                break;
            };
            if let Some(entry) = follows.by_key.remove(&oldest) {
                entry.cancel.cancel();
            }
        }
    }

    /// Cancels everything and waits for every task to end.
    pub fn shutdown(mut self) {
        self.inner.cancel.cancel();
        self.inner.tasks.close();
        if let Some(runtime) = self.runtime.take() {
            runtime.block_on(self.inner.tasks.wait());
            runtime.shutdown_timeout(Duration::from_secs(1));
        }
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        // a hub dropped without `shutdown` still stops its tasks.
        self.inner.cancel.cancel();
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// Owns the directory: applies what the source reports and publishes at
/// the paced rate.
async fn directory_task(
    mut updates: Receiver<DirectoryUpdate>,
    slot: Slot<DirectorySnap>,
    cancel: CancellationToken,
    interval: Duration,
) {
    let mut directory = Directory::new();
    let mut pace = Pace::new();
    let mut dirty = false;
    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            update = updates.recv() => {
                let Some(update) = update else {
                    if dirty {
                        slot.publish(directory.snapshot());
                    }
                    return;
                };
                // a listing is rare and whole, so it shows at once.
                let urgent = matches!(update, DirectoryUpdate::Listing(_));
                match update {
                    DirectoryUpdate::Listing(listing) => directory.relist(&listing),
                    DirectoryUpdate::Changes(changes) => directory.apply(&changes),
                }
                dirty = true;
                let now = Instant::now();
                if pace.changed(now, interval, urgent) {
                    slot.publish(directory.snapshot());
                    pace.published(now);
                    dirty = false;
                }
            }
            () = pace.fired() => {
                if dirty {
                    slot.publish(directory.snapshot());
                    pace.published(Instant::now());
                    dirty = false;
                }
            }
        }
    }
}
