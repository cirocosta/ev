//! One bounded slow-loader lane, sharing the normal image table and budgets.

use std::sync::Arc;

#[cfg(test)]
use super::{AtomicUsize, Ordering};
use super::{Entry, ImageKey, ImageStore, Job, Kind, LoadCtx, Pixels, Shared};

const PENDING: usize = 32;
pub(super) const BUSY: &str = "Image loader is busy";
pub(super) const UNAVAILABLE: &str = "Image loader is unavailable";
pub(super) const CONFLICT: &str = "Image key uses a different loader class";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Class {
    Normal,
    Isolated,
}

impl Shared {
    /// The caller holds the table lock; startup and queue admission are
    /// serialized so no other isolated job can precede a failed spawn.
    pub(super) fn start_isolated(
        self: &Arc<Self>,
        entry: &mut Entry,
        key: ImageKey,
    ) -> Result<(), &'static str> {
        let mut queue = self.queue.lock();
        let reason = if queue.shutdown {
            Some(UNAVAILABLE)
        } else if queue.isolated.len() >= PENDING {
            Some(BUSY)
        } else if !queue.isolated_started && self.spawn_isolated().is_err() {
            Some(UNAVAILABLE)
        } else {
            None
        };
        if let Some(reason) = reason {
            entry.kind = Kind::Failed;
            entry.failed = Some(reason.into());
            entry.loader = None;
            return Err(reason);
        }
        queue.isolated_started = true;
        entry.kind = Kind::Loading;
        queue.isolated.push_back(Job {
            key,
            class: entry.class,
            incarnation: entry.incarnation,
        });
        drop(queue);
        self.isolated_work.notify_one();
        Ok(())
    }

    fn spawn_isolated(self: &Arc<Self>) -> std::io::Result<()> {
        #[cfg(test)]
        if self.fail_isolated_spawn.load(Ordering::Relaxed) {
            return Err(std::io::Error::other("test spawn failure"));
        }
        let shared = Arc::clone(self);
        std::thread::Builder::new()
            .name("ev-image-isolated".into())
            .spawn(move || shared.work_loop(Class::Isolated))
            .map(|_| ())
    }

    #[cfg(test)]
    pub(super) fn waiting(&self, class: Class) -> &AtomicUsize {
        match class {
            Class::Normal => &self.waiting_normal,
            Class::Isolated => &self.waiting_isolated,
        }
    }
}

impl ImageStore {
    /// Starts a loader on a separate lazy worker. It cannot occupy a normal
    /// image worker. Initial loads and eviction reloads use the same FIFO,
    /// bounded to 32 waiting keys and one running job per store.
    ///
    /// Rejection records a terminal failed state and wakes the application;
    /// it does not retry or move work to the normal pool. A key already in
    /// the normal class is left unchanged and returns an error. An existing
    /// isolated key is unchanged, including an earlier terminal failure.
    pub fn request_isolated(
        &self,
        key: ImageKey,
        loader: impl Fn(&LoadCtx<'_>) -> Result<Pixels, String> + Send + Sync + 'static,
    ) -> Result<(), &'static str> {
        self.begin(key, None, Arc::new(loader), true, Class::Isolated)
    }
}
