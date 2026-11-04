//! Where a case allocates: `EV_ALLOC_SITES=N ev-view perf CASE...`,
//! built with `--features alloc-sites`, captures the stack of every
//! Nth allocation made while a [`Timer`] runs, then prints each case's
//! top call sites by count and by bytes, split by owner (ev-view's
//! crates, ev-gui, taffy, others), and the frees and reallocations of its
//! timed spans. It runs one round after the warmup and exits. Sampling
//! slows the case, so its timings mean nothing; its allocation counts
//! move by the few the sampler makes.
//!
//! Release builds keep only symbol names, so a function inlined into
//! its caller counts as the caller. For inlined frames and `file:line`,
//! build with `CARGO_PROFILE_RELEASE_DEBUG=line-tables-only` (into
//! another target directory: it rebuilds everything).
//!
//! [`Timer`]: super::Timer
#![allow(unsafe_code)]
// shares and averages of counts far below 2^52.
#![allow(clippy::cast_precision_loss)]

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Frames kept per stack, from the allocator out.
const DEPTH: usize = 40;
/// Sites printed per table.
const TOP: usize = 15;

/// Capture every Nth allocation; 0 is off. Only the perf command sets
/// it, before any case runs.
static EVERY: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
struct Stack {
    bytes: usize,
    len: usize,
    ips: [usize; DEPTH],
}

#[derive(Clone, Copy, Default)]
struct Stats {
    /// Whether a timer runs on this thread.
    timing: bool,
    /// Whether the sampler itself runs: its allocations pass through.
    inside: bool,
    /// Allocations until the next capture.
    left: u64,
    samples: u64,
    allocs: u64,
    bytes: u64,
    frees: u64,
    reallocs: u64,
    grown: u64,
}

thread_local! {
    static STATS: Cell<Stats> = const { Cell::new(Stats {
        timing: false, inside: false, left: 0, samples: 0, allocs: 0,
        bytes: 0, frees: 0, reallocs: 0, grown: 0,
    }) };
    static STACKS: RefCell<Vec<Stack>> = const { RefCell::new(Vec::new()) };
}

/// Turns sampling on from `EV_ALLOC_SITES`; whether it is on.
pub fn start() -> bool {
    let every = std::env::var("EV_ALLOC_SITES")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    if every > 0 {
        STACKS.with(|s| s.borrow_mut().reserve(1 << 16));
        EVERY.store(every, Relaxed);
    }
    every > 0
}

#[inline]
pub fn on() -> bool {
    EVERY.load(Relaxed) != 0
}

/// Marks a timed sample's start or end on this thread.
pub fn timing(yes: bool) {
    if !on() {
        return;
    }
    update(|s| {
        s.timing = yes;
        if yes {
            s.samples += 1;
        }
    });
}

fn update(f: impl FnOnce(&mut Stats)) {
    let _ = STATS.try_with(|c| {
        let mut s = c.get();
        f(&mut s);
        c.set(s);
    });
}

fn timed() -> Option<Stats> {
    STATS
        .try_with(Cell::get)
        .ok()
        .filter(|s| s.timing && !s.inside)
}

// kept out of the allocator's fast path, which runs while sampling is off.
#[cold]
#[inline(never)]
pub fn alloc(bytes: usize) {
    let Some(mut s) = timed() else { return };
    s.allocs += 1;
    s.bytes += bytes as u64;
    let capture = s.left == 0;
    s.left = if capture {
        EVERY.load(Relaxed) - 1
    } else {
        s.left - 1
    };
    s.inside = capture;
    let _ = STATS.try_with(|c| c.set(s));
    if capture {
        record(bytes);
        update(|s| s.inside = false);
    }
}

// kept out of the allocator's fast path, which runs while sampling is off.
#[cold]
#[inline(never)]
pub fn realloc(old: usize, new: usize) {
    update(|s| {
        if s.timing && !s.inside {
            s.reallocs += 1;
            s.grown += new.saturating_sub(old) as u64;
        }
    });
    alloc(new);
}

// kept out of the allocator's fast path, which runs while sampling is off.
#[cold]
#[inline(never)]
pub fn free() {
    update(|s| {
        if s.timing && !s.inside {
            s.frees += 1;
        }
    });
}

fn record(bytes: usize) {
    let mut stack = Stack {
        bytes,
        len: 0,
        ips: [0; DEPTH],
    };
    // SAFETY: only this thread walks its own stack here, and the
    // closure neither panics nor allocates.
    unsafe {
        backtrace::trace_unsynchronized(|frame| {
            stack.ips[stack.len] = frame.ip() as usize;
            stack.len += 1;
            stack.len < DEPTH
        });
    }
    let _ = STACKS.try_with(|s| s.borrow_mut().push(stack));
}

/// Who a frame belongs to: the crate of the function, or of the trait
/// for a primitive's or a generic's impl (`<str as ToString>`).
fn owner(name: &str) -> &str {
    let name = name.trim_start_matches(['<', '&']);
    let name = name.strip_prefix("mut ").unwrap_or(name);
    let head = name.split("::").next().unwrap_or(name);
    if let Some((ty, rest)) = head.split_once(" as ")
        && !ty.contains(['_', ':'])
        && (ty.len() == 1
            || ty
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()))
    {
        return rest.trim_start_matches(['<', '&']);
    }
    head.split(['<', ' ']).next().unwrap_or(head)
}

/// The crate a source file belongs to, from its path: a registry crate
/// (`smallvec-1.15.1/src`), one of the workspace's (`crates/ev-view/src`), or
/// the standard library (`/rustc/`).
fn crate_of(path: &str) -> Option<String> {
    if path.starts_with("/rustc/") || path.contains("/lib/rustlib/") {
        return Some("std".into());
    }
    let dir = path.rsplit_once("/src/")?.0.rsplit('/').next()?;
    let name = match dir.rsplit_once('-') {
        Some((name, version)) if version.starts_with(|c: char| c.is_ascii_digit()) => name,
        _ => dir,
    };
    Some(name.replace('-', "_"))
}

/// Frames that only pass an allocation on.
fn plumbing(frame: &Frame) -> bool {
    let c = frame.crate_.as_str();
    frame.bench
        || matches!(
            c,
            "alloc" | "core" | "std" | "hashbrown" | "smallvec" | "backtrace" | "arrayvec"
        )
        || c.starts_with("__rust")
        || c.starts_with("_rust")
        || c.starts_with("rust_")
        || c.contains("malloc")
}

fn ev(frame: &Frame) -> bool {
    frame.crate_.starts_with("ev_") && !frame.bench
}

fn short(name: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for c in name.chars() {
        // generics make names unreadable; keep their outer shape.
        match c {
            '<' if depth > 0 || !out.is_empty() && !out.ends_with(['<', ' ']) => {
                depth += 1;
                if depth == 1 {
                    out.push_str("<..>");
                }
            }
            '>' if depth > 0 => depth -= 1,
            _ if depth > 0 => {}
            _ => out.push(c),
        }
    }
    if out.len() > 100 {
        let cut = out.floor_char_boundary(100);
        out.truncate(cut);
        out.push_str("..");
    }
    out
}

#[derive(Default, Clone, Copy)]
struct Tally {
    n: u64,
    bytes: u64,
}

impl Tally {
    fn add(&mut self, bytes: usize) {
        self.n += 1;
        self.bytes += bytes as u64;
    }
}

/// Prints `case`'s sites if `print`, and forgets them.
pub fn report(case: &str, print: bool) {
    if !on() {
        return;
    }
    update(|s| s.inside = true);
    if !print {
        STACKS.with(|s| s.borrow_mut().clear());
        update(|s| *s = Stats::default());
        return;
    }
    let stats = STATS.with(Cell::get);
    let stacks = STACKS.with(|s| std::mem::take(&mut *s.borrow_mut()));
    let mut names: HashMap<usize, Vec<Frame>> = HashMap::new();
    let mut sites: HashMap<String, Tally> = HashMap::new();
    let mut owners: HashMap<String, Tally> = HashMap::new();
    let mut under: HashMap<String, Tally> = HashMap::new();
    for stack in &stacks {
        for ip in &stack.ips[..stack.len] {
            names.entry(*ip).or_insert_with(|| symbols(*ip));
        }
        let frames: Vec<&Frame> = stack.ips[..stack.len]
            .iter()
            .flat_map(|ip| &names[ip])
            .collect();
        let site = frames.iter().find(|f| !plumbing(f)).copied();
        let caller = frames.iter().find(|f| ev(f)).map(|f| f.name.as_str());
        let name = site.map_or("?", |f| f.name.as_str());
        let who = site.map_or("?", |f| f.crate_.as_str());
        owners.entry(who.to_string()).or_default().add(stack.bytes);
        let at = site.and_then(|f| f.at.as_deref()).unwrap_or_default();
        let key = match caller {
            Some(c) if c != name => format!("{}{at} [via {}]", short(name), short(c)),
            _ => format!("{}{at}", short(name)),
        };
        sites.entry(key).or_default().add(stack.bytes);
        if let Some(c) = caller {
            under.entry(short(c)).or_default().add(stack.bytes);
        }
    }
    let mut out = String::new();
    let every = EVERY.load(Relaxed);
    let per = |n: u64| n as f64 / stats.samples.max(1) as f64;
    let _ = writeln!(
        out,
        "\n== {case}: {} timers; per timer {:.0} allocs, {:.0} KB, {:.0} frees, \
         {:.0} reallocs growing {:.1} KB; {} stacks (1 in {every})",
        stats.samples,
        per(stats.allocs),
        per(stats.bytes) / 1024.,
        per(stats.frees),
        per(stats.reallocs),
        per(stats.grown) / 1024.,
        stacks.len(),
    );
    let total = Tally {
        n: stacks.len() as u64,
        bytes: stacks.iter().map(|s| s.bytes as u64).sum(),
    };
    table(&mut out, "owner", &owners, total, false);
    table(&mut out, "site by count", &sites, total, false);
    table(&mut out, "site by bytes", &sites, total, true);
    table(
        &mut out,
        "innermost ev frame, all owners below it",
        &under,
        total,
        false,
    );
    eprint!("{out}");
    update(|s| {
        *s = Stats {
            timing: s.timing,
            ..Stats::default()
        };
    });
}

fn table(
    out: &mut String,
    title: &str,
    rows: &HashMap<String, Tally>,
    total: Tally,
    by_bytes: bool,
) {
    let mut rows: Vec<(&String, &Tally)> = rows.iter().collect();
    rows.sort_by_key(|(name, t)| {
        (
            std::cmp::Reverse(if by_bytes { t.bytes } else { t.n }),
            *name,
        )
    });
    let _ = writeln!(out, "-- {title}: count% bytes% site");
    for (name, t) in rows.iter().take(TOP) {
        let _ = writeln!(
            out,
            "{:5.1} {:5.1}  {name}",
            100. * t.n as f64 / total.n.max(1) as f64,
            100. * t.bytes as f64 / total.bytes.max(1) as f64,
        );
    }
}

/// A function on a stack, and where in it when debug info says.
struct Frame {
    name: String,
    crate_: String,
    /// Whether the frame is this sampler's or the counting allocator's.
    bench: bool,
    /// ` @file.rs:line`, from debug info.
    at: Option<String>,
}

/// The functions at `ip`, innermost (inlined) first.
fn symbols(ip: usize) -> Vec<Frame> {
    let mut frames = Vec::new();
    backtrace::resolve(ip as *mut c_void, |symbol| {
        if let Some(name) = symbol.name() {
            let name = format!("{name:#}");
            let path = symbol.filename().map(|f| f.to_string_lossy().into_owned());
            let at = path
                .as_deref()
                .and_then(|p| p.rsplit('/').next())
                .zip(symbol.lineno())
                .map(|(file, line)| format!(" @{file}:{line}"));
            let bench = name.contains("bench::alloc")
                || name.contains("bench::sites")
                || path.as_deref().is_some_and(|p| {
                    p.ends_with("bench/alloc.rs") || p.ends_with("bench/sites.rs")
                });
            frames.push(Frame {
                crate_: path
                    .as_deref()
                    .and_then(crate_of)
                    .unwrap_or_else(|| owner(&name).to_string()),
                bench,
                name,
                at,
            });
        }
    });
    if frames.is_empty() {
        frames.push(Frame {
            name: format!("{ip:#x}"),
            crate_: "?".into(),
            bench: false,
            at: None,
        });
    }
    frames
}
