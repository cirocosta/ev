//! Bounded display-only origin refresh. Managed session identities stay durable.
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How long an origin stays cached before a listing reads it again.
const REFRESH: Duration = Duration::from_secs(300);
/// How many origins are kept before those no longer listed are dropped.
const KEEP: usize = 1024;
/// The most origins kept, whatever is listed.
const LIMIT: usize = 1 << 16;

#[derive(Default)]
pub(crate) struct Cache(
    Mutex<HashMap<String, (Instant, String)>>,
    // directories never read whose first read is running: their readers
    // wait for it rather than each starting a git of their own.
    Mutex<HashSet<String>>,
    Condvar,
);
/// The first read of a directory. Dropping it, once the origin is in or
/// the read unwound, lets that directory's readers go.
struct Claim<'a>(&'a Cache, String);
impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.0.cold().remove(&self.1);
        self.0.2.notify_all();
    }
}
impl Cache {
    #[cfg(test)]
    /// Set each info's `repo` from its cwd's origin. Returns when the
    /// next decoration of the same infos may differ: once an origin is
    /// due, or now when some were left for a later one.
    pub fn decorate(&self, infos: &mut [Value]) -> Option<Instant> {
        let next = self.refresh(infos.iter());
        let cache = self.origins().0;
        for info in infos
            .iter_mut()
            .filter(|info| !info["workspace"].is_object())
        {
            if let Some((_, repo)) = info["cwd"].as_str().and_then(|cwd| cache.get(cwd)) {
                info["repo"] = serde_json::json!(repo);
            }
        }
        next
    }

    /// The origins as cached now, for one listing to read under one lock.
    pub fn origins(&self) -> Origins<'_> {
        Origins(self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn cold(&self) -> MutexGuard<'_, HashSet<String>> {
        self.1.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads the origins of the infos' cwds that are due, at most 16 at
    /// a time, and waits for another refresh's first read of a directory
    /// these infos name: up to that read's 2 s Git timeout, which the
    /// listing waits out holding its catalogue lock. Returns when the
    /// next decoration of the same infos may differ: once an origin is
    /// due, or now when some were left for a later one.
    pub fn refresh<'a>(&self, infos: impl Iterator<Item = &'a Value> + Clone) -> Option<Instant> {
        let handle = tokio::runtime::Handle::current();
        self.refresh_with(infos, |cwd| {
            let _entered = handle.enter();
            crate::files::git_with_timeout(
                cwd,
                &["config", "--get", "remote.origin.url"],
                Duration::from_secs(2),
            )
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .map(|value| crate::host::normalize_origin(value.trim()))
            .unwrap_or_default()
        })
    }

    /// [`Self::refresh`], reading an origin with `read`.
    fn refresh_with<'a>(
        &self,
        infos: impl Iterator<Item = &'a Value> + Clone,
        read: impl Fn(&str) -> String + Sync,
    ) -> Option<Instant> {
        let mut cache = self.origins().0;
        // borrowed: tens of thousands of sessions share a few cwds.
        let mut unique = HashSet::new();
        let due = infos
            .clone()
            .filter(|info| !info["workspace"].is_object())
            .filter_map(|info| info["cwd"].as_str())
            .filter(|cwd| !cwd.is_empty())
            .filter(|cwd| unique.insert(*cwd))
            .filter(|cwd| {
                cache
                    .get(*cwd)
                    .is_none_or(|(at, _)| at.elapsed() >= REFRESH)
            })
            .take(17)
            .collect::<Vec<_>>();
        let deferred = due.len() > 16;
        // git runs unlocked: a slow one must not hold up the readers of
        // other sessions' origins. a due origin counts as read from here,
        // so the readers that arrive meanwhile show it as it was rather
        // than each starting a git of their own; a directory never read
        // is claimed, and its readers wait for that one read.
        let claimed = Instant::now();
        let mut cold = self.cold();
        let mut awaited = Vec::new();
        let due = due
            .into_iter()
            .take(16)
            .filter_map(|cwd| {
                if let Some((at, _)) = cache.get_mut(cwd) {
                    *at = claimed;
                    Some((cwd, None))
                } else if cold.insert(cwd.to_owned()) {
                    Some((cwd, Some(Claim(self, cwd.to_owned()))))
                } else {
                    awaited.push(cwd);
                    None
                }
            })
            .collect::<Vec<_>>();
        drop(cold);
        drop(cache);
        // each read publishes its own origin: a reader waiting on a fast
        // directory must not wait out a slow one's timeout as well.
        std::thread::scope(|scope| {
            let workers = due
                .into_iter()
                .map(|(cwd, claim)| {
                    let read = &read;
                    scope.spawn(move || {
                        let repo = read(cwd);
                        self.publish(cwd, repo);
                        drop(claim);
                    })
                })
                .collect::<Vec<_>>();
            for worker in workers {
                // a read that panicked publishes nothing; its claim is gone.
                let _ = worker.join();
            }
        });
        // only after every claim of ours is released, so that two
        // refreshes claiming each other's directories cannot deadlock.
        let cold = self.cold();
        drop(
            self.2
                .wait_while(cold, |cold| awaited.iter().any(|cwd| cold.contains(*cwd)))
                .unwrap_or_else(PoisonError::into_inner),
        );
        let mut cache = self.origins().0;
        // evicting by count alone dropped origins the same listing still
        // showed once it spanned more directories than the count, and read
        // them again every time. an origin goes when these infos do not
        // name its directory and nothing has read it for two periods.
        if cache.len() >= KEEP {
            let listed: HashSet<&str> = infos
                .clone()
                .filter_map(|info| info["cwd"].as_str())
                .collect();
            cache
                .retain(|cwd, (at, _)| listed.contains(cwd.as_str()) || at.elapsed() < REFRESH * 2);
        }
        let mut next = deferred.then(Instant::now);
        for info in infos.filter(|info| !info["workspace"].is_object()) {
            if let Some((at, _)) = info["cwd"].as_str().and_then(|cwd| cache.get(cwd)) {
                let due = *at + REFRESH;
                next = Some(next.map_or(due, |next| next.min(due)));
            }
        }
        next
    }

    fn publish(&self, cwd: &str, repo: String) {
        let mut cache = self.origins().0;
        if cache.len() >= LIMIT && !cache.contains_key(cwd) {
            let oldest = cache
                .iter()
                .min_by_key(|(_, (at, _))| *at)
                .map(|(cwd, _)| cwd.clone());
            if let Some(oldest) = oldest {
                cache.remove(&oldest);
            }
        }
        cache.insert(cwd.to_owned(), (Instant::now(), repo));
    }
}
/// The cached origins, held for a listing.
pub(crate) struct Origins<'a>(MutexGuard<'a, HashMap<String, (Instant, String)>>);

impl Origins<'_> {
    /// The origin `decorate` gives `info`.
    pub fn of(&self, info: &Value) -> Option<&str> {
        self.read(info, Instant::now()).0
    }
    /// The origin of `info`, and whether its directory is due a read at
    /// `now`: it was never read, or not for `REFRESH`.
    pub fn read(&self, info: &Value, now: Instant) -> (Option<&str>, bool) {
        self.at(directory(info), now)
    }
    /// [`Self::read`] of the session whose [`directory`] is `cwd`.
    pub fn at(&self, cwd: Option<&str>, now: Instant) -> (Option<&str>, bool) {
        match cwd.map(|cwd| self.0.get(cwd)) {
            None => (None, false),
            Some(Some((at, repo))) => (Some(repo), now.saturating_duration_since(*at) >= REFRESH),
            Some(None) => (None, true),
        }
    }
}

/// The directory whose origin `info` shows; none for a managed workspace.
pub(crate) fn directory(info: &Value) -> Option<&str> {
    if info["workspace"].is_object() {
        return None;
    }
    info["cwd"].as_str().filter(|cwd| !cwd.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn refreshes_origin_after_expiry_without_changing_managed_identity() {
        let root = tempfile::tempdir().unwrap();
        for args in [
            &["init"][..],
            &["remote", "add", "origin", "https://example.com/a.git"],
        ] {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(root.path())
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        }
        let cache = Cache::default();
        let mut infos = vec![
            json!({"cwd":root.path(),"repo":"stale"}),
            json!({"cwd":root.path(),"repo":"durable","workspace":{}}),
        ];
        let handle = tokio::runtime::Handle::current();
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let _entered = handle.enter();
                    cache.decorate(&mut infos);
                })
                .join()
                .unwrap();
        });
        assert_eq!(infos[0]["repo"], "example.com/a");
        assert_eq!(infos[1]["repo"], "durable");
        assert!(
            std::process::Command::new("git")
                .args(["remote", "set-url", "origin", "https://example.com/b.git"])
                .current_dir(root.path())
                .output()
                .unwrap()
                .status
                .success()
        );
        cache.0.lock().unwrap().values_mut().for_each(|(at, _)| {
            *at = Instant::now()
                .checked_sub(Duration::from_secs(301))
                .unwrap();
        });
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let _entered = handle.enter();
                    cache.decorate(&mut infos);
                })
                .join()
                .unwrap();
        });
        assert_eq!(infos[0]["repo"], "example.com/b");
        assert_eq!(infos[1]["repo"], "durable");
    }
}

#[cfg(test)]
mod claims {
    use super::*;
    use serde_json::json;
    use std::sync::mpsc;

    #[test]
    fn a_held_first_read_holds_up_only_its_own_directory() {
        let cache = Cache::default();
        let [held, fast, sync] = ["/held", "/fast", "/sync"].map(|cwd| json!({"cwd": cwd}));
        let reads = Mutex::new(Vec::new());
        let (release, released) = mpsc::channel();
        let released = Mutex::new(released);
        let (fast_started, fast_reading) = mpsc::channel();
        let (sync_started, sync_reading) = mpsc::channel();
        let sync_reading = Mutex::new(sync_reading);
        let read = |cwd: &str| {
            reads.lock().unwrap().push(cwd.to_owned());
            match cwd {
                "/held" => {
                    let _ = released.lock().unwrap().recv();
                }
                "/fast" => {
                    fast_started.send(()).unwrap();
                    // reads start only once their refresh has decided
                    // about every directory, /fast included.
                    let sync = sync_reading.lock().unwrap();
                    let _ = sync.recv_timeout(Duration::from_secs(5));
                }
                _ => sync_started.send(()).unwrap(),
            }
            format!("example.com{cwd}")
        };
        let (shown, row) = mpsc::channel();
        std::thread::scope(|scope| {
            let batch = scope.spawn(|| cache.refresh_with([&held, &fast].into_iter(), read));
            fast_reading.recv_timeout(Duration::from_secs(5)).unwrap();
            scope.spawn(|| {
                cache.refresh_with([&fast, &sync].into_iter(), read);
                shown
                    .send(cache.origins().of(&fast).map(str::to_owned))
                    .unwrap();
            });
            let row = row.recv_timeout(Duration::from_secs(5));
            release.send(()).unwrap();
            batch.join().unwrap();
            assert_eq!(row.unwrap().as_deref(), Some("example.com/fast"));
        });
        let mut reads = reads.into_inner().unwrap();
        reads.sort();
        assert_eq!(reads, ["/fast", "/held", "/sync"]);
        assert_eq!(cache.origins().of(&held), Some("example.com/held"));
    }

    #[test]
    fn a_first_read_that_unwinds_leaves_its_directory_to_the_next() {
        let cache = Cache::default();
        let infos = [json!({"cwd": "/a"})];
        cache.refresh_with(infos.iter(), |_| panic!("synthetic read failure"));
        assert!(cache.cold().is_empty(), "no read holds the directory");
        cache.refresh_with(infos.iter(), str::to_owned);
        assert_eq!(cache.origins().of(&infos[0]), Some("/a"));
    }
}
