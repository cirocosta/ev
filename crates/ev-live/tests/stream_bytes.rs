//! Bytes allocated by each publish while one long answer streams in: the
//! median publish allocates a few KiB however long the answer is, so the
//! total grows with the answer, not with its square. (A single publish
//! can reallocate the streamed text, which doubles; the median does not
//! see that.) The perf cases `live.stream.*` report the same numbers.
//!
//! This is its own test target, not a module of the combined binary: it
//! installs a global allocator that counts allocations, which no other
//! test may share.

use std::time::Duration;

use ev_gauge::alloc::{Counting, installed};
use ev_gauge::measure;
use ev_live::{Folder, Signal};
use serde_json::{Value, json};
use std::fmt::Write as _;

#[global_allocator]
static ALLOC: Counting = Counting;

const DELTA: usize = 48;
/// What the median publish may allocate. A publish that copied a 192 KiB
/// tail would be 40 times this.
const MEDIAN_MAX: u64 = 8 << 10;

fn event(seq: u64, kind: &str, payload: &Value) -> Signal {
    let mut value = json!({"seq": seq, "time": "2026-10-18T22:21:56+02:00", "type": kind});
    value[kind.replace('.', "_")] = payload.clone();
    Signal::Event(Box::new(serde_json::from_value(value).expect("event")))
}

/// The bytes each publish allocated, one per delta, ascending.
fn bytes_per_publish(text: &str) -> Vec<u64> {
    let mut folder = Folder::new("s".into());
    folder.apply(vec![
        event(1, "session", &json!({"id": "s", "cwd": "/w"})),
        event(2, "turn.start", &json!({"id": "t1"})),
        event(
            3,
            "message",
            &json!({"role": "user", "text": "go", "input": ""}),
        ),
    ]);
    let mut shown = folder.snapshot(Duration::ZERO);
    let deltas: Vec<Signal> = (0..text.len())
        .step_by(DELTA)
        .map(|offset| {
            let end = (offset + DELTA).min(text.len());
            event(
                0,
                "text",
                &json!({"turn": "t1", "offset": offset, "delta": &text[offset..end]}),
            )
        })
        .collect();
    let mut bytes = Vec::with_capacity(deltas.len());
    for delta in deltas {
        let (snap, sample) = measure(|| {
            folder.apply([delta]);
            folder.snapshot(Duration::ZERO)
        });
        bytes.push(sample.alloc_bytes);
        drop(std::mem::replace(&mut shown, snap));
    }
    bytes.sort_unstable();
    bytes
}

fn median(sorted: &[u64]) -> u64 {
    sorted[sorted.len() / 2]
}

#[test]
fn a_long_paragraph_does_not_copy_its_tail_per_delta() {
    assert!(installed());
    let sentence = "One more sentence of a paragraph that never ends. ";
    let text = sentence.repeat((192 << 10) / sentence.len());
    let bytes = bytes_per_publish(&text);
    assert!(
        median(&bytes) < MEDIAN_MAX,
        "median {} bytes",
        median(&bytes)
    );
    let p95 = bytes[bytes.len() * 95 / 100];
    assert!(p95 < 4 * MEDIAN_MAX, "p95 {p95} bytes");
}

#[test]
fn an_open_code_fence_does_not_copy_or_reparse_its_tail_per_delta() {
    assert!(installed());
    let mut text = String::from("```rust\n");
    let mut n = 0;
    while text.len() < 192 << 10 {
        let _ = writeln!(text, "    let value_{n} = compute({n}); // line");
        n += 1;
    }
    let bytes = bytes_per_publish(&text);
    assert!(
        median(&bytes) < MEDIAN_MAX,
        "median {} bytes",
        median(&bytes)
    );
}

#[test]
fn the_median_publish_does_not_grow_with_the_answer() {
    assert!(installed());
    let sentence = "One more sentence of a paragraph that never ends. ";
    let small = bytes_per_publish(&sentence.repeat((24 << 10) / sentence.len()));
    let large = bytes_per_publish(&sentence.repeat((192 << 10) / sentence.len()));
    // eight times the answer, about the same bytes per publish.
    assert!(
        median(&large) < 2 * median(&small) + 512,
        "{} bytes at 24 KiB, {} at 192 KiB",
        median(&small),
        median(&large)
    );
}
