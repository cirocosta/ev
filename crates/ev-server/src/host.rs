//! Cheap host health and bounded, cached checkout discovery for machine choice.
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sysinfo::System;

pub(crate) struct Cache {
    state: Arc<Mutex<State>>,
    refresh: mpsc::SyncSender<PathBuf>,
}
impl Default for Cache {
    fn default() -> Self {
        Self::with_scanner(find_checkouts)
    }
}
#[derive(Default)]
struct State {
    system: System,
    health: Option<(Instant, Value)>,
    checkouts: Vec<Value>,
    last_scan: Option<Instant>,
    scanning: bool,
}
impl Cache {
    fn with_scanner(mut scan: impl FnMut(&Path) -> Vec<Value> + Send + 'static) -> Self {
        let state = Arc::new(Mutex::new(State::default()));
        let publish = Arc::clone(&state);
        let (refresh, requests) = mpsc::sync_channel::<PathBuf>(1);
        // don't join a worker stuck in filesystem I/O on shutdown. it owns
        // no server handle and exits on channel close once the scan returns.
        if let Err(error) = std::thread::Builder::new()
            .name("ev-checkouts".into())
            .spawn(move || {
                for root in requests {
                    // each production scan builds a fresh result without holding cache locks.
                    let result =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| scan(&root)));
                    let mut state = publish
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Ok(checkouts) = result {
                        state.checkouts = checkouts;
                    }
                    // keep the last good list on unwind and rate-limit retries like successes.
                    state.last_scan = Some(Instant::now());
                    state.scanning = false;
                }
            })
        {
            eprintln!("ev: checkout discovery unavailable: {error}");
        }
        Self { state, refresh }
    }
    pub fn report(&self, cwd: &Path, state_dir: &Path, loaded: ev_session::Loaded) -> Value {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state
            .health
            .as_ref()
            .is_none_or(|(at, _)| at.elapsed() >= Duration::from_millis(500))
        {
            state.system.refresh_memory();
            let mut health = json!({"load1":System::load_average().one,"mem_total":state.system.total_memory(),"mem_available":available_memory(&state.system),"uptime":System::uptime()});
            if let Some(disk) = disk_capacity(state_dir) {
                health["disk"] = json!(disk);
            }
            state.health = Some((Instant::now(), health));
        }
        if !state.scanning
            && state
                .last_scan
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(60))
        {
            state.scanning = self.refresh.try_send(cwd.to_owned()).is_ok();
        }
        let mut report = state
            .health
            .as_ref()
            .map_or_else(|| json!({}), |(_, value)| value.clone());
        report["os"] = json!(std::env::consts::OS);
        report["arch"] = json!(std::env::consts::ARCH);
        report["cpus"] = json!(std::thread::available_parallelism().map_or(1, usize::from));
        report["dir"] = json!(cwd.to_str().unwrap_or_default());
        report["checkouts"] = Value::Array(state.checkouts.clone());
        report["sessions"] =
            json!({"running":loaded.running,"question":loaded.waiting,"idle":loaded.idle});
        report["shells"] = json!(loaded.shells);
        report
    }
}

fn disk_capacity(path: &Path) -> Option<ev_protocol::machine::Disk> {
    let stats = fs2::statvfs(path).ok()?;
    capacity(path, stats.total_space(), stats.available_space())
}

fn capacity(path: &Path, total: u64, available: u64) -> Option<ev_protocol::machine::Disk> {
    // unknown or inconsistent samples must not look like a full filesystem.
    (total > 0 && available <= total).then(|| ev_protocol::machine::Disk {
        path: path.to_string_lossy().into_owned(),
        total,
        available,
    })
}

#[cfg(not(target_os = "macos"))]
fn available_memory(system: &System) -> u64 {
    system.available_memory()
}
#[cfg(target_os = "macos")]
fn available_memory(system: &System) -> u64 {
    use std::sync::OnceLock;
    use sysctl::{Ctl, CtlType, CtlValue, Sysctl};

    // compressed pages can make sysinfo's page-count estimate saturate to zero.
    // the kernel pressure percentage also drives macOS's memory-pressure tools.
    static LEVEL: OnceLock<Option<Ctl>> = OnceLock::new();
    let level = LEVEL
        .get_or_init(|| Ctl::new_with_type("kern.memorystatus_level", CtlType::Uint, "IU").ok())
        .as_ref()
        .and_then(|ctl| ctl.value().ok())
        .and_then(|value| match value {
            CtlValue::Uint(level) => Some(level),
            _ => None,
        });
    available_from_level(system.total_memory(), level).unwrap_or_else(|| system.available_memory())
}
#[cfg(any(target_os = "macos", test))]
fn available_from_level(total: u64, level: Option<u32>) -> Option<u64> {
    let level = level.filter(|level| *level <= 100)?;
    let percent = u64::from(level);
    Some(total / 100 * percent + total % 100 * percent / 100)
}

fn find_checkouts(root: &Path) -> Vec<Value> {
    let mut result = Vec::new();
    let mut scanned = 0;
    scan(root, 0, &mut scanned, &mut result);
    result.sort_by(|a, b| a["dir"].as_str().cmp(&b["dir"].as_str()));
    result
}
fn scan(path: &Path, depth: usize, scanned: &mut usize, result: &mut Vec<Value>) {
    if *scanned >= 4096 || result.len() == 64 {
        return;
    }
    *scanned += 1;
    if let Some(repository) = repository_at(path) {
        record_checkout(path, &repository, result);
        return;
    }
    if depth == 2 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten().take(4096) {
        if *scanned >= 4096 || result.len() == 64 {
            return;
        }
        if entry.file_type().is_ok_and(|kind| kind.is_dir())
            && !entry.file_name().as_encoded_bytes().starts_with(b".")
        {
            scan(&entry.path(), depth + 1, scanned, result);
        }
    }
}
fn record_checkout(path: &Path, repository: &str, result: &mut Vec<Value>) {
    if !repository.is_empty()
        && let Some(dir) = path.to_str()
    {
        result.push(json!({"dir":dir,"repo":repository}));
    }
}
fn repository_at(path: &Path) -> Option<String> {
    let marker = path.join(".git");
    let metadata = std::fs::metadata(&marker).ok()?;
    let directory = if metadata.is_dir() {
        marker
    } else {
        let linked = read_text(&marker)?;
        let relative = linked.trim().strip_prefix("gitdir:")?.trim();
        let directory = join(path, relative);
        read_text(&directory.join("commondir"))
            .map_or(directory.clone(), |common| join(&directory, common.trim()))
    };
    let Some(config) = read_text(&directory.join("config")) else {
        return Some(String::new());
    };
    let mut origin = false;
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            origin = line
                .split_whitespace()
                .collect::<String>()
                .eq_ignore_ascii_case("[remote\"origin\"]");
            continue;
        }
        if origin
            && let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("url")
        {
            let value = value.trim();
            let value = if value.starts_with('"') {
                serde_json::from_str::<String>(value).ok()?
            } else {
                value.into()
            };
            let normalized = normalize_origin(&value);
            return Some(normalized);
        }
    }
    Some(String::new())
}
pub(crate) fn normalize_origin(value: &str) -> String {
    if let Ok(url) = url::Url::parse(value)
        && let Some(host) = url.host_str()
    {
        return format!(
            "{}/{}",
            host.to_lowercase(),
            url.path().trim_matches('/').trim_end_matches(".git")
        );
    }
    ev_store::project::normalize_repository(value)
}

fn read_text(path: &Path) -> Option<String> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits().cast_signed())
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    file.take((1 << 20) + 1).read_to_string(&mut text).ok()?;
    (text.len() <= 1 << 20).then_some(text)
}
fn join(root: &Path, path: &str) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        path.into()
    } else {
        root.join(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn origin(path: &Path, url: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("[remote \"origin\"]\n url = {url}\n")).unwrap();
    }
    #[test]
    fn discovers_bounded_direct_and_linked_checkouts_without_commands() {
        let root = tempfile::tempdir().unwrap();
        origin(
            &root.path().join("a/.git/config"),
            "git@github.com:ciro/a.git",
        );
        origin(
            &root.path().join("group/b/.git/config"),
            "https://user:secret@github.com/ciro/b.git?token=secret",
        );
        origin(
            &root.path().join(".hidden/c/.git/config"),
            "https://github.com/ciro/c",
        );
        origin(
            &root.path().join("group/deep/d/.git/config"),
            "https://github.com/ciro/d",
        );
        std::fs::create_dir_all(root.path().join("a/.git/worktrees/wt")).unwrap();
        std::fs::write(root.path().join("a/.git/worktrees/wt/commondir"), "../..").unwrap();
        std::fs::create_dir_all(root.path().join("wt")).unwrap();
        std::fs::write(
            root.path().join("wt/.git"),
            "gitdir: ../a/.git/worktrees/wt",
        )
        .unwrap();
        let values = find_checkouts(root.path());
        assert_eq!(values.len(), 3);
        assert_eq!(values[1]["repo"], "github.com/ciro/b");
        assert_eq!(values[2]["repo"], "github.com/ciro/a");
        assert!(!json!(values).to_string().contains("secret"));
    }
    #[test]
    fn skips_only_non_utf8_checkouts() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let root = tempfile::tempdir().unwrap();
        let invalid = root.path().join(OsString::from_vec(b"repo-\xff".to_vec()));
        let valid = root.path().join("repo-\u{fffd}");
        let other = root.path().join("a");
        let url = "https://user:secret@example.org/group/repo.git?secret";
        origin(&valid.join(".git/config"), url);
        origin(&other.join(".git/config"), "https://example.org/a.git");
        let values = match std::fs::create_dir(&invalid) {
            Ok(()) => {
                origin(&invalid.join(".git/config"), url);
                find_checkouts(root.path())
            }
            // some filesystems reject the name before we can enumerate it.
            // feed the same bytes and parsed origin to the reporting step.
            Err(e) if e.raw_os_error() == Some(rustix::io::Errno::ILSEQ.raw_os_error()) => {
                let mut values = find_checkouts(root.path());
                record_checkout(&invalid, &repository_at(&valid).unwrap(), &mut values);
                values
            }
            Err(e) => panic!("create fixture: {e}"),
        };
        assert_eq!(
            json!(values),
            json!([
                {"dir":other,"repo":"example.org/a"},
                {"dir":valid,"repo":"example.org/group/repo"}
            ])
        );
    }

    #[test]
    fn reports_health_without_aliasing_a_non_utf8_cwd() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join(OsStr::from_bytes(b"cwd-\xff"));
        let report = Cache::default().report(&cwd, root.path(), ev_session::Loaded::default());
        let host: ev_client::Host = serde_json::from_value(report).unwrap();
        assert_eq!(host.dir, "");
        assert!(host.cpus > 0);
    }

    fn expire_scan(cache: &Cache) {
        *cache.state.lock().unwrap().last_scan.as_mut().unwrap() -= Duration::from_secs(60);
    }

    fn wait_for_scan(cache: &Cache) {
        let until = Instant::now() + Duration::from_secs(3);
        while cache.state.lock().unwrap().scanning {
            assert!(Instant::now() < until, "scan still in flight");
            std::thread::yield_now();
        }
    }

    #[test]
    fn failed_scan_keeps_snapshot_and_allows_later_refresh() {
        let root = tempfile::tempdir().unwrap();
        let mut attempt = 0;
        let cache = Cache::with_scanner(move |_| {
            attempt += 1;
            assert_ne!(attempt, 2, "injected scanner panic");
            vec![json!(attempt)]
        });
        let report = || cache.report(root.path(), root.path(), ev_session::Loaded::default());
        assert_eq!(report()["checkouts"], json!([]));
        wait_for_scan(&cache);
        assert_eq!(report()["checkouts"], json!([1]));
        expire_scan(&cache);
        assert_eq!(report()["checkouts"], json!([1]));
        wait_for_scan(&cache);
        for _ in 0..8 {
            assert_eq!(report()["checkouts"], json!([1]));
            wait_for_scan(&cache);
        }
        expire_scan(&cache);
        assert_eq!(report()["checkouts"], json!([1]));
        wait_for_scan(&cache);
        assert_eq!(report()["checkouts"], json!([3]));
    }

    #[test]
    fn reports_while_checkout_scanner_is_held() {
        use std::sync::mpsc;
        let root = tempfile::tempdir().unwrap();
        origin(
            &root.path().join("repo/.git/config"),
            "https://user:secret@example.org/group/repo.git",
        );
        let (started, scans) = mpsc::channel();
        let (release, held) = mpsc::channel();
        let timeout = Duration::from_secs(3);
        let cache = Cache::with_scanner(move |cwd| {
            started.send(std::thread::current().id()).unwrap();
            held.recv_timeout(timeout)
                .expect("report must return before scan is released");
            find_checkouts(cwd)
        });
        let state = tempfile::tempdir().unwrap();
        let state_path = state.path().to_owned();
        let report = || cache.report(root.path(), &state_path, ev_session::Loaded::default());
        assert_eq!(report()["checkouts"], json!([]));
        let worker = scans.recv_timeout(timeout).unwrap();
        for _ in 0..32 {
            let value = report();
            assert_eq!(value["checkouts"], json!([]));
            assert_eq!(value["disk"]["path"], json!(state_path));
        }
        release.send(()).unwrap();
        let expected = json!([{"dir":root.path().join("repo"),"repo":"example.org/group/repo"}]);
        let until = Instant::now() + timeout;
        while report()["checkouts"] != expected {
            assert!(Instant::now() < until, "completed scan not published");
            std::thread::yield_now();
        }
        // expire the completed snapshot without sleeping for its TTL.
        expire_scan(&cache);
        std::fs::remove_dir_all(root.path().join("repo")).unwrap();
        assert_eq!(report()["checkouts"], expected);
        assert_eq!(scans.recv_timeout(timeout).unwrap(), worker);
        drop(state);
        cache.state.lock().unwrap().health = None;
        let snapshot = report();
        assert!(snapshot.get("disk").is_none());
        assert_eq!(snapshot["checkouts"], expected);
        release.send(()).unwrap();
        let until = Instant::now() + timeout;
        while report()["checkouts"] != json!([]) {
            assert!(Instant::now() < until, "refresh not published");
            std::thread::yield_now();
        }
        drop(cache);
        // disconnect means the worker exited without taking another job.
        assert_eq!(
            scans.recv_timeout(timeout),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }
    #[test]
    fn reports_native_health_and_loaded_counts() {
        let root = tempfile::tempdir().unwrap();
        let cache = Cache::default();
        let report = cache.report(
            root.path(),
            root.path(),
            ev_session::Loaded {
                running: 1,
                waiting: 1,
                idle: 1,
                shells: 2,
            },
        );
        assert_eq!(
            report["sessions"],
            json!({"running":1,"question":1,"idle":1})
        );
        assert_eq!(report["shells"], 2);
        assert!(report["cpus"].as_u64().unwrap() > 0);
        #[cfg(target_os = "linux")]
        {
            assert!(report["mem_total"].as_u64().unwrap() > 0);
            assert!(report["uptime"].as_u64().unwrap() > 0);
        }
        let _: ev_client::Host = serde_json::from_value(report).unwrap();
    }
    #[test]
    fn disk_capacity_validates_samples_without_overflow() {
        let path = Path::new("/server/state");
        let full = capacity(path, 100, 0).unwrap();
        assert_eq!(full.total - full.available, 100);
        let empty = capacity(path, u64::MAX, u64::MAX).unwrap();
        assert_eq!(empty.total - empty.available, 0);
        assert_eq!(empty.path, "/server/state");
        assert!(capacity(path, 0, 0).is_none());
        assert!(capacity(path, 100, 101).is_none());
    }
    #[test]
    fn disk_probe_failure_is_omitted_and_health_samples_are_cached() {
        let cwd = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let state_path = state.path().to_owned();
        let cache = Cache::default();
        let first = cache.report(cwd.path(), &state_path, ev_session::Loaded::default());
        assert_eq!(first["disk"]["path"], json!(state_path));
        assert!(first["disk"]["total"].as_u64().unwrap() > 0);
        drop(state);
        let cached = cache.report(cwd.path(), &state_path, ev_session::Loaded::default());
        assert_eq!(cached["disk"], first["disk"]);
        cache.state.lock().unwrap().health = None;
        let failed = cache.report(cwd.path(), &state_path, ev_session::Loaded::default());
        assert!(failed.get("disk").is_none());
        let host: ev_client::Host = serde_json::from_value(failed).unwrap();
        assert!(host.disk.is_none());
    }
    #[test]
    fn darwin_available_estimate_validates_percentage_and_never_overflows() {
        assert_eq!(available_from_level(8 << 30, Some(32)), Some(2_748_779_069));
        assert_eq!(available_from_level(8 << 30, Some(0)), Some(0));
        assert_eq!(
            available_from_level(8 << 30, Some(100)),
            Some(8_589_934_592)
        );
        assert_eq!(available_from_level(u64::MAX, Some(100)), Some(u64::MAX));
        for level in 0..=100_u32 {
            let expected = u64::try_from(u128::from(u64::MAX) * u128::from(level) / 100).unwrap();
            assert_eq!(available_from_level(u64::MAX, Some(level)), Some(expected));
        }
        assert_eq!(available_from_level(8 << 30, Some(101)), None);
        assert_eq!(available_from_level(8 << 30, Some(u32::MAX)), None);
        assert_eq!(available_from_level(8 << 30, None), None);
    }
}
