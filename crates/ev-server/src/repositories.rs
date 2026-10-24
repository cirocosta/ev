//! Bounded display-only origin refresh. Managed session identities stay durable.
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Cache(Mutex<HashMap<String, (Instant, String)>>);
impl Cache {
    pub fn decorate(&self, infos: &mut [Value]) {
        let mut cache = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut unique = BTreeSet::new();
        let due = infos
            .iter()
            .filter(|info| !info["workspace"].is_object())
            .filter_map(|info| info["cwd"].as_str())
            .filter(|cwd| !cwd.is_empty())
            .filter(|cwd| unique.insert((*cwd).to_owned()))
            .filter(|cwd| {
                cache
                    .get(*cwd)
                    .is_none_or(|(at, _)| at.elapsed() >= Duration::from_secs(300))
            })
            .take(16)
            .map(str::to_owned)
            .collect::<Vec<_>>();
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
        for (cwd, repo) in refreshed {
            if cache.len() >= 1024 && !cache.contains_key(&cwd) {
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
        for info in infos
            .iter_mut()
            .filter(|info| !info["workspace"].is_object())
        {
            if let Some((_, repo)) = info["cwd"].as_str().and_then(|cwd| cache.get(cwd)) {
                info["repo"] = json!(repo);
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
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
