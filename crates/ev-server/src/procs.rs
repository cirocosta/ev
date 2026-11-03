//! A bounded process-table snapshot, aggregated by the groups owned by shells.
use std::collections::{BTreeMap, BTreeSet};
#[cfg(target_os = "linux")]
use std::io::Read;
use std::time::Duration;
#[cfg(any(target_os = "linux", test))]
use std::time::Instant;

use crate::error::ServerError;

const TIMEOUT: Duration = Duration::from_secs(2);
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Usage {
    pub processes: u32,
    pub cpu_ms: u64,
    pub rss: u64,
}
#[derive(Debug, PartialEq, Eq)]
struct Process {
    group: u32,
    cpu_ms: u64,
    rss: u64,
}

pub(crate) fn snapshot(groups: &BTreeSet<u32>) -> Result<BTreeMap<u32, Usage>, ServerError> {
    if groups.is_empty() {
        return Ok(BTreeMap::new());
    }
    let processes = read_processes()?;
    let mut result = BTreeMap::<u32, Usage>::new();
    for process in processes
        .into_iter()
        .filter(|process| groups.contains(&process.group))
    {
        let usage = result.entry(process.group).or_default();
        usage.processes = usage.processes.saturating_add(1);
        usage.cpu_ms = usage.cpu_ms.saturating_add(process.cpu_ms);
        usage.rss = usage.rss.saturating_add(process.rss);
    }
    Ok(result)
}

#[cfg(target_os = "linux")]
fn read_processes() -> Result<Vec<Process>, ServerError> {
    let start = Instant::now();
    let ticks = rustix::param::clock_ticks_per_second();
    let page = u64::try_from(rustix::param::page_size())
        .map_err(|_| ServerError::internal("memory page size exceeds reporting range"))?;
    let mut processes = Vec::new();
    for entry in std::fs::read_dir("/proc")? {
        if start.elapsed() >= TIMEOUT {
            return Err(ServerError::new(
                axum::http::StatusCode::GATEWAY_TIMEOUT,
                "unavailable",
                "process table read timed out",
            ));
        }
        let Ok(entry) = entry else {
            continue;
        };
        if !entry
            .file_name()
            .as_encoded_bytes()
            .iter()
            .all(u8::is_ascii_digit)
        {
            continue;
        }
        let Ok(file) = std::fs::File::open(entry.path().join("stat")) else {
            continue;
        };
        let mut bytes = Vec::new();
        if file.take(8193).read_to_end(&mut bytes).is_err() || bytes.len() > 8192 {
            continue;
        }
        if let Some(process) = parse_stat(&bytes, ticks, page) {
            processes.push(process);
        }
    }
    Ok(processes)
}

#[cfg(not(target_os = "linux"))]
fn read_processes() -> Result<Vec<Process>, ServerError> {
    use tokio::io::AsyncReadExt;
    let owned = tokio::runtime::Handle::try_current()
        .is_err()
        .then(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
        })
        .transpose()?;
    let operation = async {
        let mut command = tokio::process::Command::new("ps");
        command
            .args(["-axo", "pid=,pgid=,rss=,time="])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        let mut child = command.spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ServerError::internal("process table output is unavailable"))?;
        let operation = async {
            let mut bytes = Vec::new();
            stdout.take((8 << 20) + 1).read_to_end(&mut bytes).await?;
            if bytes.len() > 8 << 20 {
                return Err(ServerError::internal("process table exceeds 8 MiB"));
            }
            if !child.wait().await?.success() {
                return Err(ServerError::internal("could not read the process table"));
            }
            Ok(bytes)
        };
        tokio::time::timeout(TIMEOUT, operation)
            .await
            .map_err(|_| ServerError::internal("process table read timed out"))?
    };
    // only Runtime::block_on drives an owned current-thread runtime's I/O and timers.
    let bytes = match owned {
        Some(runtime) => runtime.block_on(operation),
        None => tokio::runtime::Handle::current().block_on(operation),
    }?;
    Ok(parse_ps(&bytes))
}

#[cfg(any(target_os = "linux", test))]
fn parse_stat(bytes: &[u8], ticks: u64, page: u64) -> Option<Process> {
    if ticks == 0 {
        return None;
    }
    let end = bytes.iter().rposition(|byte| *byte == b')')?;
    let fields = std::str::from_utf8(&bytes[end + 1..])
        .ok()?
        .split_whitespace()
        .take(22)
        .collect::<Vec<_>>();
    if fields.len() != 22 {
        return None;
    }
    let group = fields[2].parse().ok()?;
    let user = fields[11].parse::<u64>().ok()?;
    let system = fields[12].parse::<u64>().ok()?;
    let pages = fields[21].parse::<i64>().ok()?.max(0);
    let cpu = (u128::from(user) + u128::from(system)) * 1000 / u128::from(ticks);
    Some(Process {
        group,
        cpu_ms: u64::try_from(cpu).unwrap_or(u64::MAX),
        rss: u64::try_from(pages).ok()?.saturating_mul(page),
    })
}
#[cfg(any(not(target_os = "linux"), test))]
fn parse_ps(bytes: &[u8]) -> Vec<Process> {
    String::from_utf8_lossy(bytes)
        .lines()
        .filter_map(|line| {
            let fields = line.split_whitespace().collect::<Vec<_>>();
            if fields.len() != 4 {
                return None;
            }
            let _pid = fields[0].parse::<u32>().ok()?;
            Some(Process {
                group: fields[1].parse().ok()?,
                rss: fields[2].parse::<u64>().ok()?.saturating_mul(1024),
                cpu_ms: parse_cpu(fields[3])?,
            })
        })
        .collect()
}
#[cfg(any(not(target_os = "linux"), test))]
fn parse_cpu(text: &str) -> Option<u64> {
    let (days, text) = text
        .split_once('-')
        .map_or(Some((0, text)), |(days, text)| {
            Some((days.parse::<u64>().ok()?, text))
        })?;
    let parts = text.split(':').collect::<Vec<_>>();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    let seconds = *parts.last()?;
    let (seconds, fraction) = seconds.split_once('.').unwrap_or((seconds, ""));
    if !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let millis = fraction
        .bytes()
        .take(3)
        .enumerate()
        .try_fold(0_u64, |sum, (index, digit)| {
            sum.checked_add(u64::from(digit - b'0') * [100, 10, 1][index])
        })?;
    let mut total = days
        .checked_mul(86_400_000)?
        .checked_add(seconds.parse::<u64>().ok()?.checked_mul(1000)?)?
        .checked_add(millis)?;
    let mut unit = 60_000_u64;
    for part in parts[..parts.len() - 1].iter().rev() {
        total = total.checked_add(part.parse::<u64>().ok()?.checked_mul(unit)?)?;
        unit = unit.checked_mul(60)?;
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_stat_with_parentheses_and_signed_rss() {
        let mut fields = vec!["0"; 22];
        fields[0] = "S";
        fields[2] = "42";
        fields[11] = "123";
        fields[12] = "7";
        fields[21] = "9";
        let line = format!("3 (name with ) parentheses) {}", fields.join(" "));
        assert_eq!(
            parse_stat(line.as_bytes(), 100, 4096),
            Some(Process {
                group: 42,
                cpu_ms: 1300,
                rss: 36864
            })
        );
        fields[21] = "-3";
        let line = format!("3 (name) {}", fields.join(" "));
        assert_eq!(parse_stat(line.as_bytes(), 250, 16384).unwrap().rss, 0);
        assert!(parse_stat(b"3 (name) short", 100, 4096).is_none());
        assert!(parse_stat(line.as_bytes(), 0, 4096).is_none());
    }
    #[test]
    fn parses_darwin_cpu_formats_and_rejects_corrupt_processes() {
        for (text, millis) in [
            ("00:00.01", 10),
            ("123:45.67", 7_425_670),
            ("01:02:03", 3_723_000),
            ("2-01:02:03.4567", 176_523_456),
        ] {
            assert_eq!(parse_cpu(text), Some(millis), "{text}");
        }
        for text in ["1", "-01:01", "1:NaN", "1:2:3:4", "1:-2", "0:0.x"] {
            assert_eq!(parse_cpu(text), None, "{text}");
        }
        let processes =
            parse_ps(b" 1 42 1024 00:02.10\n2 42 2048 1:00.01\ninvalid line\n3 10 bad 0:01\n");
        assert_eq!(
            processes,
            vec![
                Process {
                    group: 42,
                    cpu_ms: 2100,
                    rss: 1 << 20
                },
                Process {
                    group: 42,
                    cpu_ms: 60010,
                    rss: 2 << 20
                }
            ]
        );
    }
    #[test]
    fn empty_owned_groups_do_not_read_process_table() {
        assert_eq!(snapshot(&BTreeSet::new()).unwrap(), BTreeMap::new());
    }
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn process_table_drives_owned_and_ambient_runtimes() {
        if let Ok(mode) = std::env::var("EV_PROCESS_RUNTIME_FIXTURE") {
            if mode == "owned" {
                assert_ne!(read_processes().unwrap(), Vec::new());
            } else {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
                    .enable_all()
                    .build()
                    .unwrap();
                runtime.block_on(async {
                    assert_ne!(
                        tokio::task::spawn_blocking(read_processes)
                            .await
                            .unwrap()
                            .unwrap(),
                        Vec::new()
                    );
                });
            }
            return;
        }
        // the watchdog must not depend on the runtime under test.
        for mode in ["owned", "ambient"] {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "procs::tests::process_table_drives_owned_and_ambient_runtimes",
                    "--nocapture",
                ])
                .env("EV_PROCESS_RUNTIME_FIXTURE", mode)
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(status) = child.try_wait().unwrap() {
                    assert!(status.success(), "{mode} runtime fixture failed: {status}");
                    break;
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("{mode} runtime fixture stalled");
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
    #[test]
    fn measures_live_owned_process_group() {
        use std::os::unix::process::CommandExt;
        struct Owned(std::process::Child);
        impl Drop for Owned {
            fn drop(&mut self) {
                if let Some(group) = rustix::process::Pid::from_raw(self.0.id().try_into().unwrap())
                {
                    let _ =
                        rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
                }
                let _ = self.0.wait();
            }
        }
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "procs::tests::group_worker",
                "--ignored",
                "--nocapture",
            ])
            .env("EV_PROCESS_FIXTURE", "parent")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap();
        let child = Owned(child);
        let groups = BTreeSet::from([child.0.id()]);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let usage = snapshot(&groups)
                .unwrap()
                .get(&child.0.id())
                .copied()
                .unwrap_or_default();
            if usage.processes >= 2 && usage.rss > 24 << 20 && usage.cpu_ms > 0 {
                assert_eq!(
                    snapshot(&BTreeSet::from([u32::MAX])).unwrap(),
                    BTreeMap::new()
                );
                break;
            }
            assert!(
                Instant::now() < deadline,
                "missing process-group metrics: {usage:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    #[test]
    #[ignore = "child process fixture invoked by measures_live_owned_process_group"]
    fn group_worker() {
        let role = std::env::var("EV_PROCESS_FIXTURE").unwrap();
        let _child = (role == "parent").then(|| {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "procs::tests::group_worker",
                    "--ignored",
                    "--nocapture",
                ])
                .env("EV_PROCESS_FIXTURE", "leaf")
                .spawn()
                .unwrap()
        });
        let mut memory = vec![0_u8; 16 << 20];
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            for value in &mut memory {
                *value = value.wrapping_add(1);
            }
            std::hint::black_box(&memory);
        }
    }
}
