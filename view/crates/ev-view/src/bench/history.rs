//! The runs of `ev-view perf` on this machine, one JSON line each, so a
//! trend across commits and checkouts shows: `ev-view perf --history
//! [CASE_PREFIX...]` prints them. The file lives outside the checkout,
//! in `~/.local/state/ev-view/perf-history.jsonl` (or
//! `$EV_VIEW_PERF_HISTORY`), and is never committed.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::Command;

use serde::{Deserialize, Serialize};

use super::{Case, Timings};

/// How many runs `--history` shows per case.
const SHOWN: usize = 20;

/// One run of the perf cases.
#[derive(Debug, Serialize, Deserialize)]
pub struct Run {
    pub time: String,
    /// `git describe --always --dirty` of the checkout.
    pub commit: String,
    /// The checkout's view/ directory.
    pub checkout: String,
    pub load_start: Option<f64>,
    pub load_end: Option<f64>,
    /// Whether the drawing thread ran at the user-interactive class.
    pub interactive: bool,
    pub failures: usize,
    pub cases: BTreeMap<String, Entry>,
}

/// What one case measured in a run.
#[derive(Debug, Serialize, Deserialize)]
pub struct Entry {
    pub p50_us: u64,
    pub p95_us: u64,
    pub p99_us: u64,
    pub max_us: u64,
    pub samples: usize,
    pub allocs: Option<u64>,
    pub instructions: Option<u64>,
    /// Percent of the cycles on efficiency cores.
    pub e_share: u8,
}

impl Run {
    pub fn new(
        results: &[(&Case, Timings)],
        load_start: Option<f64>,
        load_end: Option<f64>,
        interactive: bool,
        failures: usize,
    ) -> Self {
        let dir = super::baseline_path()
            .parent()
            .map(|d| d.display().to_string())
            .unwrap_or_default();
        let commit = Command::new("git")
            .args(["-C", &dir, "describe", "--always", "--dirty"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        let cases = results
            .iter()
            .map(|(case, t)| {
                let entry = Entry {
                    p50_us: t.p50_us,
                    p95_us: t.p95_us,
                    p99_us: t.p99_us,
                    max_us: t.max_us,
                    samples: t.samples,
                    allocs: t.allocs,
                    instructions: t.instructions,
                    e_share: t.e_share,
                };
                (case.name.to_string(), entry)
            })
            .collect();
        Self {
            time: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
            commit,
            checkout: dir,
            load_start,
            load_end,
            interactive,
            failures,
            cases,
        }
    }
}

fn path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("EV_VIEW_PERF_HISTORY") {
        return Some(path.into());
    }
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join(".local/state/ev-view/perf-history.jsonl"))
}

/// Adds `run` to the history; a history that cannot be written only
/// warns.
pub fn append(run: &Run) {
    let Some(path) = path() else { return };
    let line = match serde_json::to_string(run) {
        Ok(line) => line + "\n",
        Err(err) => return eprintln!("ev-view perf: history: {err}"),
    };
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
        })
        .and_then(|mut file| file.write_all(line.as_bytes()));
    if let Err(err) = written {
        eprintln!("ev-view perf: history {}: {err}", path.display());
    }
}

/// Prints the last runs of each case matching `only`, oldest first.
pub fn print(only: &[&str]) -> i32 {
    let Some(path) = path() else {
        eprintln!("ev-view perf: no HOME for the history");
        return 1;
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("ev-view perf: history {}: {err}", path.display());
            return 1;
        }
    };
    let runs: Vec<Run> = text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    print!("{}", trend(&runs, only));
    0
}

/// The history of each case matching `only`, as tables.
fn trend(runs: &[Run], only: &[&str]) -> String {
    let mut names: Vec<&str> = runs
        .iter()
        .flat_map(|r| r.cases.keys().map(String::as_str))
        .filter(|name| only.is_empty() || only.iter().any(|p| name.starts_with(p)))
        .collect();
    names.sort_unstable();
    names.dedup();
    let mut out = String::new();
    for name in names {
        let _ = writeln!(
            out,
            "{name}\n  {:<16} {:<22} {:>5} {:>4} {:>9} {:>9} {:>8} {:>9} {:>3}",
            "time", "commit", "load", "qos", "p50", "p95", "allocs", "kinstr", "E%"
        );
        let seen: Vec<(&Run, &Entry)> = runs
            .iter()
            .filter_map(|r| r.cases.get(name).map(|e| (r, e)))
            .collect();
        for (run, e) in &seen[seen.len().saturating_sub(SHOWN)..] {
            let count = |n: Option<u64>| n.map_or_else(|| "-".into(), |n| n.to_string());
            #[allow(clippy::cast_precision_loss)]
            let ms = |us: u64| format!("{:.3}ms", us as f64 / 1e3);
            let _ = writeln!(
                out,
                "  {:<16} {:<22} {:>5} {:>4} {:>9} {:>9} {:>8} {:>9} {:>3}",
                run.time,
                run.commit,
                run.load_start
                    .map_or_else(|| "-".into(), |l| format!("{l:.1}")),
                if run.interactive { "ui" } else { "-" },
                ms(e.p50_us),
                ms(e.p95_us),
                count(e.allocs),
                count(e.instructions.map(|i| i.div_ceil(1000))),
                e.e_share,
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trend_lists_the_runs_of_matching_cases() {
        let entry = |p95_us| Entry {
            p50_us: p95_us,
            p95_us,
            p99_us: p95_us,
            max_us: p95_us,
            samples: 5,
            allocs: Some(10),
            instructions: Some(12_345),
            e_share: 3,
        };
        let run = |commit: &str, p95_us| Run {
            time: "2026-10-20 12:00".into(),
            commit: commit.into(),
            checkout: String::new(),
            load_start: Some(1.5),
            load_end: None,
            interactive: true,
            failures: 0,
            cases: [
                ("a.one".to_string(), entry(p95_us)),
                ("b.two".to_string(), entry(1)),
            ]
            .into(),
        };
        let runs = [run("abc1234", 1500), run("def5678-dirty", 1200)];
        let out = trend(&runs, &["a."]);
        assert!(out.starts_with("a.one\n"), "{out}");
        assert!(!out.contains("b.two"), "{out}");
        assert!(out.contains("abc1234"), "{out}");
        assert!(out.contains("1.200ms"), "{out}");
        assert!(out.contains("13"), "instructions in thousands: {out}");
        let back: Run = serde_json::from_str(&serde_json::to_string(&runs[0]).unwrap()).unwrap();
        assert_eq!(back.cases["a.one"].p95_us, 1500);
    }
}
