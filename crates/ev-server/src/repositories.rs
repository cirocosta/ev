//! Bounded display-only origin refresh. Managed session identities stay durable.
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long an origin stays cached before a listing reads it again.
const REFRESH: Duration = Duration::from_secs(300);
/// How many origins are kept before those no longer listed are dropped.
const KEEP: usize = 1024;
/// The most origins kept, whatever is listed.
const LIMIT: usize = 1 << 16;

#[derive(Default)]
pub(crate) struct Cache(Mutex<HashMap<String, (Instant, String)>>);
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
        Origins(
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    /// Reads the origins of the infos' cwds that are due, at most 16 at
    /// a time. Returns when the next decoration of the same infos may
    /// differ: once an origin is due, or now when some were left for a
    /// later one.
    pub fn refresh<'a>(&self, infos: impl Iterator<Item = &'a Value> + Clone) -> Option<Instant> {
        let mut cache = self.origins().0;
        // borrowed: tens of thousands of sessions share a few cwds.
        let mut unique = HashSet::new();
        let mut due = infos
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
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let deferred = due.len() > 16;
        due.truncate(16);
        // git runs unlocked: a slow one must not hold up the readers of
        // other sessions' origins. a due origin counts as read from here,
        // so the readers that arrive meanwhile show it as it was rather
        // than each starting a git of their own.
        let claimed = Instant::now();
        for cwd in &due {
            if let Some((at, _)) = cache.get_mut(cwd) {
                *at = claimed;
            }
        }
        drop(cache);
        let handle = tokio::runtime::Handle::current();
        let refreshed = std::thread::scope(|scope| {
            let workers = due
                .iter()
                .map(|cwd| {
                    let handle = &handle;
                    scope.spawn(move || {
                        let _entered = handle.enter();
                        let bytes = crate::files::git_with_timeout(
                            cwd,
                            &["config", "--get", "remote.origin.url"],
                            Duration::from_secs(2),
                        );
                        let repo = bytes
                            .ok()
                            .and_then(|bytes| String::from_utf8(bytes).ok())
                            .map(|value| crate::host::normalize_origin(value.trim()))
                            .unwrap_or_default();
                        (cwd.clone(), repo)
                    })
                })
                .collect::<Vec<_>>();
            workers
                .into_iter()
                .filter_map(|worker| worker.join().ok())
                .collect::<Vec<_>>()
        });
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
        for (cwd, repo) in refreshed {
            if cache.len() >= LIMIT && !cache.contains_key(&cwd) {
                let oldest = cache
                    .iter()
                    .min_by_key(|(_, (at, _))| *at)
                    .map(|(cwd, _)| cwd.clone());
                if let Some(oldest) = oldest {
                    cache.remove(&oldest);
                }
            }
            cache.insert(cwd, (Instant::now(), repo));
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
}
/// The cached origins, held for a listing.
pub(crate) struct Origins<'a>(std::sync::MutexGuard<'a, HashMap<String, (Instant, String)>>);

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
