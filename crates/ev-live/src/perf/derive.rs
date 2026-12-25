//! The cases of the feed model: parsing a Markdown answer, streaming
//! into a long one, a tool result into a long session, an item into a
//! group.

use std::fmt::Write as _;
use std::hint::black_box;
use std::sync::Arc;
use std::time::Duration;

use ev_gauge::Run;
use serde_json::{Value, json};

use crate::row::Row;
use crate::row::internals::parse;
use crate::row::model::Role;
use crate::session::{Folder, SessionSnap};
use crate::source::Signal;
use crate::tree::Tree;

/// One persisted event after another, with a sequence number that rises.
struct Events {
    seq: u64,
}

impl Events {
    fn new() -> Self {
        Self { seq: 0 }
    }

    fn persisted(&mut self, kind: &str, payload: Value) -> Signal {
        self.seq += 1;
        let mut event = json!({"seq": self.seq, "time": "2026-10-18T12:00:00+02:00", "type": kind});
        event[kind.replace('.', "_")] = payload;
        Signal::Event(Box::new(
            serde_json::from_value(event).unwrap_or_else(|e| panic!("perf event: {e}")),
        ))
    }

    fn call(&mut self, id: &str, name: &str, arguments: &Value) -> Signal {
        self.persisted(
            "message",
            json!({"role": "assistant", "tool_calls": [{"id": id, "name": name, "arguments": arguments}]}),
        )
    }

    fn result(&mut self, id: &str, text: &str) -> Signal {
        self.persisted(
            "message",
            json!({"role": "tool", "tool_call_id": id, "text": text,
                "facts": {"shell": {"id": "", "exit_code": 0}}}),
        )
    }

    /// A text frame: not persisted, so no sequence number.
    fn frame(offset: usize, delta: &str) -> Signal {
        Signal::Event(Box::new(
            serde_json::from_value(json!({"seq": 0, "time": "2026-10-18T12:00:00+02:00",
                "type": "text", "text": {"turn": "t", "offset": offset, "delta": delta}}))
            .unwrap_or_else(|e| panic!("perf frame: {e}")),
        ))
    }
}

/// An answer of about `bytes` bytes that mixes what models write: a
/// heading, a paragraph with inline marks, a list with a nested item, and
/// a code block.
fn answer(bytes: usize) -> String {
    let mut text = String::with_capacity(bytes + 400);
    let mut n = 0;
    while text.len() < bytes {
        n += 1;
        // every block is longer than a delta, so a delta starts at most
        // one block.
        let _ = write!(
            text,
            "## Step {n}: how the change is made, and why it is made this way\n\n\
             A paragraph with **bold**, `code`, and a [link](https://example.com/{n}) in it. \
             More words follow to make it longer than a line, as a model's paragraph is, \
             and a few more so that it spans several of the deltas that stream in.\n\n\
             - the first item explains one part of the change in a sentence\n\
             - the second item has *emphasis* and says more about the same change\n  \
             - a nested item that names the file the second item talks about\n\n\
             ```rust\nfn main() {{\n    println!(\"step {n} of the work, printed as it runs\");\n}}\n```\n\n"
        );
    }
    text
}

/// A 2 KiB answer to rows, whole.
pub(super) fn markdown_parse(run: &mut Run) {
    let text = answer(2048);
    for _ in 0..300 {
        let parsed = run.sample(|| parse(black_box(&text), Role::Answer));
        black_box(parsed);
    }
}

/// A table of 2,000 rows of four columns, a third of the cells in
/// inline code, parsed whole: measuring the columns (their widths, and
/// the candidates a painter measures) is a single pass over the cells,
/// so it costs a fixed few microseconds per cell.
pub(super) fn markdown_table_2000(run: &mut Run) {
    let mut text = String::from("| name | path | note | n |\n|--|--|--|--:|\n");
    for n in 0..2000 {
        let _ = writeln!(
            text,
            "| item {n} | `src/dir{}/file{n}.rs` | {} words here | {n} |",
            n % 17,
            "some".repeat(1 + n % 5)
        );
    }
    for _ in 0..30 {
        let parsed = run.sample(|| parse(black_box(&text), Role::Answer));
        black_box(parsed);
    }
}

/// A folder whose open turn holds a user message, with `text` of an
/// answer streamed into it up to `bytes`.
fn streaming(text: &str, bytes: usize) -> (Folder, Events, usize) {
    let mut events = Events::new();
    let mut folder = Folder::new("perf".into());
    folder.apply(vec![
        Signal::Connected,
        events.persisted("session", json!({"id": "perf", "cwd": "/work"})),
        events.persisted("turn.start", json!({"id": "t"})),
        events.persisted(
            "message",
            json!({"role": "user", "text": "write it", "input": ""}),
        ),
    ]);
    let mut at = 0;
    while at < bytes {
        let end = (at + 2000).min(bytes);
        folder.apply(vec![Events::frame(at, &text[at..end])]);
        at = end;
        drop(folder.snapshot(Duration::ZERO));
    }
    (folder, events, at)
}

/// 48 bytes appended to a streamed answer of 200 KiB: the delta parses
/// from the last top-level block, and only the last rows change.
pub(super) fn markdown_stream_delta(run: &mut Run) {
    const SIZE: usize = 200 * 1024;
    const DELTA: usize = 48;
    const ROUNDS: usize = 300;
    let text = answer(SIZE + DELTA * ROUNDS + 400);
    let (mut folder, _, mut at) = streaming(&text, SIZE);
    let mut previous: Arc<SessionSnap> = Arc::new(folder.snapshot(Duration::ZERO));
    let mut touched = 0;
    for _ in 0..ROUNDS {
        let frame = Events::frame(at, &text[at..at + DELTA]);
        at += DELTA;
        let snapshot = run.sample(|| {
            folder.apply(vec![frame]);
            folder.snapshot(Duration::ZERO)
        });
        touched = touched.max(rows_changed(&previous.rows, &snapshot.rows));
        previous = Arc::new(snapshot);
    }
    assert!(touched <= 2, "a delta touched {touched} rows");
    run.note(
        "rows_touched_max",
        f64::from(u32::try_from(touched).unwrap_or(u32::MAX)),
    );
    run.note(
        "rows",
        f64::from(u32::try_from(previous.rows.len()).unwrap_or(u32::MAX)),
    );
}

/// How many rows of `new` are not the rows of `old` at their place: the
/// rows a consumer would prepare again.
fn rows_changed(old: &Tree<Row>, new: &Tree<Row>) -> usize {
    let shared = old.len().min(new.len());
    // the rows far from the tail are checked by the diff, which skips
    // what the snapshots share.
    let mut changed = new.len() - shared;
    let from = shared.saturating_sub(16);
    for (a, b) in old.range(from..shared).zip(new.range(from..shared)) {
        changed += usize::from(!a.same(b));
    }
    if changed > 2 {
        for (a, b) in old.range(from..shared).zip(new.range(from..shared)) {
            if !a.same(b) {
                eprintln!("DBG {:?} rev {} -> {}", b.body, a.rev, b.rev);
            }
        }
        eprintln!("DBG len {} -> {}", old.len(), new.len());
    }
    new.diff(old, Row::same, |c| {
        if c.new.end + 16 < shared {
            changed += c.new.len().max(1);
        }
    });
    changed
}

/// 460 finished turns of a few rows each, then an open turn.
fn long_session(events: &mut Events) -> Folder {
    let mut folder = Folder::new("perf".into());
    let mut batch = vec![
        Signal::Connected,
        events.persisted("session", json!({"id": "perf", "cwd": "/work"})),
    ];
    for turn in 0..460 {
        batch.push(events.persisted("turn.start", json!({"id": format!("t{turn}")})));
        batch.push(events.persisted(
            "message",
            json!({"role": "user", "text": format!("task {turn}\n\nwith detail"), "input": ""}),
        ));
        for call in 0..2 {
            let id = format!("c{turn}-{call}");
            batch.push(events.call(
                &id,
                "shell",
                &json!({"command": format!("cargo test -p crate{call}")}),
            ));
            batch.push(events.result(&id, "ok\nok\nok\n"));
        }
        batch.push(events.persisted(
            "message",
            json!({"role": "assistant", "text": format!("Done with **task {turn}**.\n\n- it passed")}),
        ));
        batch.push(events.persisted(
            "turn.end",
            json!({"id": format!("t{turn}"), "status": "done"}),
        ));
    }
    batch.push(events.persisted("turn.start", json!({"id": "open"})));
    batch.push(events.persisted(
        "message",
        json!({"role": "user", "text": "now this", "input": ""}),
    ));
    folder.apply(batch);
    drop(folder.snapshot(Duration::ZERO));
    folder
}

/// 200 lines of output arrive for a call of the open turn of a session
/// of about 5,000 rows.
pub(super) fn derive_tool_result(run: &mut Run) {
    let mut events = Events::new();
    let mut folder = long_session(&mut events);
    let mut output = String::new();
    for n in 0..200 {
        let _ = writeln!(output, "line {n}: compiling a crate");
    }
    let rows = folder.snapshot(Duration::ZERO).rows.len();
    assert!((4800..6200).contains(&rows), "a long session: {rows} rows");
    for round in 0..200 {
        let id = format!("open-{round}");
        let call = events.call(&id, "shell", &json!({"command": "cargo build"}));
        folder.apply(vec![call]);
        drop(folder.snapshot(Duration::ZERO));
        let result = events.result(&id, &output);
        let snapshot = run.sample(|| {
            folder.apply(vec![result]);
            folder.snapshot(Duration::ZERO)
        });
        drop(snapshot);
    }
}

/// The rows of a diff of 2,000 changed lines (1,000 removed lines paired
/// with 1,000 added ones, every pair a few words apart) between 3 lines
/// of context, as one result's rows with their changed words.
pub(super) fn derive_diff(run: &mut Run) {
    use ev_protocol::{DiffFacts, Hunk};
    let mut lines = vec![" func reconcile(ctx context.Context) error {".to_owned()];
    for n in 0..1000 {
        lines.push(format!("-\tcount := lookup(ctx, accounts[{n}], period)"));
    }
    for n in 0..1000 {
        lines.push(format!(
            "+\tcount := upsert(ctx, accounts[{n}], period, amount)"
        ));
    }
    lines.push(" }".to_owned());
    let facts = DiffFacts {
        hunks: vec![Hunk {
            old_start: 1,
            old_lines: 1002,
            new_start: 1,
            new_lines: 1002,
            section: "func reconcile".into(),
            lines,
        }],
        ..DiffFacts::default()
    };
    for _ in 0..40 {
        let (rows, marks) = run.sample(|| crate::row::internals::diff_rows(black_box(&facts)));
        // 2,002 lines and a header in chunks of 40; a pair marks both lines
        assert_eq!(rows, 51);
        assert_eq!(marks, 2000);
    }
}

/// A later plan call starts in a long turn, before its result arrives.
pub(super) fn derive_plan_append(run: &mut Run) {
    let mut events = Events::new();
    let mut folder = Folder::new("perf".into());
    let args = json!({"title": "Build"});
    let mut batch = vec![
        Signal::Connected,
        events.persisted("session", json!({"id": "perf", "cwd": "/work"})),
        events.persisted("turn.start", json!({"id": "t"})),
        events.call("p0", "plan", &args),
        events.persisted(
            "message",
            json!({"role": "tool", "tool_call_id": "p0", "text": "ok",
                "facts": {"plan": {"title": "Build", "goal": "Build it",
                    "steps": [{"text": "build", "status": "in_progress"}]}}}),
        ),
    ];
    let shell = json!({"command": "cargo build"});
    for n in 0..1024 {
        let id = format!("s{n}");
        batch.push(events.call(&id, "shell", &shell));
        batch.push(events.result(&id, "ok\n"));
    }
    folder.apply(batch);
    let rows = folder.snapshot(Duration::ZERO).rows.len();
    assert!(rows > 1000, "a long turn: {rows} rows");
    for n in 1..=80 {
        let id = format!("p{n}");
        let call = events.call(&id, "plan", &args);
        let snapshot = run.sample(|| {
            folder.apply(vec![call]);
            folder.snapshot(Duration::ZERO)
        });
        assert_eq!(snapshot.rows.len(), rows);
        folder.apply(vec![events.persisted(
            "message",
            json!({"role": "tool", "tool_call_id": id, "text": "ok"}),
        )]);
        drop(folder.snapshot(Duration::ZERO));
    }
}

/// A call joins an activity group of 50 calls (it grows to 250 over the
/// samples).
pub(super) fn derive_group_append(run: &mut Run) {
    let mut events = Events::new();
    let mut folder = Folder::new("perf".into());
    let mut batch = vec![
        Signal::Connected,
        events.persisted("session", json!({"id": "perf", "cwd": "/work"})),
        events.persisted("turn.start", json!({"id": "t"})),
        events.persisted(
            "message",
            json!({"role": "user", "text": "go", "input": ""}),
        ),
    ];
    for n in 0..50 {
        let id = format!("a{n}");
        batch.push(events.call(&id, "shell", &json!({"command": format!("step {n}")})));
        batch.push(events.result(&id, "ok\n"));
    }
    folder.apply(batch);
    drop(folder.snapshot(Duration::ZERO));
    for round in 0..200 {
        let call = events.call(
            &format!("b{round}"),
            "shell",
            &json!({"command": "one more"}),
        );
        let snapshot = run.sample(|| {
            folder.apply(vec![call]);
            folder.snapshot(Duration::ZERO)
        });
        drop(snapshot);
    }
}
