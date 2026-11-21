//! The pools a server can run pods in, as `ev compute` lists them: each
//! pool's settings, whether a new pod could start there now, and how many
//! open sessions use it. Checks reach clusters and machines, so few run at
//! once, the whole listing has a deadline, and one run serves every caller
//! for a few seconds.
use super::Pods;
use super::pools::{self, Pool};
use crate::{Result, Value, lock, text};
use ev_protocol::ComputePool;
use ev_remote::compute::Pod;
use std::collections::BTreeSet;
use std::sync::{Arc, Condvar, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

/// The session ID the pod a listing checks is named after.
pub(crate) const CHECK_ID: &str = "compute-check";
/// How long one listing serves later callers.
const FRESH: Duration = Duration::from_secs(5);
/// How many checks may run at once, across listings.
const CHECKS: usize = 4;
/// How long a listing may take, whatever the number of pools; well under
/// the client's timeout.
const BUDGET: Duration = Duration::from_secs(12);

pub(crate) struct Listing {
    /// The last listing and when it was made; its owner covers a run, so
    /// callers share it.
    cache: Mutex<Option<(Instant, Vec<ComputePool>)>>,
    slots: Arc<Slots>,
    budget: Duration,
}

/// Checks running, counted until each really ends: one still running at
/// a listing's deadline keeps its slot, so a hung cluster cannot grow the
/// number running.
struct Slots {
    running: Mutex<usize>,
    freed: Condvar,
    limit: usize,
}

/// A slot a check holds while it runs; dropping it, even as the check's
/// thread unwinds from a panic, frees the slot.
struct Slot(Arc<Slots>);

impl Drop for Slot {
    fn drop(&mut self) {
        *lock(&self.0.running) -= 1;
        self.0.freed.notify_one();
    }
}

impl Slots {
    /// A free slot, waiting for one until `deadline`.
    fn acquire(self: &Arc<Self>, deadline: Instant) -> Option<Slot> {
        let mut running = lock(&self.running);
        while *running >= self.limit {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            running = self
                .freed
                .wait_timeout(running, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        *running += 1;
        Some(Slot(self.clone()))
    }
}

/// What a check's thread answers for pool `index`; a thread that ends
/// without answering, as by a panic, answers that the check failed.
struct Reply {
    index: usize,
    sender: Option<mpsc::Sender<(usize, std::result::Result<(), String>)>>,
}

impl Reply {
    fn send(mut self, checked: std::result::Result<(), String>) {
        if let Some(sender) = self.sender.take() {
            let _ = sender.send((self.index, checked));
        }
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if let Some(sender) = self.sender.take() {
            let _ = sender.send((self.index, Err("the check failed".into())));
        }
    }
}

impl Default for Listing {
    fn default() -> Self {
        Self::new(CHECKS, BUDGET)
    }
}

impl Listing {
    fn new(limit: usize, budget: Duration) -> Self {
        Self {
            cache: Mutex::new(None),
            slots: Arc::new(Slots {
                running: Mutex::new(0),
                freed: Condvar::new(),
                limit,
            }),
            budget,
        }
    }

    /// Every pool in the settings, sorted by name, with its open sessions
    /// counted. Only read sessions when a pool is named. `prepare` gives
    /// the pod a new session would check there. The last listing serves
    /// while it is fresh or when made after this call began, even for
    /// `refresh`.
    pub(crate) fn pools(
        &self,
        refresh: bool,
        pods: &Arc<dyn Pods>,
        read_settings: impl FnOnce() -> Result<Value>,
        read_sessions: impl FnOnce() -> Result<Vec<Value>>,
        prepare: impl Fn(&Pool) -> Result<Pod>,
    ) -> Result<Vec<ComputePool>> {
        let asked = Instant::now();
        let mut cache = lock(&self.cache);
        if let Some((made, listed)) = &*cache
            && (*made >= asked || !refresh && made.elapsed() < FRESH)
        {
            return Ok(listed.clone());
        }
        let settings = read_settings()?;
        let names = pools::names(&settings)?;
        if names.is_empty() {
            *cache = Some((Instant::now(), Vec::new()));
            return Ok(Vec::new());
        }
        let sessions = read_sessions()?;
        let mut entries = describe(&settings, names, &prepare);
        for summary in sessions
            .iter()
            .filter(|summary| summary["pod"].is_object() && text(summary, "status") != "closed")
        {
            if let Some(entry) = entries
                .iter_mut()
                .find(|entry| entry.listed.name == text(&summary["pod"], "pool"))
            {
                entry.listed.sessions += 1;
            }
        }
        self.check_all(pods, &mut entries);
        let listed: Vec<_> = entries.into_iter().map(|entry| entry.listed).collect();
        *cache = Some((Instant::now(), listed.clone()));
        Ok(listed)
    }

    /// Check each entry's pod by the listing's deadline: each on a thread
    /// of its own once a slot is free. A pool no slot freed for is not
    /// checked, and one whose check is still running has no answer.
    ///
    /// The threads are detached, and not joined at shutdown: a hung
    /// provider command cannot be interrupted through [`Pods::check`], and
    /// it ends within its own timeouts, freeing its slot.
    fn check_all(&self, pods: &Arc<dyn Pods>, entries: &mut [Entry]) {
        let deadline = Instant::now() + self.budget;
        let seconds = self.budget.as_secs_f32();
        let (sender, answers) = mpsc::channel();
        let mut waiting = 0;
        for (index, entry) in entries.iter_mut().enumerate() {
            let Some(target) = entry.target.take() else {
                continue;
            };
            let Some(slot) = self.slots.acquire(deadline) else {
                entry.listed.status =
                    format!("not checked within {seconds}s: earlier checks were still running");
                continue;
            };
            let reply = Reply {
                index,
                sender: Some(sender.clone()),
            };
            let pods = pods.clone();
            let started = std::thread::Builder::new()
                .name("ev-compute-check".into())
                .spawn(move || {
                    let _slot = slot;
                    reply.send(pods.check(&target));
                });
            entry.listed.status = match started {
                Ok(_) => {
                    waiting += 1;
                    format!("no answer within {seconds}s")
                }
                // the closure, and the slot with it, is dropped.
                Err(error) => format!("not checked: {error}"),
            };
        }
        drop(sender);
        while waiting > 0 {
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok((index, checked)) = answers.recv_timeout(left) else {
                break;
            };
            waiting -= 1;
            entries[index].listed.status = match checked {
                Ok(()) => "ok".into(),
                Err(error) => error,
            };
        }
    }
}

/// One pool being listed: what the listing says, and the pod to check
/// when its settings are valid.
struct Entry {
    listed: ComputePool,
    target: Option<Pod>,
}

/// Every pool in `settings`, sorted by name; an entry whose settings are
/// invalid says why in its status.
fn describe(
    settings: &Value,
    names: BTreeSet<String>,
    prepare: &dyn Fn(&Pool) -> Result<Pod>,
) -> Vec<Entry> {
    let mut entries = Vec::with_capacity(names.len());
    for name in names {
        let mut listed = ComputePool {
            name,
            ..ComputePool::default()
        };
        let pool = match pools::find(settings, &listed.name) {
            Ok(Some(pool)) => pool,
            Ok(None) => continue,
            Err(error) => {
                listed.status = error.message;
                entries.push(Entry {
                    listed,
                    target: None,
                });
                continue;
            }
        };
        listed.context.clone_from(&pool.context);
        listed.explicit = pool.explicit;
        listed.idle = pool.settings.idle.clone().unwrap_or_default();
        listed.labels.clone_from(&pool.labels);
        // the checks placing a pod makes before it reaches the cluster.
        let target = match pool.valid_provider() {
            Ok(provider) => {
                listed.provider = provider.into();
                listed.labels = pool.labels_with(provider);
                prepare(&pool)
                    .map_err(|error| listed.status = error.message)
                    .ok()
            }
            Err(error) => {
                listed.status = error;
                None
            }
        };
        entries.push(Entry { listed, target });
    }
    entries
}

#[cfg(test)]
mod tests;
