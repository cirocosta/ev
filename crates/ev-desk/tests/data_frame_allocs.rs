//! The frames that take in new data. A steady frame allocates nothing
//! (`desk_no_alloc.rs`); a frame that shows one more turn of the session
//! must allocate for the new text and its layout, and for nothing that
//! was already there. The bound is what those frames cost today, so an
//! allocation added to per-frame bookkeeping fails here.

mod common;

use std::time::{Duration, Instant};

use common::{Rig, journal, more_turns};
use ev_gauge::alloc::{Counting, thread_counts};

#[global_allocator]
static ALLOC: Counting = Counting;

/// The instant the journal rigs stand at: after the fixtures' events.
const NOW_MS: i64 = 1_792_324_800_000;

/// How many appended turns are measured.
const TURNS: usize = 12;

/// The most allocations the frames of one taken-in turn may make, over
/// the measured turns. It stood at 56 when the test was written; lower
/// it as allocations go, never raise it to make a change pass.
const BOUND: u64 = 40;

thread_local! {
    /// The backtraces of the allocations, when `EV_ALLOC_SITES` is set.
    static TRACES: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Allocations the closure made on this thread. With `EV_ALLOC_SITES`
/// set, it also keeps where each came from, for `list_sites`.
fn allocations(work: impl FnOnce()) -> u64 {
    let tracing = std::env::var_os("EV_ALLOC_SITES").is_some();
    let before = thread_counts().0;
    if tracing {
        ev_gauge::alloc::arm_trace();
    }
    work();
    let made = thread_counts().0 - before;
    if tracing {
        let traces = ev_gauge::alloc::take_trace();
        TRACES.with(|all| all.borrow_mut().extend(traces));
    }
    made
}

/// Prints the allocation sites of the measured turns, largest first,
/// per turn: a diagnostic run (`EV_ALLOC_SITES=1 cargo test -p ev-desk
/// --test data_frame_allocs -- --nocapture`), not a check.
fn list_sites(turns: usize) {
    let traces = TRACES.with(|all| std::mem::take(&mut *all.borrow_mut()));
    for (count, site) in ev_gauge::alloc::sites(&traces, &["ev_desk", "ev_ui", "ev_live"], 3)
        .iter()
        .take(40)
    {
        eprintln!(
            "{:6.2} {site}",
            f64::from(u32::try_from(*count).unwrap_or(u32::MAX))
                / f64::from(u32::try_from(turns).unwrap_or(1))
        );
    }
}

/// Appends one turn, then draws frames until the window shows it and
/// asks for no more. Returns the allocations of those frames.
fn take_in(rig: &mut Rig, bus: &common::Bus, done: usize) -> u64 {
    let events = rig.desk().feed().expect("feed").snapshot().events;
    bus.append(&more_turns(
        done,
        &[("a prompt of a few words", "an answer of a few more words")],
    ));
    let window = rig.window;
    let started = Instant::now();
    let mut total = 0;
    let mut seen = false;
    loop {
        rig.script.wake_pending();
        rig.pool.run_pending(usize::MAX);
        let mut drew = false;
        total += allocations(|| drew = rig.script.frame(window));
        seen |= rig.desk().feed().expect("feed").snapshot().events > events;
        if seen && !drew {
            return total;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "the turn never arrived"
        );
        if !drew {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

#[test]
fn a_frame_that_takes_in_a_turn_allocates_within_its_bound() {
    let (rig, bus) = Rig::with_bus_at(&journal(&[("first", "one")]), NOW_MS);
    let mut rig = rig;
    rig.firehose.pause_live();
    rig.pump();
    rig.desk().show_details();
    rig.pump();
    // the first turns build what later ones reuse
    for done in 1..5 {
        take_in(&mut rig, &bus, done);
    }
    TRACES.with(|all| all.borrow_mut().clear());
    let counts: Vec<u64> = (5..5 + TURNS)
        .map(|done| take_in(&mut rig, &bus, done))
        .collect();
    eprintln!("allocations per taken-in turn: {counts:?}");
    if std::env::var_os("EV_ALLOC_SITES").is_some() {
        list_sites(TURNS);
    }
    let worst = counts.iter().copied().max().unwrap_or(0);
    assert!(
        worst <= BOUND,
        "a taken-in turn allocated {worst} times, over {BOUND}: {counts:?}; \
         EV_ALLOC_SITES=1 lists where"
    );
}
