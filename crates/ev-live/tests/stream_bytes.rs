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
fn open_turn() -> Folder {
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
    folder
}

fn text_delta(offset: usize, text: &str) -> Signal {
    event(
        0,
        "text",
        &json!({"turn":"t1","offset":offset,"delta":text}),
    )
}

fn bytes_per_publish(text: &str) -> Vec<u64> {
    let mut folder = open_turn();
    let mut shown = folder.snapshot(Duration::ZERO);
    let deltas: Vec<Signal> = (0..text.len())
        .step_by(DELTA)
        .map(|offset| {
            let end = (offset + DELTA).min(text.len());
            text_delta(offset, &text[offset..end])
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

#[test]
fn flat_list_publication_does_not_copy_its_history() {
    const ITEM: &str = "- another ordinary list entry\n";
    const SAMPLES: usize = 33;
    assert!(installed());
    let mut cases = Vec::new();
    for deltas_per_publish in [1, 8] {
        let mut medians = Vec::new();
        for prefix in [24 << 10, 192 << 10] {
            let step = DELTA * deltas_per_publish;
            let text = ITEM.repeat((prefix + step * SAMPLES).div_ceil(ITEM.len()));
            let mut folder = open_turn();
            folder.apply([text_delta(0, &text[..prefix])]);
            let mut shown = folder.snapshot(Duration::ZERO);
            let mut bytes = Vec::with_capacity(SAMPLES);
            let mut nanos = Vec::with_capacity(SAMPLES);
            for at in (prefix..prefix + step * SAMPLES).step_by(step) {
                let batch: Vec<_> = (at..at + step)
                    .step_by(DELTA)
                    .map(|offset| text_delta(offset, &text[offset..offset + DELTA]))
                    .collect();
                let (snap, sample) = measure(|| {
                    folder.apply(batch);
                    folder.snapshot(Duration::ZERO)
                });
                bytes.push(sample.alloc_bytes);
                nanos.push(sample.nanos);
                drop(std::mem::replace(&mut shown, snap));
            }
            bytes.sort_unstable();
            nanos.sort_unstable();
            let (bytes, nanos) = (median(&bytes), median(&nanos));
            eprintln!(
                "{deltas_per_publish} × {DELTA} bytes per publish, {} KiB prefix: {bytes} allocation bytes, {nanos} ns median",
                prefix >> 10
            );
            medians.push(bytes);
        }
        cases.push(medians);
    }
    for medians in cases {
        assert!(medians[1] < 2 * medians[0] + 4096, "{medians:?}");
        assert!(medians[1] < (64 << 10), "{medians:?}");
    }
}
