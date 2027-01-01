//! Bounded display-only origin refresh. Managed session identities stay durable.
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// How long an origin stays cached before a listing reads it again.
const REFRESH: Duration = Duration::from_secs(300);
/// How many origins are kept before those no longer listed are dropped.
const KEEP: usize = 1024;
/// The most directories one refresh reads.
const AT_ONCE: usize = 16;
/// The most origins kept, whatever is listed.
const LIMIT: usize = 1 << 16;

#[derive(Default)]
pub(crate) struct Cache {
    origins: Mutex<Kept>,
    // directories never read whose first read is running: their readers
    // wait for it rather than each starting a git of their own. each
    // read has its own signal, for the readers that wait holding no
    // thread: the end of one read wakes only those waiting on it.
    cold: Mutex<HashMap<String, Arc<Notify>>>,
    // the same release, for readers that wait on a thread.
    released: Condvar,
}
/// The first read of a directory. Dropping it, once the origin is in or
/// the read unwound, lets that directory's readers go.
struct Claim<'a> {
    cache: &'a Cache,
    cwd: String,
}
/// The directories one refresh reads, and those it leaves.
struct Due<'a, 'c> {
    /// What this refresh reads, with a claim on each read for the first time.
    claimed: Vec<(&'a str, Option<Claim<'c>>)>,
    /// What another refresh is reading for the first time.
    awaited: Vec<&'a str>,
    /// Whether more were due than one refresh reads.
    deferred: bool,
}
impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let signal = self.cache.cold().remove(&self.cwd);
        self.cache.released.notify_all();
        if let Some(signal) = signal {
            signal.notify_waiters();
        }
    }
}
impl Cache {
    #[cfg(test)]
    /// Set each info's `repo` from its cwd's origin.
    pub fn decorate(&self, infos: &mut [Value]) {
        self.refresh(infos.iter());
        let cache = self.origins().0;
        for info in infos
            .iter_mut()
            .filter(|info| !info["workspace"].is_object())
        {
            if let Some((_, repo)) = info["cwd"].as_str().and_then(|cwd| cache.get(cwd)) {
                info["repo"] = serde_json::json!(repo);
            }
        }
    }

    /// The origins as cached now, for one listing to read under one lock.
    pub fn origins(&self) -> Origins<'_> {
        Origins(self.origins.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn cold(&self) -> MutexGuard<'_, HashMap<String, Arc<Notify>>> {
        self.cold.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads the origins of the infos' cwds that are due, at most 16 at
    /// a time, and waits for another refresh's first read of a directory
    /// these infos name: up to that read's 2 s Git timeout, which the
    /// listing waits out holding its catalogue lock. Returns when the
    /// next decoration of the same infos may differ: once an origin is
    /// due, or now when some were left for a later one.
    pub fn refresh<'a>(&self, infos: impl Iterator<Item = &'a Value> + Clone) -> Option<Instant> {
        // waiting, it leaves no directory to its caller.
        self.refresh_with(infos, git(), true).unwrap_or_default()
    }

    /// [`Self::refresh`] of one session's row, which does not wait for
    /// another refresh's first read of its directory: it returns that
    /// directory, for the caller to wait on with [`Self::settled`]
    /// holding no worker.
    pub fn refresh_row(&self, info: &Value) -> Option<String> {
        self.refresh_with(std::iter::once(info), git(), false)
            .err()
            .map(str::to_owned)
    }

    /// Returns once the first read of `cwd` that runs now has ended,
    /// holding no thread; at once when none runs.
    pub async fn settled(&self, cwd: &str) {
        let signal;
        let released = {
            let cold = self.cold();
            let Some(found) = cold.get(cwd) else {
                return;
            };
            signal = found.clone();
            // made under the lock the release takes first, so the release
            // wakes it even before its first poll.
            signal.notified()
        };
        released.await;
    }

    /// [`Self::refresh`], reading an origin with `read`. Unless `wait`,
    /// a directory another refresh is reading for the first time is
    /// left to the caller: `Err` names it.
    fn refresh_with<'a>(
        &self,
        infos: impl Iterator<Item = &'a Value> + Clone,
        read: impl Fn(&str) -> String + Sync,
        wait: bool,
    ) -> Result<Option<Instant>, &'a str> {
        let Due {
            claimed,
            awaited,
            deferred,
        } = self.claim_due(infos.clone());
        self.read_origins(claimed, read);
        if !wait && let Some(cwd) = awaited.first() {
            return Err(cwd);
        }
        // only after every claim of ours is released, so that two
        // refreshes claiming each other's directories cannot deadlock.
        let cold = self.cold();
        drop(
            self.released
                .wait_while(cold, |cold| {
                    awaited.iter().any(|cwd| cold.contains_key(*cwd))
                })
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
        Ok(next)
    }

    /// Take the directories of `infos` whose origins are due, so that no
    /// other refresh reads them as well.
    fn claim_due<'a, 'c>(&'c self, infos: impl Iterator<Item = &'a Value>) -> Due<'a, 'c> {
        let mut cache = self.origins().0;
        // borrowed: tens of thousands of sessions share a few cwds.
        let mut unique = HashSet::new();
        let due = infos
            .filter_map(directory)
            .filter(|cwd| unique.insert(*cwd))
            .filter(|cwd| {
                cache
                    .get(*cwd)
                    .is_none_or(|(at, _)| at.elapsed() >= REFRESH)
            })
            .take(AT_ONCE + 1)
            .collect::<Vec<_>>();
        let deferred = due.len() > AT_ONCE;
        // git runs unlocked: a slow one must not hold up the readers of
        // other sessions' origins. a due origin counts as read from here,
        // so the readers that arrive meanwhile show it as it was rather
        // than each starting a git of their own; a directory never read
        // is claimed, and its readers wait for that one read.
        let now = Instant::now();
        let mut cold = self.cold();
        let mut claimed = Vec::new();
        let mut awaited = Vec::new();
        for cwd in due.into_iter().take(AT_ONCE) {
            if let Some((at, _)) = cache.get_mut(cwd) {
                *at = now;
                claimed.push((cwd, None));
            } else if cold.contains_key(cwd) {
                awaited.push(cwd);
            } else {
                cold.insert(cwd.to_owned(), Arc::default());
                let claim = Claim {
                    cache: self,
                    cwd: cwd.to_owned(),
                };
                claimed.push((cwd, Some(claim)));
            }
        }
        Due {
            claimed,
            awaited,
            deferred,
        }
    }

    /// Read each claimed directory's origin with `read`, all at once.
    fn read_origins(
        &self,
        claimed: Vec<(&str, Option<Claim<'_>>)>,
        read: impl Fn(&str) -> String + Sync,
    ) {
        // each read publishes its own origin: a reader waiting on a fast
        // directory must not wait out a slow one's timeout as well.
        std::thread::scope(|scope| {
            let workers = claimed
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
/// Reads a directory's origin with Git, for at most 2 s.
fn git() -> impl Fn(&str) -> String + Sync {
    let handle = tokio::runtime::Handle::current();
    move |cwd| {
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
    }
}

/// The origin of each directory, and when it was read. A listing looks
/// up every session's directory, so the map hashes with foldhash: its
/// seeded hash costs a fraction of `SipHash`'s on paths.
type Kept = HashMap<String, (Instant, String), foldhash::fast::RandomState>;

/// The cached origins, held for a listing.
pub(crate) struct Origins<'a>(MutexGuard<'a, Kept>);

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
        cache
            .origins
            .lock()
            .unwrap()
            .values_mut()
            .for_each(|(at, _)| {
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
impl Cache {
    /// Holds the first read of `cwd`, as a refresh reading it would.
    fn hold(&self, cwd: &str) -> Claim<'_> {
        let held = self.cold().insert(cwd.to_owned(), Arc::default());
        assert!(held.is_none(), "{cwd} is already being read");
        Claim {
            cache: self,
            cwd: cwd.to_owned(),
        }
    }

    /// How many callers [`Self::settled`] has enrolled on the read of
    /// `cwd`: each holds the signal besides the map.
    fn enrolled(&self, cwd: &str) -> usize {
        let cold = self.cold();
        cold.get(cwd)
            .map_or(0, |signal| Arc::strong_count(signal) - 1)
    }

    /// Returns once `count` callers are enrolled on the read of `cwd`.
    async fn enroll(&self, cwd: &str, count: usize) {
        let enrolled = async {
            while self.enrolled(cwd) != count {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), enrolled)
            .await
            .unwrap_or_else(|_| panic!("{count} rows wait on {cwd}: {}", self.enrolled(cwd)));
    }
}

#[cfg(test)]
mod claims {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::task::{Context, Wake, Waker};

    struct Wakes(AtomicUsize);
    impl Wake for Wakes {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn the_end_of_a_read_wakes_only_its_own_directory() {
        let cache = Cache::default();
        let held = cache.hold("/held");
        let count = Arc::new(Wakes(AtomicUsize::new(0)));
        let waker = Waker::from(count.clone());
        let mut context = Context::from_waker(&waker);
        let mut waits: Vec<_> = (0..64).map(|_| Box::pin(cache.settled("/held"))).collect();
        for wait in &mut waits {
            assert!(wait.as_mut().poll(&mut context).is_pending());
        }
        assert_eq!(cache.enrolled("/held"), 64);
        for index in 0..16 {
            drop(cache.hold(&format!("/other/{index}")));
        }
        assert_eq!(count.0.load(Ordering::Relaxed), 0);
        for wait in &mut waits {
            assert!(wait.as_mut().poll(&mut context).is_pending());
        }
        drop(held);
        assert_eq!(count.0.load(Ordering::Relaxed), 64);
        for wait in &mut waits {
            assert!(wait.as_mut().poll(&mut context).is_ready());
        }
        assert!(cache.cold().is_empty(), "no signal outlives its read");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn one_parked_row_takes_over_a_read_that_unwound() {
        let cache = Arc::new(Cache::default());
        let reads = Arc::new(AtomicUsize::new(0));
        let held = cache.hold("/held");
        let rows: Vec<_> = (0..4)
            .map(|_| {
                let (cache, reads) = (cache.clone(), reads.clone());
                tokio::spawn(async move {
                    loop {
                        let (owner, reads) = (cache.clone(), reads.clone());
                        let shown = tokio::task::spawn_blocking(move || {
                            let info = json!({"cwd": "/held"});
                            let read = |cwd: &str| {
                                reads.fetch_add(1, Ordering::Relaxed);
                                // the rows it leaves behind park again.
                                let start = Instant::now();
                                while owner.enrolled(cwd) != 3
                                    && start.elapsed() < Duration::from_secs(5)
                                {
                                    std::thread::sleep(Duration::from_millis(1));
                                }
                                assert_eq!(owner.enrolled(cwd), 3);
                                "example.com/replacement".to_owned()
                            };
                            owner
                                .refresh_with(std::iter::once(&info), read, false)
                                .map_err(str::to_owned)?;
                            Ok::<_, String>(owner.origins().of(&info).map(str::to_owned))
                        })
                        .await
                        .unwrap();
                        match shown {
                            Ok(repo) => return repo,
                            Err(cwd) => cache.settled(&cwd).await,
                        }
                    }
                })
            })
            .collect();
        cache.enroll("/held", 4).await;
        // it publishes nothing, as when its read panics.
        drop(held);
        for row in rows {
            let repo = tokio::time::timeout(Duration::from_secs(10), row)
                .await
                .expect("a row left parked")
                .unwrap();
            assert_eq!(repo.as_deref(), Some("example.com/replacement"));
        }
        assert_eq!(reads.load(Ordering::Relaxed), 1);
        assert!(cache.cold().is_empty());
    }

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
            let batch = scope.spawn(|| cache.refresh_with([&held, &fast].into_iter(), read, true));
            fast_reading.recv_timeout(Duration::from_secs(5)).unwrap();
            scope.spawn(|| {
                cache
                    .refresh_with([&fast, &sync].into_iter(), read, true)
                    .unwrap();
                shown
                    .send(cache.origins().of(&fast).map(str::to_owned))
                    .unwrap();
            });
            let row = row.recv_timeout(Duration::from_secs(5));
            release.send(()).unwrap();
            batch.join().unwrap().unwrap();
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
        cache
            .refresh_with(infos.iter(), |_| panic!("synthetic read failure"), true)
            .unwrap();
        assert!(cache.cold().is_empty(), "no read holds the directory");
        cache
            .refresh_with(infos.iter(), str::to_owned, true)
            .unwrap();
        assert_eq!(cache.origins().of(&infos[0]), Some("/a"));
    }
}

#[cfg(test)]
mod rows {
    use super::*;
    use crate::App;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use serde_json::json;
    use std::sync::Arc;
    use tower::ServiceExt as _;

    async fn send(app: &App, method: &str, path: String, body: String) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("X-Ev-Client", "test")
            .body(Body::from(body))
            .unwrap();
        let response = crate::router(app.clone()).oneshot(request).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, serde_json::from_slice(&body).unwrap_or_default())
    }

    /// A row's request, on a task of its own.
    fn show(app: &App, index: usize) -> tokio::task::JoinHandle<(StatusCode, Value)> {
        let app = app.clone();
        let path = format!("/v1/sessions/{index:032x}");
        tokio::spawn(async move { send(&app, "GET", path, String::new()).await })
    }

    async fn answer(row: tokio::task::JoinHandle<(StatusCode, Value)>) -> Value {
        let (status, info) = tokio::time::timeout(Duration::from_secs(5), row)
            .await
            .expect("a row left waiting")
            .unwrap();
        assert_eq!(status, StatusCode::OK, "{info}");
        info
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rows_waiting_on_a_first_read_leave_workers_to_other_rows() {
        let (root, mut app) = crate::api::tests::fixture(true);
        app.shared_mut().handlers = Arc::new(tokio::sync::Semaphore::new(2));
        let [held, second, other] = ["held", "second", "other"].map(|name| {
            let dir = root.path().join(name);
            std::fs::create_dir(&dir).unwrap();
            dir.to_str().unwrap().to_owned()
        });
        let cwds = [&held, &held, &held, &held, &second, &second, &other];
        for (index, cwd) in cwds.iter().enumerate() {
            let body = json!({"id": format!("{index:032x}"), "cwd": cwd}).to_string();
            let (status, info) = send(&app, "POST", "/v1/sessions".into(), body).await;
            assert_eq!(status, StatusCode::OK, "{info}");
        }
        // the one read of each runs, as far as the rows can tell.
        let cache = app.repositories.clone();
        cache.origins.lock().unwrap().clear();
        let [read, second_read] = [&held, &second].map(|cwd| cache.hold(cwd));
        let rows: Vec<_> = (0..4).map(|index| show(&app, index)).collect();
        let second_rows: Vec<_> = (4..6).map(|index| show(&app, index)).collect();
        cache.enroll(&held, 4).await;
        cache.enroll(&second, 2).await;
        // every row has given its permit back.
        assert_eq!(app.handlers.available_permits(), 2);
        answer(show(&app, 6)).await;
        assert_eq!((cache.enrolled(&held), cache.enrolled(&second)), (4, 2));
        cache.publish(&second, "example.com/second".into());
        drop(second_read);
        for row in second_rows {
            assert_eq!(answer(row).await["repo"], "example.com/second");
        }
        assert_eq!(cache.enrolled(&held), 4);
        assert!(!rows.iter().any(tokio::task::JoinHandle::is_finished));
        cache.publish(&held, "example.com/held".into());
        drop(read);
        for row in rows {
            // none read `held` again: each shows the one read's origin.
            assert_eq!(answer(row).await["repo"], "example.com/held");
        }
        app.sessions.shutdown().unwrap();
    }
}
