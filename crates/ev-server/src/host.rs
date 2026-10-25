//! Cheap host health and bounded, cached checkout discovery for machine choice.
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sysinfo::System;

#[derive(Default)]
pub(crate) struct Cache(Mutex<State>);
#[derive(Default)]
struct State {
    system: System,
    health: Option<(Instant, Value)>,
    checkouts: Option<(Instant, Value)>,
}
impl Cache {
    pub fn report(&self, cwd: &Path, state_dir: &Path, infos: &[Value]) -> Value {
        let mut state = self
            .0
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
        if state
            .checkouts
            .as_ref()
            .is_none_or(|(at, _)| at.elapsed() >= Duration::from_secs(60))
        {
            state.checkouts = Some((Instant::now(), json!(find_checkouts(cwd))));
        }
        let mut report = state
            .health
            .as_ref()
            .map_or_else(|| json!({}), |(_, value)| value.clone());
        report["os"] = json!(std::env::consts::OS);
        report["arch"] = json!(std::env::consts::ARCH);
        report["cpus"] = json!(std::thread::available_parallelism().map_or(1, usize::from));
        report["dir"] = json!(cwd);
        report["checkouts"] = state
            .checkouts
            .as_ref()
            .map_or_else(|| json!([]), |(_, value)| value.clone());
        let (mut running, mut approval, mut idle, mut shells) = (0_u64, 0_u64, 0_u64, 0_u64);
        for info in infos {
            match info["status"].as_str() {
                Some("running") => running += 1,
                Some("approval" | "question") => approval += 1,
                Some("idle") => idle += 1,
                _ => continue,
            }
            shells = shells.saturating_add(info["shells"].as_u64().unwrap_or(0));
        }
        report["sessions"] = json!({"running":running,"approval":approval,"idle":idle});
        report["shells"] = json!(shells);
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

pub(crate) fn memory_name(hostname: &str) -> String {
    #[cfg(target_os = "macos")]
    let name = local_host_name().unwrap_or_else(|| hostname.to_owned());
    #[cfg(not(target_os = "macos"))]
    let name = hostname.to_owned();
    normalize_machine(&name)
}
fn normalize_machine(hostname: &str) -> String {
    hostname
        .split('.')
        .find(|label| !label.is_empty())
        .unwrap_or(hostname)
        .to_lowercase()
}
#[cfg(target_os = "macos")]
fn local_host_name() -> Option<String> {
    let mut child = std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "LocalHostName"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .ok()?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let mut bytes = Vec::new();
                child
                    .stdout
                    .take()?
                    .take(1025)
                    .read_to_end(&mut bytes)
                    .ok()?;
                if bytes.len() > 1024 {
                    return None;
                }
                let name = String::from_utf8(bytes).ok()?.trim().to_owned();
                return (!name.is_empty()
                    && name.len() <= 253
                    && !name.chars().any(char::is_control))
                .then_some(name);
            }
            Ok(None) if started.elapsed() < Duration::from_secs(1) => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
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
        if !repository.is_empty() {
            result.push(json!({"dir":path,"repo":repository}));
        }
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
    fn reports_native_health_and_loaded_counts() {
        let root = tempfile::tempdir().unwrap();
        let cache = Cache::default();
        let report = cache.report(
            root.path(),
            root.path(),
            &[
                json!({"status":"running","shells":2}),
                json!({"status":"question"}),
                json!({"status":"idle"}),
                json!({"status":"closed","shells":10}),
            ],
        );
        assert_eq!(
            report["sessions"],
            json!({"running":1,"approval":1,"idle":1})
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
        let first = cache.report(cwd.path(), &state_path, &[]);
        assert_eq!(first["disk"]["path"], json!(state_path));
        assert!(first["disk"]["total"].as_u64().unwrap() > 0);
        drop(state);
        let cached = cache.report(cwd.path(), &state_path, &[]);
        assert_eq!(cached["disk"], first["disk"]);
        cache.0.lock().unwrap().health = None;
        let failed = cache.report(cwd.path(), &state_path, &[]);
        assert!(failed.get("disk").is_none());
        let host: ev_client::Host = serde_json::from_value(failed).unwrap();
        assert!(host.disk.is_none());
    }
    #[test]
    fn memory_identity_uses_stable_short_lowercase_host_label() {
        assert_eq!(normalize_machine("Ciros-Air.local"), "ciros-air");
        assert_eq!(normalize_machine("XPS.example.net"), "xps");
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
