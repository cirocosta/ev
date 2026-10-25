//! Deterministic journals, timing, and allocation counts for the manual
//! server performance tests (`make server-perf`). Only the `perf` feature
//! compiles this; the tests themselves are ignored by default.
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::time::{Duration, Instant};

pub mod alloc {
    //! A counting wrapper for the test executable's allocator. Counts
    //! are process wide, so run the perf tests on one test thread.
    #![allow(unsafe_code)]
    use std::alloc::{GlobalAlloc, Layout};
    use std::sync::atomic::{AtomicU64, Ordering};

    static ALLOCS: AtomicU64 = AtomicU64::new(0);
    static BYTES: AtomicU64 = AtomicU64::new(0);

    /// Allocations (reallocations included) and the bytes they asked for.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct Count {
        pub allocs: u64,
        pub bytes: u64,
    }

    pub fn counted() -> Count {
        Count {
            allocs: ALLOCS.load(Ordering::Relaxed),
            bytes: BYTES.load(Ordering::Relaxed),
        }
    }

    fn count(size: usize) {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(size as u64, Ordering::Relaxed);
    }

    /// Install with `#[global_allocator]` around the allocator the server
    /// binary uses.
    pub struct Counting<A>(pub A);

    // SAFETY: every call goes to the wrapped allocator unchanged.
    unsafe impl<A: GlobalAlloc> GlobalAlloc for Counting<A> {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            count(layout.size());
            // SAFETY: the caller upholds `alloc`'s contract.
            unsafe { self.0.alloc(layout) }
        }
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            count(layout.size());
            // SAFETY: the caller upholds `alloc_zeroed`'s contract.
            unsafe { self.0.alloc_zeroed(layout) }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            // SAFETY: the caller upholds `dealloc`'s contract.
            unsafe { self.0.dealloc(ptr, layout) }
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            count(new_size);
            // SAFETY: the caller upholds `realloc`'s contract.
            unsafe { self.0.realloc(ptr, layout, new_size) }
        }
    }
}

/// One timed operation and what it allocated.
#[derive(Debug, Clone, Copy)]
pub struct Sample {
    pub elapsed: Duration,
    pub alloc: alloc::Count,
}

pub struct Timer {
    start: Instant,
    count: alloc::Count,
}
impl Timer {
    pub fn start() -> Self {
        let count = alloc::counted();
        Self {
            start: Instant::now(),
            count,
        }
    }
    pub fn stop(self) -> Sample {
        let elapsed = self.start.elapsed();
        let now = alloc::counted();
        Sample {
            elapsed,
            alloc: alloc::Count {
                allocs: now.allocs - self.count.allocs,
                bytes: now.bytes - self.count.bytes,
            },
        }
    }
}

/// Run `warmup` unrecorded operations, then record at least `minimum`
/// and keep going until `budget` passes, up to 10 000 samples.
pub fn repeat(
    warmup: usize,
    minimum: usize,
    budget: Duration,
    mut run: impl FnMut() -> Sample,
) -> Vec<Sample> {
    for _ in 0..warmup {
        std::hint::black_box(run());
    }
    let started = Instant::now();
    let mut samples = Vec::new();
    while samples.len() < minimum || (started.elapsed() < budget && samples.len() < 10_000) {
        samples.push(run());
    }
    samples
}

/// Print the table header once per test.
pub fn header(title: &str) {
    println!("\n== {title}");
    println!(
        "{:<34} {:<26} {:>5} {:>7} {:>9} {:>9} {:>9} {:>9} {:>9} {:>9} {:>8} {:>9}",
        "workload",
        "case",
        "n",
        "events",
        "bytes",
        "min",
        "median",
        "p90",
        "per-event",
        "MB/s",
        "allocs/ev",
        "allocB/ev"
    );
}

/// Print one row: `events` and `bytes` describe a single sample. Times
/// per event use the median sample; MB/s uses the mean, so samples of
/// different sizes still add up.
#[expect(
    clippy::cast_precision_loss,
    reason = "counts and sizes are reported, not computed with"
)]
pub fn report(workload: &str, case: &str, events: u64, bytes: u64, samples: &[Sample]) {
    let mut times: Vec<_> = samples.iter().map(|sample| sample.elapsed).collect();
    times.sort_unstable();
    let at = |percent: usize| times[(times.len() - 1) * percent / 100];
    let (min, median, p90) = (times[0], at(50), at(90));
    let events = events.max(1);
    let per_event = median.as_secs_f64() / events as f64;
    let n = samples.len() as f64;
    let mean = times.iter().sum::<Duration>().as_secs_f64() / n;
    let rate = bytes as f64 / mean.max(1e-12) / 1e6;
    let allocs = samples.iter().map(|s| s.alloc.allocs).sum::<u64>() as f64 / n / events as f64;
    let alloc_bytes = samples.iter().map(|s| s.alloc.bytes).sum::<u64>() as f64 / n / events as f64;
    println!(
        "{workload:<34} {case:<26} {:>5} {events:>7} {:>9} {:>9} {:>9} {:>9} {:>9} {rate:>9.1} {allocs:>8.1} {alloc_bytes:>9.0}",
        samples.len(),
        size(bytes),
        duration(min.as_secs_f64()),
        duration(median.as_secs_f64()),
        duration(p90.as_secs_f64()),
        duration(per_event),
    );
    println!(
        "EV_BENCH {}",
        json!({"workload": workload, "case": case, "samples": samples.len(), "events": events,
            "bytes": bytes, "ns_min": min.as_nanos(), "ns_median": median.as_nanos(),
            "ns_p90": p90.as_nanos(), "ns_per_event": per_event * 1e9, "mb_per_s": rate,
            "allocs_per_event": allocs, "alloc_bytes_per_event": alloc_bytes})
    );
}

fn duration(seconds: f64) -> String {
    match seconds {
        s if s < 1e-6 => format!("{:.0}ns", s * 1e9),
        s if s < 1e-3 => format!("{:.2}us", s * 1e6),
        s if s < 1.0 => format!("{:.2}ms", s * 1e3),
        s => format!("{s:.2}s"),
    }
}

#[expect(clippy::cast_precision_loss, reason = "a displayed size")]
fn size(bytes: u64) -> String {
    match bytes {
        b if b < 10 << 10 => format!("{b}B"),
        b if b < 10 << 20 => format!("{:.1}K", b as f64 / 1024.0),
        b => format!("{:.1}M", b as f64 / f64::from(1 << 20)),
    }
}

/// A private scratch directory: `EV_PERF_DIR` when set, so durable writes
/// can target a chosen disk, else the system temporary directory.
pub fn scratch(name: &str) -> std::path::PathBuf {
    let base = std::env::var_os("EV_PERF_DIR").map_or_else(std::env::temp_dir, Into::into);
    let dir = base.join(format!("ev-perf-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("perf scratch directory");
    dir
}

/// The event mix of generated journals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mix {
    /// Sizes after local journals: a 25 KB prompt record per turn, assistant
    /// tool calls with encrypted reasoning, tool results from 200 B to 70 KB
    /// (about 5 KB on average). About 4.5 KB per record; the 64 MiB journal
    /// limit allows about 14 000 of them.
    Real,
    /// The same record kinds with short texts, about 600 B per record, so
    /// 100 000 records fit in one journal.
    Small,
}

/// A deterministic session journal of about `events` records (it ends at
/// a turn boundary, so a load has nothing to recover).
pub fn journal(id: &str, cwd: &str, events: usize, mix: Mix) -> Vec<Value> {
    let mut g = Generator {
        rng: Rng(0x9e37_79b9_7f4a_7c15),
        mix,
        records: Vec::with_capacity(events + 8),
        clock: 0,
    };
    let instructions = g.text(if mix == Mix::Real { 20 << 10 } else { 512 }, Style::Prose);
    g.push(
        "session",
        "session",
        json!({"id": id, "cwd": cwd, "instructions": instructions, "instruction_sources": [],
            "skills": [], "parent": null,
            "settings": {"provider": "codex", "model": "gpt-5.5", "permissions": "full-access",
                "effort": "high"}}),
    );
    while g.records.len() < events {
        let remaining = events - g.records.len();
        g.turn((remaining.saturating_sub(7) / 2).clamp(1, 25));
    }
    g.records
}

/// The records as journaled: one `serde_json` line each.
pub fn encode(records: &[Value]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for record in records {
        serde_json::to_writer(&mut bytes, record).expect("encodable record");
        bytes.push(b'\n');
    }
    bytes
}

/// Write `records` as the journal of session `id` under `directory`.
pub fn write(directory: &std::path::Path, id: &str, bytes: &[u8]) {
    use std::os::unix::fs::OpenOptionsExt as _;
    let path = directory.join(format!("{id}.jsonl"));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .expect("fixture journal");
    std::io::Write::write_all(&mut file, bytes).expect("fixture journal");
}

/// A 32 hex digit identifier derived from `n`.
pub fn id(n: u64) -> String {
    format!("{:016x}{:016x}", n.wrapping_mul(0x9e37_79b9_7f4a_7c15), n)
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n as u64).expect("bounded")
    }
    /// One of `choices`, weighted.
    fn weighted(&mut self, choices: &[(usize, usize)]) -> usize {
        let total: usize = choices.iter().map(|(weight, _)| weight).sum();
        let mut at = self.below(total);
        for &(weight, value) in choices {
            if at < weight {
                return value;
            }
            at -= weight;
        }
        unreachable!("weights cover the range")
    }
}

#[derive(Clone, Copy)]
enum Style {
    /// Words, punctuation, quotes, some non-ASCII text and newlines.
    Prose,
    /// Shell and grep output: paths, code, tabs, quotes, backslashes.
    Shell,
    /// Base64 text, as encrypted reasoning is.
    Opaque,
}

const WORDS: &[&str] = &[
    "the",
    "session",
    "journal",
    "record",
    "server",
    "stream",
    "replay",
    "subscriber",
    "encode",
    "bytes",
    "durable",
    "append",
    "sync",
    "state",
    "turn",
    "tool",
    "result",
    "message",
    "with",
    "and",
    "a",
    "is",
    "to",
    "of",
    "when",
    "caf\u{e9}",
    "\u{754c}\u{9762}",
    "`cargo test`",
    "\"quoted\"",
    "it's",
    "(see",
    "notes)",
    "e.g.",
    "--release",
];
const CODE: &[&str] = &[
    "crates/ev-session/src/lib.rs:1134:    fn broadcast(&self, owner: &mut Inner, event: impl Into<Arc<Value>>) {",
    "\tlet bytes = serde_json::to_vec(&event)?;",
    "    assert_eq!(journal.records.len(), 3, \"records\");",
    "warning: unused variable: `x` --> src\\main.rs:12:9",
    "test journal::tests::writer_lock_excludes_another_session ... ok",
    "-rw-------  1 user  staff  3555310 Oct 25 16:08 e55d41e8.jsonl",
    "{\"seq\":12,\"type\":\"message\",\"message\":{\"role\":\"tool\"}}",
    "   Compiling ev-session v0.1.0 (/work/crates/ev-session)",
    "+    let replay = owner.journal.replay_bytes(after)?;",
    "error[E0502]: cannot borrow `owner` as mutable because it is also borrowed as immutable",
];

struct Generator {
    rng: Rng,
    mix: Mix,
    records: Vec<Value>,
    clock: u64,
}
impl Generator {
    fn push(&mut self, kind: &str, key: &str, payload: Value) {
        let seq = self.records.len() as u64 + 1;
        // a monotonic server-shaped timestamp, 1.7 s apart.
        self.clock += 1700;
        let (s, ms) = (self.clock / 1000, self.clock % 1000);
        let time = format!(
            "2026-10-{:02}T{:02}:{:02}:{:02}.{ms:03}417+02:00",
            1 + (s / 86400) % 28,
            (s / 3600) % 24,
            (s / 60) % 60,
            s % 60
        );
        let mut record = json!({"seq": seq, "time": time, "type": kind});
        record[key] = payload;
        self.records.push(record);
    }
    fn hex(&mut self) -> String {
        format!("{:016x}{:016x}", self.rng.next(), self.rng.next())
    }
    fn text(&mut self, bytes: usize, style: Style) -> String {
        let mut text = String::with_capacity(bytes + 128);
        while text.len() < bytes {
            match style {
                Style::Prose => {
                    text.push_str(WORDS[self.rng.below(WORDS.len())]);
                    text.push(match self.rng.below(24) {
                        0 => '\n',
                        1 => ',',
                        2 => '.',
                        _ => ' ',
                    });
                }
                Style::Shell => {
                    text.push_str(CODE[self.rng.below(CODE.len())]);
                    text.push('\n');
                }
                Style::Opaque => {
                    const ALPHABET: &[u8] =
                        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
                    let n = self.rng.next();
                    for shift in 0..10 {
                        text.push(char::from(ALPHABET[((n >> (shift * 6)) & 63) as usize]));
                    }
                }
            }
        }
        let mut end = bytes.min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text
    }
    /// Text of `base` bytes plus up to `spread` more.
    fn sized(&mut self, base: usize, spread: usize, style: Style) -> String {
        let bytes = base + self.rng.below(spread);
        self.text(bytes, style)
    }
    fn call(&mut self) -> Value {
        json!({"model": "gpt-5.5", "start": "2026-10-25T16:08:00.123417+02:00",
            "duration_ms": 900 + self.rng.below(9000),
            "usage": {"input_tokens": 40_000 + self.rng.below(60_000),
                "cached_input_tokens": 30_000 + self.rng.below(30_000),
                "output_tokens": 50 + self.rng.below(900)}})
    }
    fn turn(&mut self, rounds: usize) {
        let real = self.mix == Mix::Real;
        let (input, turn) = (self.hex(), self.hex());
        let ask = self.rng.weighted(&[(5, 80), (4, 400), (1, 1500)]);
        let ask = self.text(ask, Style::Prose);
        self.push(
            "input",
            "input",
            json!({"id": input, "mode": "queue", "text": ask}),
        );
        self.push("turn.start", "turn_start", json!({"id": turn}));
        let tools: Vec<_> = (0..if real { 24 } else { 4 })
            .map(|n| {
                let description = self.sized(80, 300, Style::Prose);
                json!({"name": format!("tool_{n}"), "description": description,
                    "parameters": {"type": "object", "required": ["command"],
                        "properties": {"command": {"type": "string"}, "cwd": {"type": "string"},
                            "yield_ms": {"type": "integer", "minimum": 0, "maximum": 600_000}}}})
            })
            .collect();
        let instructions = self.text(if real { 18 << 10 } else { 256 }, Style::Prose);
        self.push(
            "prompt",
            "prompt",
            json!({"instructions": instructions, "scope": "system", "tools": tools, "turn": turn}),
        );
        self.push(
            "message",
            "message",
            json!({"role": "user", "text": ask, "input": input}),
        );
        for _ in 0..rounds {
            let id = format!("call_{}", &self.hex()[..24]);
            let command = self.sized(40, if real { 400 } else { 80 }, Style::Shell);
            let mut items = vec![
                json!({"type": "function_call", "id": format!("fc_{}", self.hex()),
                "call_id": id, "name": "shell", "status": "completed"}),
            ];
            if real {
                let reasoning = 600 + self.rng.below(3000);
                let reasoning = self.text(reasoning, Style::Opaque);
                items.insert(
                    0,
                    json!({"type": "reasoning", "id": format!("rs_{}", self.hex()),
                        "encrypted_content": reasoning, "summary": []}),
                );
            }
            let mut assistant = json!({"role": "assistant", "call": self.call(),
                "tool_calls": [{"id": id, "name": "shell", "arguments": {"command": command}}],
                "replay": {"provider": "codex", "model": "gpt-5.5", "items": items}});
            if self.rng.below(3) == 0 {
                assistant["text"] = json!(self.sized(60, 300, Style::Prose));
            }
            self.push("message", "message", assistant);
            let output = if real {
                self.rng.weighted(&[
                    (10, 200),
                    (18, 600),
                    (15, 1500),
                    (20, 3000),
                    (20, 6000),
                    (12, 12_000),
                    (4, 30_000),
                    (1, 70_000),
                ])
            } else {
                64 + self.rng.below(448)
            };
            let output = self.text(output, Style::Shell);
            self.push(
                "message",
                "message",
                json!({"role": "tool", "tool_call_id": id, "text": output}),
            );
        }
        let answer = if real {
            self.sized(500, 3500, Style::Prose)
        } else {
            self.text(120, Style::Prose)
        };
        let call = self.call();
        self.push(
            "message",
            "message",
            json!({"role": "assistant", "text": answer, "call": call,
                "replay": {"provider": "codex", "model": "gpt-5.5", "items": []}}),
        );
        self.push(
            "turn.end",
            "turn_end",
            json!({"id": turn, "status": "done", "error": "", "reason": "",
                "usage": {"input_tokens": 1_200_000, "cached_input_tokens": 1_000_000,
                    "output_tokens": 9000, "reasoning_tokens": 4000}}),
        );
    }
}

/// Kinds and sizes in `records`, for the report.
pub fn describe(records: &[Value]) -> String {
    let bytes = encode(records).len();
    let mut out = String::new();
    let _ = write!(
        out,
        "{} records, {} bytes, {} bytes/record",
        records.len(),
        bytes,
        bytes / records.len().max(1)
    );
    out
}
