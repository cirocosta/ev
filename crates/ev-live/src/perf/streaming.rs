//! A single answer streamed delta by delta, one publish per delta, with
//! the reader keeping the previous snapshot: what a long streamed answer
//! costs per publish, and in bytes allocated over the whole answer. The
//! bytes over the answer's length tell linear (a small constant) from
//! quadratic (a value that grows with the size).

use std::time::Duration;

use ev_gauge::{Run, measure};
use serde_json::json;

use crate::session::Folder;
use crate::source::Signal;

/// The bytes of a streamed delta: a few words.
const DELTA: usize = 48;

fn event(seq: u64, kind: &str, payload: &serde_json::Value) -> Signal {
    let mut value = json!({"seq": seq, "time": "2026-10-18T22:21:56+02:00", "type": kind});
    value[kind.replace('.', "_")] = payload.clone();
    Signal::Event(Box::new(serde_json::from_value(value).expect("event")))
}

/// Deterministic words, so every run streams the same text.
struct Words(u64);

impl Words {
    fn word(&mut self) -> &'static str {
        const LIST: [&str; 16] = [
            "the",
            "session",
            "journal",
            "record",
            "server",
            "stream",
            "replay",
            "state",
            "turn",
            "tool",
            "row",
            "block",
            "paragraph",
            "delta",
            "publish",
            "reader",
        ];
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        LIST[usize::try_from(self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 60).unwrap_or(0)]
    }

    /// Prose of at least `size` bytes: sentences, with `break_every`
    /// bytes between paragraph breaks (never when it is `usize::MAX`).
    fn prose(&mut self, size: usize, break_every: usize) -> String {
        let mut out = String::with_capacity(size + 64);
        let mut since = 0;
        let mut words = 0;
        while out.len() < size {
            let word = self.word();
            if words == 0 {
                let mut chars = word.chars();
                if let Some(first) = chars.next() {
                    out.extend(first.to_uppercase());
                    out.push_str(chars.as_str());
                }
            } else {
                out.push(' ');
                out.push_str(word);
            }
            words += 1;
            since += word.len() + 1;
            if words >= 12 {
                out.push('.');
                words = 0;
                if since >= break_every {
                    out.push_str("\n\n");
                    since = 0;
                } else {
                    out.push(' ');
                }
            }
        }
        out.truncate(size);
        out
    }

    /// A code block that is never closed, `size` bytes of lines.
    fn fence(&mut self, size: usize) -> String {
        let mut out = String::from("```rust\n");
        while out.len() < size {
            out.push_str("    let ");
            out.push_str(self.word());
            out.push_str(" = ");
            out.push_str(self.word());
            out.push_str("();\n");
        }
        out.truncate(size);
        out
    }
}

/// Streams `text` in deltas into an open turn, one publish per delta.
fn stream(run: &mut Run, text: &str) {
    let mut folder = Folder::new("stream".into());
    folder.apply(vec![
        event(1, "session", &json!({"id": "stream", "cwd": "/work"})),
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
    let mut bytes: Vec<u64> = Vec::with_capacity(deltas.len());
    for delta in deltas {
        let (snapshot, sample) = measure(|| {
            folder.apply([delta]);
            folder.snapshot(Duration::ZERO)
        });
        bytes.push(sample.alloc_bytes);
        run.record(sample);
        // the reader had the previous snapshot while this one was built,
        // and lets it go afterwards.
        drop(std::mem::replace(&mut shown, snapshot));
    }
    let total: u64 = bytes.iter().sum();
    bytes.sort_unstable();
    run.note(
        "bytes_median",
        float(bytes.get(bytes.len() / 2).copied().unwrap_or(0)),
    );
    run.note("bytes_max", float(bytes.last().copied().unwrap_or(0)));
    // allocated bytes over the answer's length: constant when linear.
    run.note(
        "bytes_per_answer_byte",
        float(total) / float(text.len() as u64),
    );
    run.note("rows", float(shown.rows.len() as u64));
}

#[allow(clippy::cast_precision_loss)] // counts here stay far below 2^52.
fn float(count: u64) -> f64 {
    count as f64
}

/// An answer of paragraphs of about 600 bytes, streamed to 1 KiB.
pub(super) fn sustained_1k(run: &mut Run) {
    stream(run, &Words(1).prose(1 << 10, 600));
}

/// The same to 16 KiB.
pub(super) fn sustained_16k(run: &mut Run) {
    stream(run, &Words(2).prose(16 << 10, 600));
}

/// The same to 256 KiB.
pub(super) fn sustained_256k(run: &mut Run) {
    stream(run, &Words(3).prose(256 << 10, 600));
}

/// One 256 KiB paragraph: sentences, no line break and no block boundary,
/// so the tail block is the whole answer.
pub(super) fn adversarial_tail(run: &mut Run) {
    stream(run, &Words(4).prose(256 << 10, usize::MAX));
}

/// One 256 KiB code fence that is never closed.
pub(super) fn adversarial_fence(run: &mut Run) {
    stream(run, &Words(5).fence(256 << 10));
}
