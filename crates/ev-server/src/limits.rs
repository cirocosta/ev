//! Process limits the server raises at start.
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

/// The most open files the server asks for. Children such as git, shell
/// tools, MCP servers, and ssh inherit the soft limit, and some close
/// every descriptor up to it, so stay far below the hard limits many
/// systems allow.
const CAP: u64 = 1 << 16;
/// macOS refuses a soft limit above `OPEN_MAX` when the hard limit is
/// unlimited on some releases; this is the fallback when the first
/// request fails.
const OPEN_MAX: u64 = 10_240;

/// Each loaded session keeps its journal open, so the usual soft limits
/// (256 on macOS, 1024 on Linux) cap how many sessions one server can
/// load. Raise the soft limit toward the hard one, at most `CAP`, and log
/// the limit the kernel reports afterwards.
pub(crate) fn raise_open_files() {
    let limit = getrlimit(Resource::Nofile);
    let Some(current) = limit.current else {
        return;
    };
    let target = target(limit.maximum, per_process());
    for wanted in candidates(current, target) {
        let raised = Rlimit {
            current: Some(wanted),
            maximum: limit.maximum,
        };
        if setrlimit(Resource::Nofile, raised).is_ok() {
            let now = getrlimit(Resource::Nofile)
                .current
                .map_or_else(|| "unlimited".to_owned(), |now| now.to_string());
            eprintln!("ev: open file limit raised from {current} to {now}");
            return;
        }
    }
    if current < target {
        eprintln!("ev: open file limit stays at {current}");
    }
}

/// The soft limit to ask for: `CAP`, the hard limit, or the per-process
/// maximum, whichever is lowest.
fn target(maximum: Option<u64>, per_process: Option<u64>) -> u64 {
    [maximum, per_process]
        .into_iter()
        .flatten()
        .fold(CAP, u64::min)
}

/// Soft limits to try, largest first, each above `current`.
fn candidates(current: u64, target: u64) -> Vec<u64> {
    let mut wanted = vec![target, target.min(OPEN_MAX)];
    wanted.dedup();
    wanted.retain(|&value| value > current);
    wanted
}

/// macOS refuses a soft limit above `kern.maxfilesperproc`.
#[cfg(target_os = "macos")]
fn per_process() -> Option<u64> {
    use sysctl::{Ctl, CtlValue, Sysctl};
    match Ctl::new("kern.maxfilesperproc").ok()?.value().ok()? {
        CtlValue::Int(value) => u64::try_from(value).ok(),
        _ => None,
    }
}
#[cfg(not(target_os = "macos"))]
fn per_process() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_target_is_the_lowest_of_the_cap_and_the_limits() {
        assert_eq!(target(None, None), CAP);
        assert_eq!(target(Some(1 << 20), None), CAP);
        assert_eq!(target(Some(4096), None), 4096);
        assert_eq!(target(None, Some(184_320)), CAP);
        assert_eq!(target(None, Some(24_576)), 24_576);
        assert_eq!(target(Some(4096), Some(24_576)), 4096);
    }

    #[test]
    fn candidates_stay_within_the_target_and_above_the_current_one() {
        assert_eq!(candidates(256, CAP), vec![CAP, OPEN_MAX]);
        assert_eq!(candidates(1024, 4096), vec![4096]);
        assert_eq!(candidates(256, 256), Vec::<u64>::new());
        assert_eq!(candidates(CAP, CAP), Vec::<u64>::new());
        assert_eq!(candidates(20_000, CAP), vec![CAP]);
        // a soft limit already above the cap is left alone.
        assert_eq!(candidates(1 << 20, CAP), Vec::<u64>::new());
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn macos_reports_a_per_process_maximum() {
        assert!(per_process().is_some_and(|value| value >= OPEN_MAX));
    }
}
