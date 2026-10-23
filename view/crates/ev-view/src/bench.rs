//! `ev-view perf`: times the viewer's cases in release and counts what
//! they allocate and the instructions they retire, compares each to the
//! baseline in view/perf-baseline.json, and fails when one got slower,
//! allocates more or retires many more instructions. `make view-perf` runs it; `make view-perf-baseline` rewrites
//! the baseline.
//!
//! Render cases draw real views through GPUI's macOS platform in a
//! hidden window: render, layout, prepaint and paint into a scene, with
//! CoreText shaping text, but without the GPU. GPUI's test platform
//! shapes no text, so it would hide the cost of text.
//!
//! A case is a function that returns one [`Sample`] per frame or unit
//! of work, timed with a [`Timer`], listed in the `CASES` of the module
//! whose views it builds.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::process::Command;
use std::time::{Duration, Instant};

use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Entity, Render, Window, WindowBounds,
    WindowHandle, WindowOptions, px, size,
};
use serde::{Deserialize, Serialize};

use crate::perf::cpu;

mod alloc;
#[cfg(test)]
pub(crate) mod headless;
mod history;
#[cfg(test)]
mod model_perf;
#[cfg(feature = "alloc-sites")]
mod sites;
/// Without the `alloc-sites` feature, sampling is off and costs the
/// counting allocator nothing.
#[cfg(not(feature = "alloc-sites"))]
mod sites {
    pub fn start() -> bool {
        if std::env::var_os("EV_ALLOC_SITES").is_some() {
            eprintln!("ev-view perf: EV_ALLOC_SITES needs --features alloc-sites");
            std::process::exit(2);
        }
        false
    }
    pub const fn on() -> bool {
        false
    }
    pub fn timing(_: bool) {}
    pub fn report(_: &str, _: bool) {}
    pub fn alloc(_: usize) {}
    pub fn realloc(_: usize, _: usize) {}
    pub fn free() {}
}

/// How much slower than the baseline a case's p95 may get.
const TOLERANCE: f64 = 0.30;
/// Changes smaller than this are timer noise, whatever the percentage.
const SLACK_US: u64 = 50;
/// A case's max fails when it doubles and grows by this much: one
/// sample is noisy, but a new class of slow frames shows.
const MAX_SLACK_US: u64 = 1000;
/// Cases with fewer samples have a max no better than their p95.
const MAX_SAMPLES: usize = 20;
/// Frames at 120 and 60 Hz: a sample over one is a dropped frame, if
/// the case times frames.
const FRAME_120HZ: Duration = Duration::from_micros(8333);
const FRAME_60HZ: Duration = Duration::from_micros(16_667);
/// How many more allocations per sample than the baseline a case may
/// make, as a fraction and at least in number. Counts repeat exactly
/// from run to run and at any load, so this only absorbs small drift.
const ALLOC_TOLERANCE: f64 = 0.01;
const ALLOC_SLACK: u64 = 4;
/// How many more instructions per sample than the baseline a case may
/// retire. Counts hardly move with the load, so they gate where
/// timings only warn, but malloc's locks add a few percent to cases
/// that allocate while other threads free.
const INSTRUCTION_TOLERANCE: f64 = 0.10;
/// Changes smaller than this many instructions per sample are noise.
const INSTRUCTION_SLACK: u64 = 50_000;
/// Rounds over the cases after a warmup; each case's best p95 counts.
/// `--rounds=N` runs more, to profile a case with `sample`.
const RUNS: usize = 5;
/// A 1-minute load above this makes the numbers meaningless.
const MAX_LOAD: f64 = 3.0;
/// How long to wait for the load to fall before timing anyway.
const LOAD_WAIT: Duration = Duration::from_secs(30);

/// One thing to time.
pub struct Case {
    /// `area.what`, the key in the baseline.
    pub name: &'static str,
    /// The p95 a case must stay under, whatever the baseline says.
    pub budget: Duration,
    /// Overrides [`TOLERANCE`] for a noisy case.
    pub tolerance: Option<f64>,
    /// Overrides [`ALLOC_TOLERANCE`]; `None` reports allocations
    /// without a gate, for work that a time budget splits into frames.
    pub alloc_tolerance: Option<f64>,
    /// Returns one sample per frame or unit of work.
    pub run: fn(&mut App) -> Vec<Sample>,
}

impl Case {
    pub const fn new(name: &'static str, budget_us: u64, run: fn(&mut App) -> Vec<Sample>) -> Self {
        Self {
            name,
            budget: Duration::from_micros(budget_us),
            tolerance: None,
            alloc_tolerance: Some(ALLOC_TOLERANCE),
            run,
        }
    }

    /// Allows `fraction` more allocations than the baseline, for work
    /// that a time budget splits into frames.
    pub const fn allocs_vary(self, fraction: f64) -> Self {
        Self {
            alloc_tolerance: Some(fraction),
            ..self
        }
    }

    /// Reports allocations without a gate, for samples whose work a
    /// time budget cuts, such as each frame of a layout over frames.
    pub const fn allocs_ungated(self) -> Self {
        Self {
            alloc_tolerance: None,
            ..self
        }
    }
}

/// What every run times first: the cost under the window cases.
const WINDOW_CASES: &[Case] = &[Case::new("window.open", 20_000, window_open)];

fn cases() -> Vec<&'static Case> {
    [
        WINDOW_CASES,
        crate::annotation::perf::CASES,
        crate::session::perf::CASES,
        crate::root::perf::CASES,
        crate::memory::perf::CASES,
        crate::processes::perf::CASES,
        crate::voice::perf::CASES,
        crate::file_editor::perf::CASES,
        crate::file_preview::perf::CASES,
        crate::svg::perf::CASES,
        crate::session::exploring::perf::CASES,
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// p50, p95, p99 and max of a run, in microseconds, how many of its
/// samples miss a frame at 120 and 60 Hz (jank that p95 hides), and
/// what a sample allocates.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
struct Timings {
    pub p50_us: u64,
    pub p95_us: u64,
    #[serde(default)]
    pub p99_us: u64,
    pub max_us: u64,
    pub samples: usize,
    #[serde(skip)]
    pub over_120hz: usize,
    #[serde(skip)]
    pub over_60hz: usize,
    /// The median allocations of a sample, on the thread that timed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allocs: Option<u64>,
    /// The median bytes those allocations asked for.
    #[serde(skip)]
    pub alloc_bytes: u64,
    /// The median instructions a sample retired on the thread that
    /// timed it, the fewest of the rounds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<u64>,
    /// The share of the cycles spent on efficiency cores, in percent:
    /// timings with a high share are not comparable.
    #[serde(skip)]
    pub e_share: u8,
    /// Recorded on a busy machine: the gate only warns against it until
    /// `make view-perf-baseline` records it on a quiet one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub provisional: bool,
}

impl Timings {
    pub fn of(samples: &[Sample]) -> Self {
        assert!(!samples.is_empty(), "a case returned no samples");
        let median = |f: fn(&Sample) -> u64| {
            let mut v: Vec<u64> = samples.iter().map(f).collect();
            v.sort_unstable();
            v[v.len() / 2]
        };
        let allocs = median(|s| s.allocs.allocs);
        let alloc_bytes = median(|s| s.allocs.bytes);
        let instructions = median(|s| s.cpu.instructions);
        let cpu: cpu::Count = samples
            .iter()
            .map(|s| s.cpu)
            .fold(cpu::Count::default(), |a, b| a + b);
        let e_share = u8::try_from(cpu.e_cycles * 100 / cpu.cycles.max(1)).unwrap_or(100);
        let mut samples: Vec<Duration> = samples.iter().map(|s| s.took).collect();
        samples.sort();
        let us = |d: Duration| u64::try_from(d.as_micros()).unwrap_or(u64::MAX);
        let n = samples.len();
        let over = |limit: Duration| samples.iter().filter(|&&d| d > limit).count();
        Self {
            p50_us: us(samples[n / 2]),
            p95_us: us(samples[(n * 95 / 100).min(n - 1)]),
            p99_us: us(samples[(n * 99 / 100).min(n - 1)]),
            max_us: us(samples[n - 1]),
            samples: n,
            over_120hz: over(FRAME_120HZ),
            over_60hz: over(FRAME_60HZ),
            allocs: Some(allocs),
            alloc_bytes,
            instructions: (instructions > 0).then_some(instructions),
            e_share,
            provisional: false,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Baseline {
    note: String,
    cases: BTreeMap<String, Timings>,
}

fn baseline_path() -> std::path::PathBuf {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../perf-baseline.json");
    // the file may not exist yet; its directory does.
    let dir = std::path::Path::new(path).parent().unwrap();
    dir.canonicalize()
        .unwrap_or_else(|_| dir.to_path_buf())
        .join("perf-baseline.json")
}

/// What a run writes into the baseline.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Write {
    Nothing,
    /// Every number of the chosen cases.
    Baseline,
    /// Only the chosen cases' allocations and instructions, which hold
    /// at any load.
    Counts,
}

/// Runs `ev-view perf [--write-baseline [--provisional] | --write-counts]
/// [--force] [CASE_PREFIX...]` in `cx` and exits. `--provisional`
/// records missing or provisional entries whatever the load, as
/// warnings only. `--rounds=N` times N rounds instead of [`RUNS`], to
/// keep a case running under a profiler. `ev-view perf --history
/// [CASE_PREFIX...]` prints the runs recorded on this machine instead.
pub fn main(args: &[String], cx: &mut App) -> ! {
    let flag = |name: &str| args.iter().any(|a| a == name);
    let only: Vec<&str> = args
        .iter()
        .filter(|a| !a.starts_with("--"))
        .map(String::as_str)
        .collect();
    if flag("--history") {
        std::process::exit(history::print(&only));
    }
    // the drawing thread of a window runs at this class; without it, a
    // busy machine moves the run to the efficiency cores.
    let interactive = std::env::var_os("EV_PERF_QOS").is_none() && cpu::interactive();
    let write = if flag("--write-baseline") {
        Write::Baseline
    } else if flag("--write-counts") || flag("--write-allocs") {
        Write::Counts
    } else {
        Write::Nothing
    };
    let force = flag("--force");
    let provisional = flag("--provisional");
    let rounds = args
        .iter()
        .find_map(|a| a.strip_prefix("--rounds="))
        .map_or(Ok(RUNS), str::parse::<usize>);
    let Ok(rounds @ 1..) = rounds else {
        eprintln!("ev-view perf: --rounds takes a number over 0");
        std::process::exit(2);
    };
    if sites::start() {
        // timings mean nothing while sampling: no lock, no waiting.
        measure(cx, &chosen(&only), 1, Instant::now());
        std::process::exit(0);
    }
    let code = match Lock::take() {
        Ok(lock) => {
            let options = Options {
                write,
                force: force || provisional,
                provisional,
                interactive,
                rounds,
            };
            let code = run(cx, options, &only);
            drop(lock);
            code
        }
        Err(err) => {
            eprintln!("ev-view perf: {err}");
            2
        }
    };
    std::process::exit(code);
}

/// Keeps two timing runs on one machine apart, whichever checkout they
/// run from: a directory that holds the pid of the run that made it.
const LOCK: &str = "/tmp/ev-perf.lock";
/// How long to wait for another run to finish.
const LOCK_WAIT: Duration = Duration::from_secs(300);

struct Lock;

impl Lock {
    fn take() -> Result<Self, String> {
        let start = Instant::now();
        let pid_file = format!("{LOCK}/pid");
        loop {
            if std::fs::create_dir(LOCK).is_ok() {
                std::fs::write(&pid_file, std::process::id().to_string())
                    .map_err(|err| format!("write {pid_file}: {err}"))?;
                return Ok(Self);
            }
            let holder = std::fs::read_to_string(&pid_file).unwrap_or_default();
            let alive = !holder.trim().is_empty()
                && Command::new("kill")
                    .args(["-0", holder.trim()])
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success());
            if !alive && start.elapsed() > Duration::from_secs(2) {
                // the run that held it died without letting go.
                eprintln!("ev-view perf: removing a stale {LOCK}");
                let _ = std::fs::remove_dir_all(LOCK);
                continue;
            }
            if start.elapsed() > LOCK_WAIT {
                return Err(format!(
                    "another perf run (pid {}) holds {LOCK}",
                    holder.trim()
                ));
            }
            if alive {
                eprintln!(
                    "ev-view perf: waiting for the perf run of pid {} ({LOCK})",
                    holder.trim()
                );
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(LOCK);
    }
}

/// How a run measures and what it writes.
#[derive(Debug, Clone, Copy)]
struct Options {
    write: Write,
    force: bool,
    provisional: bool,
    /// Whether the drawing thread runs at the user-interactive class.
    interactive: bool,
    /// Timed rounds after the warmup.
    rounds: usize,
}

fn run(cx: &mut App, options: Options, only: &[&str]) -> i32 {
    let Options {
        write,
        force,
        provisional,
        ..
    } = options;
    let load_at_start = load();
    let loaded = wait_for_quiet();
    if let Some(load) = loaded {
        let msg =
            format!("1-minute load is {load:.2} (over {MAX_LOAD}): other work skews the timings");
        if write == Write::Baseline && !force {
            eprintln!("ev-view perf: {msg}; not writing a baseline (pass --force to anyway)");
            return 2;
        }
        eprintln!("\n*** WARNING: {msg}; regressions only warn ***\n");
    }
    let start = Instant::now();
    let chosen = chosen(only);
    let best = measure(cx, &chosen, options.rounds, start);
    let results: Vec<(&Case, Timings)> = chosen.into_iter().zip(best).collect();
    // other work that started during the run skews it as much; the run
    // itself keeps a core busy.
    let after = load().filter(|&l| loaded.is_none() && l > MAX_LOAD + 1.0);
    if let Some(load) = after {
        eprintln!(
            "\n*** WARNING: 1-minute load rose to {load:.2} during the run; regressions \
             only warn ***\n"
        );
        if write == Write::Baseline && !force {
            eprintln!("ev-view perf: not writing a baseline (pass --force to anyway)");
            return 2;
        }
    }
    let loaded = loaded.or(after);
    let old = std::fs::read_to_string(baseline_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Baseline>(&s).ok());
    let (table, failures) = report(&results, old.as_ref(), loaded.is_some());
    println!("{table}");
    history::append(&history::Run::new(
        &results,
        load_at_start,
        load(),
        options.interactive,
        failures.len(),
    ));
    println!(
        "{} cases in {:.0}s",
        results.len(),
        start.elapsed().as_secs_f64()
    );
    if let Some(load) = loaded {
        let footer = unverified(&table, load);
        if !footer.is_empty() {
            println!("{footer}");
        }
    }
    if write == Write::Counts {
        let Some(mut baseline) = old else {
            eprintln!("ev-view perf: no baseline to add counts to");
            return 1;
        };
        for (case, t) in &results {
            if let Some(entry) = baseline.cases.get_mut(case.name) {
                entry.allocs = t.allocs;
                entry.instructions = t.instructions;
            }
        }
        return write_baseline(&baseline);
    }
    if write == Write::Baseline {
        let old_note = old.as_ref().map(|b| b.note.clone());
        let mut cases = old.map(|b| b.cases).unwrap_or_default();
        for (case, t) in &results {
            // a provisional run firms up no entry, and fills only those
            // that are missing or provisional.
            let firm = cases.get(case.name).is_some_and(|b| !b.provisional);
            if !(provisional && firm) {
                cases.insert(case.name.to_string(), Timings { provisional, ..*t });
            }
        }
        let baseline = Baseline {
            note: if provisional {
                old_note.unwrap_or_else(machine_note)
            } else {
                machine_note()
            },
            cases,
        };
        return write_baseline(&baseline);
    }
    if failures.is_empty() {
        0
    } else {
        for f in &failures {
            eprintln!("ev-view perf: FAIL {f}");
        }
        1
    }
}

fn write_baseline(baseline: &Baseline) -> i32 {
    let json = serde_json::to_string_pretty(baseline).unwrap() + "\n";
    if let Err(err) = std::fs::write(baseline_path(), json) {
        eprintln!("ev-view perf: write the baseline: {err}");
        return 1;
    }
    println!("wrote {}", baseline_path().display());
    0
}

/// Each case's best timings over the rounds, with its fewest
/// allocations. Rounds go over every case, so that a burst of other
/// work spoils one run of a few cases rather than every run of one; the
/// first round warms caches: fonts, glyphs, allocations.
fn measure(cx: &mut App, chosen: &[&Case], rounds: usize, start: Instant) -> Vec<Timings> {
    let mut best: Vec<Option<Timings>> = vec![None; chosen.len()];
    for round in 0..=rounds {
        for (case, best) in chosen.iter().zip(&mut best) {
            let samples = (case.run)(cx);
            sites::report(case.name, round > 0);
            if round == 0 {
                continue;
            }
            let t = Timings::of(&samples);
            // counts repeat from round to round; the fewest count,
            // whichever round timed best, and the most time on the
            // efficiency cores.
            let allocs = best.map_or(t.allocs, |b| b.allocs.min(t.allocs));
            let instructions =
                best.map_or(t.instructions, |b| fewest(b.instructions, t.instructions));
            let e_share = best.map_or(t.e_share, |b| b.e_share.max(t.e_share));
            if best.is_none_or(|b| t.p95_us < b.p95_us) {
                *best = Some(t);
            }
            *best = best.map(|b| Timings {
                allocs,
                instructions,
                e_share,
                ..b
            });
        }
        eprintln!(
            "ev-view perf: round {round} of {rounds} done at {:.0}s",
            start.elapsed().as_secs_f64()
        );
    }
    best.into_iter()
        .map(|t| t.expect("a timed round"))
        .collect()
}

/// The cases whose names start with one of `only`, or all.
fn chosen(only: &[&str]) -> Vec<&'static Case> {
    cases()
        .into_iter()
        .filter(|case| only.is_empty() || only.iter().any(|p| case.name.starts_with(p)))
        .collect()
}

/// The smaller of two counts that may be missing.
fn fewest(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Compares each result with the baseline and the case's budget, as a
/// table and the reasons to fail.
fn report(
    results: &[(&Case, Timings)],
    baseline: Option<&Baseline>,
    loaded: bool,
) -> (String, Vec<String>) {
    let mut failures = Vec::new();
    let mut table = String::new();
    row(
        &mut table,
        [
            "case", "p50", "p95", "p99", "max", ">8/16ms", "base p95", "change", "budget",
            "allocs", "KB", "change", "kinstr", "change", "E%",
        ]
        .map(String::from),
        "result",
    );
    for (case, now) in results {
        let base = baseline.and_then(|b| b.cases.get(case.name));
        let change = base.map_or_else(
            || "new".to_string(),
            |b| {
                let pct = pct(now.p95_us, b.p95_us);
                format!("{pct:+.0}%")
            },
        );
        let budget = u64::try_from(case.budget.as_micros()).unwrap_or(u64::MAX);
        let mut result = timing_result(case, now, base, loaded, &mut failures);
        // counts hold at any load and in provisional entries, so more
        // allocations always fail.
        let base_allocs = base.and_then(|b| b.allocs);
        if let Some(failure) = alloc_failure(case, now, base_allocs) {
            result = if result.starts_with("ok") {
                "ALLOCS".into()
            } else {
                format!("ALLOCS {result}")
            };
            failures.push(failure);
        }
        let base_instructions = base.and_then(|b| b.instructions);
        if let Some(failure) = instruction_failure(case, now, base_instructions) {
            result = if result.starts_with("ok") {
                "INSTR".into()
            } else {
                format!("INSTR {result}")
            };
            failures.push(failure);
        }
        let count_change = |now: Option<u64>, base: Option<u64>| match (now, base) {
            (Some(a), Some(b)) => format!("{:+.1}%", pct(a, b)),
            (Some(_), None) => "new".into(),
            _ => "-".into(),
        };
        row(
            &mut table,
            [
                case.name.to_string(),
                ms(now.p50_us),
                ms(now.p95_us),
                ms(now.p99_us),
                ms(now.max_us),
                format!("{}/{}", now.over_120hz, now.over_60hz),
                base.map_or_else(|| "-".to_string(), |b| ms(b.p95_us)),
                change,
                ms(budget),
                now.allocs.map_or_else(|| "-".into(), |a| a.to_string()),
                now.alloc_bytes.div_ceil(1024).to_string(),
                count_change(now.allocs, base_allocs),
                now.instructions
                    .map_or_else(|| "-".into(), |i| i.div_ceil(1000).to_string()),
                count_change(now.instructions, base_instructions),
                now.e_share.to_string(),
            ],
            &result,
        );
    }
    if let Some(b) = baseline {
        let _ = write!(table, "baseline: {}", b.note);
    }
    (table, failures)
}

/// The result of a case's timings against the baseline and its budget,
/// adding the reasons to fail to `failures`.
fn timing_result(
    case: &Case,
    now: &Timings,
    base: Option<&Timings>,
    loaded: bool,
    failures: &mut Vec<String>,
) -> String {
    let tolerance = case.tolerance.unwrap_or(TOLERANCE);
    // a busy machine or a provisional entry makes a regression a
    // warning.
    let why = if loaded {
        " (load)"
    } else if base.is_some_and(|b| b.provisional) {
        " (provisional)"
    } else {
        ""
    };
    let warn = !why.is_empty();
    let mut result = String::from("ok");
    if let Some(b) = base {
        let grew = now.p95_us.saturating_sub(b.p95_us);
        if grew > SLACK_US && pct(now.p95_us, b.p95_us) > tolerance * 100.0 {
            result = format!("SLOWER{why}");
            if !warn {
                failures.push(format!(
                    "{}: p95 {} is more than {:.0}% over the baseline {}",
                    case.name,
                    ms(now.p95_us),
                    tolerance * 100.0,
                    ms(b.p95_us)
                ));
            }
        }
    }
    let spiked = base.filter(|b| {
        now.samples >= MAX_SAMPLES
            && b.samples >= MAX_SAMPLES
            && now.max_us > 2 * b.max_us
            && now.max_us - b.max_us > MAX_SLACK_US
    });
    if let Some(b) = spiked {
        if result == "ok" {
            result = format!("MAX{why}");
        }
        if !warn {
            failures.push(format!(
                "{}: max {} is more than twice the baseline {}",
                case.name,
                ms(now.max_us),
                ms(b.max_us)
            ));
        }
    }
    let budget = u64::try_from(case.budget.as_micros()).unwrap_or(u64::MAX);
    if now.p95_us > budget {
        result = format!("OVER BUDGET{}", if loaded { " (load)" } else { "" });
    }
    if now.p95_us > budget && !loaded {
        failures.push(format!(
            "{}: p95 {} is over its budget {}",
            case.name,
            ms(now.p95_us),
            ms(budget)
        ));
    }
    if result == "ok" && base.is_some_and(|b| b.provisional) {
        result = "ok (provisional)".into();
    }
    result
}

/// One line of the report's table.
fn row(table: &mut String, cells: [String; 15], result: &str) {
    const WIDTHS: [usize; 14] = [9, 9, 9, 9, 7, 9, 7, 9, 7, 7, 7, 8, 7, 3];
    let [case, rest @ ..] = cells;
    let _ = write!(table, "{case:<24}");
    for (cell, width) in rest.iter().zip(WIDTHS) {
        let _ = write!(table, " {cell:>width$}");
    }
    let _ = writeln!(table, "  {result}");
}

/// Why a case's allocations per sample fail against the baseline's.
fn alloc_failure(case: &Case, now: &Timings, base: Option<u64>) -> Option<String> {
    let (now, base, tolerance) = (now.allocs?, base?, case.alloc_tolerance?);
    more_allocs(now, base, tolerance).then(|| {
        format!(
            "{}: {now} allocations per sample, more than {:.0}% over the baseline {base}",
            case.name,
            tolerance * 100.0
        )
    })
}

/// Why a case's instructions per sample fail against the baseline's.
/// Cases whose allocations vary with a time budget vary as much here.
fn instruction_failure(case: &Case, now: &Timings, base: Option<u64>) -> Option<String> {
    let (now, base) = (now.instructions?, base?);
    let tolerance = case.alloc_tolerance?.max(INSTRUCTION_TOLERANCE);
    (now > base + INSTRUCTION_SLACK && pct(now, base) > tolerance * 100.0).then(|| {
        format!(
            "{}: {}k instructions per sample, more than {:.0}% over the baseline {}k",
            case.name,
            now.div_ceil(1000),
            tolerance * 100.0,
            base.div_ceil(1000)
        )
    })
}

/// Whether `now` allocations per sample are more than `tolerance` and
/// [`ALLOC_SLACK`] over the baseline's `base`.
fn more_allocs(now: u64, base: u64, tolerance: f64) -> bool {
    now > base + ALLOC_SLACK && pct(now, base) > tolerance * 100.0
}

/// What a run at high load leaves unchecked, loud enough not to miss:
/// the cases whose regressions only warned, and how to check them.
fn unverified(table: &str, load: f64) -> String {
    let slower: Vec<&str> = table
        .lines()
        .filter(|line| line.ends_with("(load)"))
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    if slower.is_empty() {
        return String::new();
    }
    let rule = "*".repeat(72);
    format!(
        "\n{rule}\nUNVERIFIED: {} {} slower at load {load:.2}: {}\nrerun quietly: ./view/target/release/ev-view perf {}\n{rule}",
        slower.len(),
        if slower.len() == 1 { "case" } else { "cases" },
        slower.join(", "),
        slower.join(" "),
    )
}

#[allow(clippy::cast_precision_loss)]
fn pct(now: u64, base: u64) -> f64 {
    (now as f64 / base.max(1) as f64 - 1.0) * 100.0
}

#[allow(clippy::cast_precision_loss)]
fn ms(us: u64) -> String {
    format!("{:.3}ms", us as f64 / 1e3)
}

/// The 1-minute load average, from `sysctl vm.loadavg`.
fn load() -> Option<f64> {
    let out = Command::new("sysctl")
        .args(["-n", "vm.loadavg"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.split_whitespace()
        .find_map(|word| word.parse::<f64>().ok())
}

/// Waits a while for a busy machine to calm down; returns the load if it
/// stays too high.
fn wait_for_quiet() -> Option<f64> {
    let start = Instant::now();
    loop {
        let load = load()?;
        if load <= MAX_LOAD {
            return None;
        }
        if start.elapsed() >= LOAD_WAIT {
            return Some(load);
        }
        eprintln!("ev-view perf: load {load:.2}, waiting for it to fall under {MAX_LOAD}");
        std::thread::sleep(Duration::from_secs(5));
    }
}

fn machine_note() -> String {
    let sh = |cmd: &str, args: &[&str]| {
        Command::new(cmd)
            .args(args)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default()
    };
    format!(
        "{} ({}), macOS {}, load {:.2}, at {}",
        sh("sysctl", &["-n", "machdep.cpu.brand_string"]),
        sh("sysctl", &["-n", "hw.model"]),
        sh("sw_vers", &["-productVersion"]),
        load().unwrap_or(0.0),
        sh("git", &["describe", "--always", "--dirty"]),
    )
}

/// The size of the window the cases draw in, as the app opens.
pub const WINDOW: (f32, f32) = (1440., 900.);

/// Opens a hidden window whose root view `build` makes.
pub fn window<V: Render + 'static>(
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> WindowHandle<V> {
    let bounds = Bounds::centered(None, size(px(WINDOW.0), px(WINDOW.1)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            show: false,
            focus: false,
            ..Default::default()
        },
        |window, cx| build(window, cx),
    )
    .expect("open a window")
}

/// Draws a frame of `window` as GPUI does for the display: render,
/// layout, prepaint and paint, then drops the frame's elements.
pub fn draw(cx: &mut App, window: impl Into<AnyWindowHandle>) -> Sample {
    // diagram layers a frame asked for are ready by the next, as workers
    // make them while the app runs; these frames run without its loop.
    crate::diagram::settle(cx);
    window
        .into()
        .update(cx, |_, window, cx| {
            let start = Timer::start();
            window.draw(cx).clear();
            start.stop()
        })
        .expect("draw the window")
}

/// One sample of a case: how long it took and what it allocated.
#[derive(Debug, Clone, Copy, Default)]
pub struct Sample {
    pub took: Duration,
    /// On the thread that timed it: the work of a frame runs there.
    pub allocs: alloc::Count,
    /// What that thread retired meanwhile.
    pub cpu: cpu::Count,
}

impl std::ops::Add for Sample {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            took: self.took + other.took,
            allocs: self.allocs + other.allocs,
            cpu: self.cpu + other.cpu,
        }
    }
}

/// The average of a sample that ran its work `n` times.
impl std::ops::Div<u32> for Sample {
    type Output = Self;

    fn div(self, n: u32) -> Self {
        Self {
            took: self.took / n,
            allocs: self.allocs / n,
            cpu: self.cpu / n,
        }
    }
}

impl std::iter::Sum for Sample {
    fn sum<I: Iterator<Item = Self>>(iter: I) -> Self {
        iter.fold(Self::default(), |a, b| a + b)
    }
}

impl<'a> std::iter::Sum<&'a Sample> for Sample {
    fn sum<I: Iterator<Item = &'a Self>>(iter: I) -> Self {
        iter.copied().sum()
    }
}

/// Times one sample of a case and counts what it allocates.
pub struct Timer {
    allocs: alloc::Count,
    cpu: cpu::Count,
    start: Instant,
}

impl Timer {
    pub fn start() -> Self {
        sites::timing(true);
        let cpu = cpu::counted();
        Self {
            allocs: alloc::counted(),
            cpu,
            start: Instant::now(),
        }
    }

    pub fn stop(self) -> Sample {
        let took = self.start.elapsed();
        sites::timing(false);
        let allocs = alloc::counted() - self.allocs;
        Sample {
            took,
            allocs,
            cpu: cpu::counted() - self.cpu,
        }
    }
}

/// Closes a window a case opened.
pub fn close(cx: &mut App, window: impl Into<AnyWindowHandle>) {
    let _ = window
        .into()
        .update(cx, |_, window, _| window.remove_window());
}

/// The first frame of `n` windows whose root views `build` makes, then
/// closes them. macOS draws a window's first frame as it opens, so each
/// sample times opening the hidden window, about 6 ms (`window.open`),
/// and drawing it until it is ready.
pub fn first_frames<V: Render + 'static>(
    cx: &mut App,
    n: usize,
    mut build: impl FnMut(&mut App) -> Entity<V>,
) -> Vec<Sample> {
    (0..n)
        .map(|_| {
            let view = build(cx);
            let start = Timer::start();
            let window = window(cx, |_, _| view);
            draw(cx, window);
            let took = start.stop();
            close(cx, window);
            took
        })
        .collect()
}

/// What opening a hidden window costs, with an empty view.
fn window_open(cx: &mut App) -> Vec<Sample> {
    first_frames(cx, 10, |cx| cx.new(|_| Empty))
}

struct Empty;

impl Render for Empty {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        gpui::div()
    }
}

/// A client that reaches no server, for views the cases feed.
pub fn offline_client() -> ev_client::Client {
    ev_client::Client::new(
        ev_client::Endpoint::Socket("/nonexistent/ev-view-perf.sock".into()),
        "ev-view-perf",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: &mut App) -> Vec<Sample> {
        Vec::new()
    }

    /// A regression at high load only warns, so the run ends by naming
    /// the cases it could not check.
    #[test]
    fn a_busy_run_names_what_it_left_unverified() {
        let slow = Case::new("a.slow", 10_000, none);
        let fine = Case::new("b.fine", 10_000, none);
        let at = |p95_us| Timings {
            p50_us: p95_us,
            p95_us,
            p99_us: p95_us,
            max_us: p95_us,
            samples: 5,
            over_120hz: 0,
            over_60hz: 0,
            allocs: Some(100),
            alloc_bytes: 0,
            instructions: None,
            e_share: 0,
            provisional: false,
        };
        let baseline = Baseline {
            note: String::new(),
            cases: [
                ("a.slow".to_string(), at(1000)),
                ("b.fine".to_string(), at(1000)),
            ]
            .into(),
        };
        let results = [(&slow, at(2000)), (&fine, at(1000))];
        let (table, failures) = report(&results, Some(&baseline), true);
        assert!(failures.is_empty(), "a busy run fails nothing");
        let footer = unverified(&table, 7.5);
        assert!(
            footer.contains("UNVERIFIED: 1 case slower at load 7.50: a.slow"),
            "{footer}"
        );
        assert!(footer.contains("perf a.slow"), "{footer}");
        let (quiet, _) = report(&results, Some(&baseline), false);
        assert_eq!(unverified(&quiet, 1.0), "", "a quiet run fails instead");
    }

    /// Allocation counts hold at any load, so more of them fail even
    /// on a busy machine, unless the case's work splits at a time
    /// budget.
    #[test]
    fn more_allocations_fail_at_any_load() {
        let at = |allocs| Timings {
            p50_us: 1000,
            p95_us: 1000,
            p99_us: 1000,
            max_us: 1000,
            samples: 5,
            over_120hz: 0,
            over_60hz: 0,
            allocs: Some(allocs),
            alloc_bytes: 0,
            instructions: None,
            e_share: 0,
            provisional: true,
        };
        let gated = Case::new("a.gated", 10_000, none);
        let ungated = Case::new("b.ungated", 10_000, none).allocs_ungated();
        let baseline = Baseline {
            note: String::new(),
            cases: [
                ("a.gated".to_string(), at(1000)),
                ("b.ungated".to_string(), at(1000)),
            ]
            .into(),
        };
        let results = [(&gated, at(1100)), (&ungated, at(2000))];
        let (table, failures) = report(&results, Some(&baseline), true);
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert!(
            failures[0].starts_with("a.gated: 1100 allocations"),
            "{failures:?}"
        );
        assert!(table.contains("ALLOCS"), "{table}");
        let drift = [(&gated, at(1005)), (&ungated, at(1000))];
        let (_, failures) = report(&drift, Some(&baseline), false);
        assert!(failures.is_empty(), "half a percent is drift: {failures:?}");
        assert!(more_allocs(10, 5, 0.01), "a few more on a small count");
        assert!(!more_allocs(9, 5, 0.01), "within the slack");
    }
}
