//! `ev-view perf`: times the viewer's cases in release, compares each to
//! the baseline in view/perf-baseline.json, and fails when one got
//! slower. `make view-perf` runs it; `make view-perf-baseline` rewrites
//! the baseline.
//!
//! Render cases draw real views through GPUI's macOS platform in a
//! hidden window: render, layout, prepaint and paint into a scene, with
//! CoreText shaping text, but without the GPU. GPUI's test platform
//! shapes no text, so it would hide the cost of text.
//!
//! A case is a function that returns one duration per sample, listed in
//! the `CASES` of the module whose views it builds.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::process::Command;
use std::time::{Duration, Instant};

use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Entity, Render, Window, WindowBounds,
    WindowHandle, WindowOptions, px, size,
};
use serde::{Deserialize, Serialize};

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
/// Rounds over the cases after a warmup; each case's best p95 counts.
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
    /// Returns one duration per sample, such as a frame.
    pub run: fn(&mut App) -> Vec<Duration>,
}

impl Case {
    pub const fn new(
        name: &'static str,
        budget_us: u64,
        run: fn(&mut App) -> Vec<Duration>,
    ) -> Self {
        Self {
            name,
            budget: Duration::from_micros(budget_us),
            tolerance: None,
            run,
        }
    }
}

/// What every run times first: the cost under the window cases.
const WINDOW_CASES: &[Case] = &[Case::new("window.open", 20_000, window_open)];

fn cases() -> Vec<&'static Case> {
    [
        WINDOW_CASES,
        crate::session::perf::CASES,
        crate::root::perf::CASES,
        crate::memory::perf::CASES,
        crate::processes::perf::CASES,
        crate::voice::perf::CASES,
        crate::file_editor::perf::CASES,
        crate::file_preview::perf::CASES,
        crate::session::exploring::perf::CASES,
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// p50, p95, p99 and max of a run, in microseconds, and how many of
/// its samples miss a frame at 120 and 60 Hz: jank that p95 hides.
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
    /// Recorded on a busy machine: the gate only warns against it until
    /// `make view-perf-baseline` records it on a quiet one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub provisional: bool,
}

impl Timings {
    pub fn of(mut samples: Vec<Duration>) -> Self {
        assert!(!samples.is_empty(), "a case returned no samples");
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

/// Runs `ev-view perf [--write-baseline [--provisional]] [--force]
/// [CASE_PREFIX...]` in `cx` and exits. `--provisional` records missing
/// or provisional entries whatever the load, as warnings only.
pub fn main(args: &[String], cx: &mut App) -> ! {
    let write = args.iter().any(|a| a == "--write-baseline");
    let force = args.iter().any(|a| a == "--force");
    let provisional = args.iter().any(|a| a == "--provisional");
    let only: Vec<&str> = args
        .iter()
        .filter(|a| !a.starts_with("--"))
        .map(String::as_str)
        .collect();
    let code = match Lock::take() {
        Ok(lock) => {
            let code = run(cx, write, force || provisional, provisional, &only);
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

fn run(cx: &mut App, write: bool, force: bool, provisional: bool, only: &[&str]) -> i32 {
    let loaded = wait_for_quiet();
    if let Some(load) = loaded {
        let msg =
            format!("1-minute load is {load:.2} (over {MAX_LOAD}): other work skews the timings");
        if write && !force {
            eprintln!("ev-view perf: {msg}; not writing a baseline (pass --force to anyway)");
            return 2;
        }
        eprintln!("\n*** WARNING: {msg}; regressions only warn ***\n");
    }
    let start = Instant::now();
    let chosen: Vec<&Case> = cases()
        .into_iter()
        .filter(|case| only.is_empty() || only.iter().any(|p| case.name.starts_with(p)))
        .collect();
    // rounds over every case, so that a burst of other work spoils one
    // run of a few cases rather than every run of one; the first round
    // warms caches: fonts, glyphs, allocations.
    let mut best: Vec<Option<Timings>> = vec![None; chosen.len()];
    for round in 0..=RUNS {
        for (case, best) in chosen.iter().zip(&mut best) {
            let samples = (case.run)(cx);
            if round == 0 {
                continue;
            }
            let t = Timings::of(samples);
            if best.is_none_or(|b| t.p95_us < b.p95_us) {
                *best = Some(t);
            }
        }
        eprintln!(
            "ev-view perf: round {round} of {RUNS} done at {:.0}s",
            start.elapsed().as_secs_f64()
        );
    }
    let results: Vec<(&Case, Timings)> = chosen
        .into_iter()
        .zip(best)
        .map(|(case, t)| (case, t.expect("a timed round")))
        .collect();
    // other work that started during the run skews it as much; the run
    // itself keeps a core busy.
    let after = load().filter(|&l| loaded.is_none() && l > MAX_LOAD + 1.0);
    if let Some(load) = after {
        eprintln!(
            "\n*** WARNING: 1-minute load rose to {load:.2} during the run; regressions \
             only warn ***\n"
        );
        if write && !force {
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
    if write {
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
        let json = serde_json::to_string_pretty(&baseline).unwrap() + "\n";
        if let Err(err) = std::fs::write(baseline_path(), json) {
            eprintln!("ev-view perf: write the baseline: {err}");
            return 1;
        }
        println!("wrote {}", baseline_path().display());
        return 0;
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

/// Compares each result with the baseline and the case's budget, as a
/// table and the reasons to fail.
fn report(
    results: &[(&Case, Timings)],
    baseline: Option<&Baseline>,
    loaded: bool,
) -> (String, Vec<String>) {
    let mut failures = Vec::new();
    let mut table = String::new();
    let _ = writeln!(
        table,
        "{:<24} {:>9} {:>9} {:>9} {:>9} {:>7} {:>9} {:>7} {:>9}  result",
        "case", "p50", "p95", "p99", "max", ">8/16ms", "base p95", "change", "budget"
    );
    for (case, now) in results {
        let base = baseline.and_then(|b| b.cases.get(case.name));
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
        let change = base.map_or_else(
            || "new".to_string(),
            |b| {
                let pct = pct(now.p95_us, b.p95_us);
                format!("{pct:+.0}%")
            },
        );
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
        let _ = writeln!(
            table,
            "{:<24} {:>9} {:>9} {:>9} {:>9} {:>7} {:>9} {:>7} {:>9}  {result}",
            case.name,
            ms(now.p50_us),
            ms(now.p95_us),
            ms(now.p99_us),
            ms(now.max_us),
            format!("{}/{}", now.over_120hz, now.over_60hz),
            base.map_or_else(|| "-".to_string(), |b| ms(b.p95_us)),
            change,
            ms(budget),
        );
    }
    if let Some(b) = baseline {
        let _ = write!(table, "baseline: {}", b.note);
    }
    (table, failures)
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
pub fn draw(cx: &mut App, window: impl Into<AnyWindowHandle>) -> Duration {
    window
        .into()
        .update(cx, |_, window, cx| {
            let start = Instant::now();
            window.draw(cx).clear();
            start.elapsed()
        })
        .expect("draw the window")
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
) -> Vec<Duration> {
    (0..n)
        .map(|_| {
            let view = build(cx);
            let start = Instant::now();
            let window = window(cx, |_, _| view);
            draw(cx, window);
            let took = start.elapsed();
            close(cx, window);
            took
        })
        .collect()
}

/// What opening a hidden window costs, with an empty view.
fn window_open(cx: &mut App) -> Vec<Duration> {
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

    fn none(_: &mut App) -> Vec<Duration> {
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
}
