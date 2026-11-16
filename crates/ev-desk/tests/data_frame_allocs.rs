//! The frames that take in new data. A steady frame allocates nothing
//! (`desk_no_alloc.rs`); a frame that shows one more turn of the session
//! must allocate for the new text and its layout, and for nothing that
//! was already there. The bound is what those frames cost today, so an
//! allocation added to per-frame bookkeeping fails here.
//!
//! This is its own test target, not a module of `desk`: it installs a
//! global allocator and arms an allocation trace, which no other test
//! may share.

#[path = "desk/common/mod.rs"]
mod common;

use std::time::{Duration, Instant};

use common::{Rig, journal};
use ev_gauge::alloc::{Counting, thread_counts};

#[global_allocator]
static ALLOC: Counting = Counting;

/// The instant the journal rigs stand at: after the fixtures' events.
const NOW_MS: i64 = 1_792_324_800_000;

/// How many appended turns are measured.
const TURNS: usize = 12;

/// The most allocations the frames of one taken-in turn may make, at the
/// median of the measured turns. Lower it as allocations go, never raise it to
/// make a change pass; the commit that lowers it says what went.
const BOUND: u64 = 30;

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

/// The events of turn `n` (from 0): a prompt, a read of one of three
/// files, and an answer, so that the panel's tools and files change too.
fn turn(n: usize) -> String {
    use serde_json::json;
    // the journal's own first turn took seq 1 to 6
    let mut seq = 6 + 7 * n;
    let (input, id, call) = (format!("xi{n}"), format!("xt{n}"), format!("xc{n}"));
    let path = format!("/w/src/file{}.rs", n % 3);
    let mut lines = Vec::new();
    let mut push = |kind: &str, body: serde_json::Value| {
        seq += 1;
        let mut line = json!({"seq": seq, "time": "2026-10-18T10:00:00Z", "type": kind});
        line[kind.replace('.', "_")] = body;
        lines.push(line.to_string());
    };
    let prompt = "a prompt of a few words";
    push(
        "input",
        json!({"id": input, "text": prompt, "mode": "queue"}),
    );
    push("turn.start", json!({"id": id}));
    push(
        "message",
        json!({"role": "user", "text": prompt, "input": input}),
    );
    push(
        "message",
        json!({"role": "assistant", "tool_calls": [{"id": call, "name": "read_file",
            "arguments": {"path": path}}]}),
    );
    push(
        "message",
        json!({"role": "tool", "tool_call_id": call, "text": "ok"}),
    );
    push(
        "message",
        json!({"role": "assistant", "text": "an answer of a few more words"}),
    );
    push(
        "turn.end",
        json!({"id": id, "status": "done", "usage": {"input_tokens": 10, "output_tokens": 5}}),
    );
    lines.join("\n")
}

/// Appends one turn, then draws frames until the window shows it and
/// asks for no more. Returns the allocations of those frames.
fn take_in(rig: &mut Rig, bus: &common::Bus, done: usize) -> u64 {
    let events = rig.desk().feed().expect("feed").facts().events;
    bus.append(&turn(done));
    let window = rig.window;
    let started = Instant::now();
    let mut total = 0;
    let mut seen = false;
    loop {
        rig.script.wake_pending();
        rig.pool.run_pending(usize::MAX);
        let mut drew = false;
        total += allocations(|| drew = rig.script.frame(window));
        seen |= rig.desk().feed().expect("feed").facts().events > events;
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
    // Details consumes current owner facts while hidden feed rows stay retained.
    // the first turns build what later ones reuse
    for done in 0..5 {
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
    // the median: one turn in a dozen draws a frame more or less as the
    // runtime's publish lands, and costs a few allocations
    let mut sorted = counts.clone();
    sorted.sort_unstable();
    let median = sorted[sorted.len() / 2];
    assert!(
        median <= BOUND,
        "a taken-in turn allocated {median} times at the median, over {BOUND}: {counts:?}; \
         EV_ALLOC_SITES=1 lists where"
    );
}

/// A turn that runs: its prompt is in, its answer streams.
fn running() -> String {
    [
        r#"{"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{"id":"0123456789abcdef0123456789abcdef","cwd":"/w","settings":{"model":"m","permissions":"ask"}}}"#,
        r#"{"seq":2,"time":"2026-10-18T10:00:00Z","type":"input","input":{"id":"i1","text":"write","mode":"queue"}}"#,
        r#"{"seq":3,"time":"2026-10-18T10:00:00Z","type":"turn.start","turn_start":{"id":"t"}}"#,
        r#"{"seq":4,"time":"2026-10-18T10:00:00Z","type":"message","message":{"role":"user","text":"write","input":"i1"}}"#,
    ]
    .join("\n")
}

/// Appends a streamed chunk at `offset`, then draws frames until the
/// window shows it and asks for no more. Returns the allocations of those
/// frames and the chunk's length.
fn take_chunk(rig: &mut Rig, bus: &common::Bus, offset: usize, n: usize) -> (u64, usize) {
    let delta = format!("word {n} of the streamed answer, ");
    let frame = serde_json::json!({"seq": 0, "time": "2026-10-18T10:00:05Z", "type": "text",
        "text": {"turn": "t", "offset": offset, "delta": delta}});
    bus.append(&frame.to_string());
    let want = offset + delta.len();
    let streamed = |rig: &mut Rig| {
        rig.desk()
            .feed()
            .expect("feed")
            .snapshot()
            .rows
            .iter()
            .filter_map(|r| match &*r.body {
                ev_live::RowBody::Text(t) => Some(t.text.len()),
                _ => None,
            })
            .sum::<usize>()
            // the prompt's text is a row too
            .saturating_sub("write".len())
    };
    let window = rig.window;
    let started = Instant::now();
    let mut total = 0;
    let mut seen = false;
    loop {
        rig.script.wake_pending();
        rig.pool.run_pending(usize::MAX);
        let mut drew = false;
        total += allocations(|| drew = rig.script.frame(window));
        seen |= streamed(rig) + 2 >= want;
        if seen && !drew {
            return (total, delta.len());
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "the chunk never arrived"
        );
        if !drew {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// Streaming is the latency-critical path: a frame that takes in one more
/// chunk of the answer pays for that chunk's text, within the bound of a
/// taken-in turn, and for nothing that was already there.
#[test]
fn the_frames_that_take_in_a_streamed_chunk_allocate_within_the_bound() {
    let (rig, bus) = Rig::with_bus_at(&running(), NOW_MS);
    let mut rig = rig;
    rig.firehose.pause_live();
    rig.pump();
    let mut offset = 0;
    for n in 0..5 {
        offset += take_chunk(&mut rig, &bus, offset, n).1;
    }
    TRACES.with(|all| all.borrow_mut().clear());
    let mut counts = Vec::new();
    for n in 5..5 + TURNS {
        let (made, len) = take_chunk(&mut rig, &bus, offset, n);
        offset += len;
        counts.push(made);
    }
    eprintln!("allocations per streamed chunk: {counts:?}");
    if std::env::var_os("EV_ALLOC_SITES").is_some() {
        list_sites(TURNS);
    }
    let mut sorted = counts.clone();
    sorted.sort_unstable();
    let median = sorted[sorted.len() / 2];
    assert!(
        median <= BOUND,
        "a streamed chunk allocated {median} times at the median, over {BOUND}: {counts:?}; \
         EV_ALLOC_SITES=1 lists where"
    );
}
