//! Image registrations owned by the prepared chunks that can draw them.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};

use super::{Class, Entry, Handle, ImageKey, ImageStore, Kind, LoadCtx, Pixels};

pub(super) const OWNERSHIP_CONFLICT: &str = "Image key uses a different registration lifetime";

/// Keeps one shared image registration reloadable. The last owner removes
/// the registration, while a worker or GPU frame can finish with its own
/// loader or pixel handle.
#[must_use]
pub struct ImageRegistration {
    handle: Weak<Handle>,
    key: ImageKey,
    incarnation: u64,
}

impl ImageRegistration {
    pub fn key(&self) -> ImageKey {
        self.key
    }

    /// Arms a row's watch after the application recorded it, and reports an
    /// earlier failure if the worker finished before that record was ready.
    pub fn watch_failure(&self) {
        let Some(handle) = self.handle.upgrade() else {
            return;
        };
        let failed = {
            let mut table = handle.shared.table.write();
            let Some(entry) = table.map.get_mut(&self.key) else {
                return;
            };
            if entry.incarnation != self.incarnation {
                return;
            }
            entry.watched = true;
            entry.scoped_watched = true;
            let failed = entry.kind == Kind::Failed;
            if failed {
                table.changed_watched(self.key);
            }
            failed
        };
        if failed {
            handle.shared.notify();
        }
    }

    /// Retains a ready registration for deferred retirement, or releases it
    /// immediately. Classification and release share the publication lock.
    pub fn retain_ready(&mut self) -> bool {
        if self.release(true) {
            return true;
        }
        self.handle = Weak::new();
        false
    }

    // Returns true only if the registration was kept.
    fn release(&self, keep_ready: bool) -> bool {
        let Some(handle) = self.handle.upgrade() else {
            return false;
        };
        let (removed, notify) = {
            let mut table = handle.shared.table.write();
            let Some(entry) = table.map.get_mut(&self.key) else {
                return false;
            };
            if entry.incarnation != self.incarnation {
                return false;
            }
            if keep_ready && entry.kind == Kind::Ready {
                return true;
            }
            entry.owners -= 1;
            if entry.owners != 0 {
                return false;
            }
            let notify = entry.scoped_watched;
            let loading = entry.kind == Kind::Loading;
            if notify {
                // A watcher can discard its notes even if a load never
                // completed with this registration still present.
                table.changed.push(self.key);
            }
            // retire queued work with its final owner, not just its pixels. running
            // loaders retain their own handles and incarnation validation.
            if loading {
                let mut queue = handle.shared.queue.lock();
                #[cfg(test)]
                {
                    queue.scoped_retire_visits += queue.jobs.len();
                }
                queue
                    .jobs
                    .retain(|job| job.key != self.key || job.incarnation != self.incarnation);
            }
            (table.remove(self.key), notify)
        };
        drop(removed);
        if notify {
            handle.shared.notify();
        }
        false
    }
}

impl Drop for ImageRegistration {
    fn drop(&mut self) {
        self.release(false);
    }
}

impl ImageStore {
    /// Advances whenever a scoped image becomes ready, including after
    /// eviction. An application can request a frame without preparing rows.
    pub fn scoped_ready_generation(&self) -> u64 {
        self.shared().scoped_ready.load(Ordering::Acquire)
    }

    /// Registers a reloadable image until the last returned owner drops.
    /// Other owners of the same key share its loader, pixels, and workers.
    /// As with `register`, a draw or explicit demand starts the load.
    ///
    /// A key with a persistent registration cannot share a scoped owner.
    pub fn register_scoped(
        &self,
        key: ImageKey,
        size: Option<(u32, u32)>,
        loader: impl Fn(&LoadCtx<'_>) -> Result<Pixels, String> + Send + Sync + 'static,
    ) -> Result<ImageRegistration, &'static str> {
        let shared = self.shared();
        let mut table = shared.table.write();
        let incarnation = if let Some(entry) = table.map.get_mut(&key) {
            if entry.owners == 0 {
                return Err(OWNERSHIP_CONFLICT);
            }
            entry.owners = entry.owners.checked_add(1).expect("image owners exhausted");
            if entry.size.is_none() {
                entry.size = size;
            }
            entry.incarnation
        } else {
            let incarnation = table.incarnation();
            let mut entry = Entry::new(
                Kind::Idle,
                Some(Arc::new(loader)),
                shared.now(),
                incarnation,
                Class::Normal,
            );
            entry.size = size;
            entry.owners = 1;
            table.map.insert(key, entry);
            incarnation
        };
        Ok(ImageRegistration {
            handle: Arc::downgrade(&self.handle),
            key,
            incarnation,
        })
    }
}
