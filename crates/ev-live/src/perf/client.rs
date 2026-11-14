//! The cases of the production source's own work: decoding what a
//! network read holds, and converting a machine's listing.

use std::fmt::Write as _;
use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

use ev_client::SessionInfo;
use ev_gauge::Run;

use crate::directory::{Interner, Summary};
use crate::firehose::journal::Journal;
use crate::source::Signal;
use crate::source::summarize;

/// About 64 KiB of NDJSON frames: the largest chunk the server's replay
/// sends at a time, and how many events it holds.
fn chunk() -> (Vec<u8>, u64) {
    let mut journal = Journal::new(7, "0123456789abcdef0123456789abcdef", "/work");
    let mut bytes = Vec::with_capacity(70 << 10);
    let mut events = 0;
    let mut batch = Vec::new();
    while bytes.len() < 64 << 10 {
        batch.clear();
        journal.step(&mut batch, false);
        for signal in &batch {
            let Signal::Event(event) = signal else {
                continue;
            };
            if event.persisted() && bytes.len() < 64 << 10 {
                serde_json::to_writer(&mut bytes, event).expect("an event encodes");
                bytes.push(b'\n');
                events += 1;
            }
        }
    }
    (bytes, events)
}

/// One 64 KiB chunk of frames decoded into signals, as a follow does for
/// each network read: this is a follow's whole CPU cost per read, before
/// folding.
#[allow(clippy::cast_precision_loss)] // counts here stay far below 2^52.
pub(super) fn decode_batch(run: &mut Run) {
    let (bytes, events) = chunk();
    let started = Instant::now();
    let rounds = 300;
    for _ in 0..rounds {
        let signals = run.sample(|| {
            let mut after = 0;
            ev_client::decode_chunk(black_box(&bytes), &mut after).expect("a valid chunk")
        });
        black_box(signals);
    }
    let secs = started.elapsed().as_secs_f64().max(1e-9);
    run.note("events_per_chunk", events as f64);
    run.note("events_per_sec", (events * rounds) as f64 / secs);
}

/// A listing of `sessions` entries, as the server would encode it.
fn listing(sessions: usize) -> Vec<SessionInfo> {
    let mut body = String::from("[");
    for n in 0..sessions {
        if n > 0 {
            body.push(',');
        }
        let parent = if n % 3 == 1 {
            format!(r#"{{"session":"{n:032x}"}}"#)
        } else {
            "null".into()
        };
        let _ = write!(
            body,
            r#"{{"id":"{:032x}","cwd":"/work/project-{}","title":"session number {n}","status":"idle","updated":"2026-10-18T10:00:00Z","activity":"","parent":{parent}}}"#,
            n + 1,
            n % 40,
        );
    }
    body.push(']');
    serde_json::from_str(&body).expect("a listing")
}

/// A listing of 50,000 sessions turned into the summaries of a `Listing`
/// update, 1% of them changed since the last one, through the machine's
/// interner. The previous listing's summaries stay alive, as the
/// directory holds them.
pub(super) fn listing_50k(run: &mut Run) {
    let machine: Arc<str> = "alpha".into();
    let mut infos = listing(50_000);
    let mut strings = Interner::default();
    let mut held: Vec<Summary> = summarize(&machine, &infos, &mut strings);
    for round in 0..40 {
        // 1% change: a title and a time, spread over the listing.
        for at in (0..infos.len()).step_by(100) {
            let at = (at + round) % infos.len();
            infos[at].title = format!("changed in round {round}");
            infos[at].status = "running".into();
        }
        let next = run.sample(|| summarize(&machine, black_box(&infos), &mut strings));
        held = next;
    }
    black_box(held);
}
