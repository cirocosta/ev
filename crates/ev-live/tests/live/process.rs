//! The merged surface of a shell process: one call that starts it shows
//! its status and joined output, later reports have no row of their own
//! unless the product keeps them, and a report that arrives later
//! updates the starting call wherever it is.

#![allow(
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::similar_names
)] // a table of journals is long

use std::sync::Arc;
use std::time::Duration;

use ev_live::row::{LinkTarget, OutputKind, ProcessStatus};
use ev_live::{Folder, Row, RowBody, SessionSnap, Signal, ToolState};
use serde_json::{Value, json};

struct Journal {
    folder: Folder,
    seq: u64,
    history: Vec<Signal>,
}

impl Journal {
    fn new() -> Self {
        let mut journal = Self {
            folder: Folder::new(Arc::from("s")),
            seq: 0,
            history: Vec::new(),
        };
        journal.push("session", json!({"id": "s", "cwd": "/work"}));
        journal
    }

    fn push(&mut self, kind: &str, payload: Value) {
        self.seq += 1;
        let mut event = json!({"seq": self.seq, "time": format!("2026-11-01T12:00:{:02}Z", self.seq % 60), "type": kind});
        event[kind.replace('.', "_")] = payload;
        let signal = Signal::Event(Box::new(serde_json::from_value(event).expect("event")));
        self.history.push(signal.clone());
        self.folder.apply([signal]);
    }

    fn turn(&mut self, id: &str) {
        self.push("turn.start", json!({"id": id}));
        self.push(
            "message",
            json!({"role": "user", "text": "go", "input": ""}),
        );
    }

    fn end(&mut self, id: &str) {
        self.push("turn.end", json!({"id": id, "status": "done"}));
    }

    fn call(&mut self, id: &str, arguments: &Value) {
        self.push(
            "message",
            json!({"role": "assistant", "tool_calls": [{"id": id, "name": "shell", "arguments": arguments}]}),
        );
    }

    fn start(&mut self, id: &str, command: &str) {
        self.call(id, &json!({"action": "run", "command": command}));
    }

    fn poll(&mut self, id: &str, process: &str) {
        self.call(id, &json!({"action": "poll", "id": process}));
    }

    /// A shell result of process `process`, with its recorded facts.
    fn observe(&mut self, call: &str, process: &str, running: bool, exit: Option<i64>, out: &str) {
        let text = json!({"id": process, "running": running, "exit_code": exit, "output": out});
        self.push(
            "message",
            json!({"role": "tool", "tool_call_id": call, "text": text.to_string(),
                "facts": {"shell": {"id": process, "background": running, "exit_code": exit}}}),
        );
    }

    fn snap(&mut self) -> SessionSnap {
        self.folder.snapshot(Duration::ZERO)
    }
}

#[test]
fn merged_reports_count_as_calls_without_repeating_process_status() {
    let mut journal = Journal::new();
    journal.turn("t1");
    journal.start("run", "cargo test");
    journal.observe("run", "job", true, None, "started");
    journal.poll("early", "job");
    journal.observe("early", "job", true, None, "running");
    let head = |snap: SessionSnap| {
        snap.rows
            .iter()
            .find_map(|row| {
                if let RowBody::Group(group) = &*row.body {
                    Some((row.id, group.calls, group.running, group.failed))
                } else {
                    None
                }
            })
            .expect("work disclosure")
    };
    let (id, calls, running, failed) = head(journal.snap());
    assert_eq!((calls, running, failed), (2, true, 0));
    journal.poll("last", "job");
    journal.observe("last", "job", false, Some(1), "failed");
    assert_eq!(head(journal.snap()), (id, 3, false, 1));
}

fn rows(snap: &SessionSnap) -> Vec<&Row> {
    snap.rows.iter().collect()
}

/// The tool rows of the feed, not those of the original observations that
/// a surface holds folded under it.
fn tools(snap: &SessionSnap) -> Vec<(&Row, &ev_live::row::ToolLine)> {
    let mut found = Vec::new();
    let mut inside: Option<u8> = None;
    for row in &snap.rows {
        if inside.is_some_and(|depth| row.depth > depth) {
            continue;
        }
        inside = None;
        match &*row.body {
            RowBody::Originals(_) => inside = Some(row.depth),
            RowBody::Tool(line) => found.push((row, line)),
            _ => {}
        }
    }
    found
}

/// The kept output of the first process surface: the text its `Terminal`
/// chunks are ranges of.
fn kept(snap: &SessionSnap) -> String {
    snap.rows
        .iter()
        .find_map(|r| match &*r.body {
            RowBody::Output(o) if o.kind == OutputKind::Terminal => Some(o.source.to_string()),
            _ => None,
        })
        .unwrap_or_default()
}

fn dumped(snap: &SessionSnap) -> String {
    let mut out = String::new();
    ev_live::dump(&snap.rows, &mut out);
    out
}

#[test]
fn a_process_shows_one_of_five_statuses_in_the_products_words() {
    // (running, exit code, whether the result is a recorded observation).
    let cases: [(Option<bool>, Option<i64>, ProcessStatus, &str); 5] = [
        (Some(false), Some(0), ProcessStatus::Completed, "Completed"),
        (Some(false), None, ProcessStatus::Completed, "Completed"),
        (
            Some(false),
            Some(101),
            ProcessStatus::Failed(101),
            "Failed \u{b7} exit 101",
        ),
        (
            Some(true),
            None,
            ProcessStatus::Running,
            "Running when last observed",
        ),
        (
            None,
            None,
            ProcessStatus::NotReported,
            "Status not reported",
        ),
    ];
    for (running, exit, status, label) in cases {
        let mut journal = Journal::new();
        journal.turn("t1");
        journal.start("c1", "make");
        let mut body = json!({"id": "sh1", "output": "x\n"});
        if let Some(running) = running {
            body["running"] = json!(running);
        }
        if let Some(code) = exit {
            body["exit_code"] = json!(code);
        }
        journal.push(
            "message",
            json!({"role": "tool", "tool_call_id": "c1", "text": body.to_string()}),
        );
        let snap = journal.snap();
        let (_, line) = tools(&snap)[0];
        assert_eq!(line.process, Some(status), "{body}");
        assert_eq!(status.label(), label);
    }
    // no report yet.
    let mut journal = Journal::new();
    journal.turn("t1");
    journal.start("c1", "make");
    let snap = journal.snap();
    let (_, line) = tools(&snap)[0];
    assert_eq!(line.process, Some(ProcessStatus::Awaiting));
    assert_eq!(ProcessStatus::Awaiting.label(), "Awaiting observation");
}

#[test]
fn a_report_in_a_later_turn_updates_the_starting_call_and_has_no_row() {
    let mut journal = Journal::new();
    journal.turn("t1");
    journal.start("c1", "cargo test");
    journal.observe("c1", "sh1", true, None, "one\n");
    journal.push("message", json!({"role": "assistant", "text": "waiting"}));
    journal.end("t1");
    journal.turn("t2");
    let before = journal.snap();
    let origin = tools(&before)[0].0.id;
    let rev = tools(&before)[0].0.rev;
    assert_eq!(kept(&before), "one");

    // a poll and its result in the next turn: no row of its own, and the
    // surface in the first turn shows the new output and status.
    journal.poll("c2", "sh1");
    journal.observe("c2", "sh1", true, None, "two\n");
    let running = journal.snap();
    assert_eq!(tools(&running).len(), 1, "{}", dumped(&running));
    assert_eq!(kept(&running), "one\ntwo");
    let (row, line) = tools(&running)[0];
    assert_eq!(
        (row.id, line.process),
        (origin, Some(ProcessStatus::Running))
    );
    assert!(row.rev > rev, "the surface changed");
    assert_eq!(line.state, ToolState::Background);
    assert_eq!(line.verb, "Started");
    // nothing else of the first turn was rebuilt: its other rows are the
    // very rows they were, wherever the surface's rows moved them.
    for old in rows(&before) {
        if matches!(&*old.body, RowBody::Tool(_) | RowBody::Output(_)) {
            continue;
        }
        let now = rows(&running)
            .into_iter()
            .find(|r| r.id == old.id)
            .expect("the row stays");
        assert!(old.same(now), "{:?} was rebuilt", old.body);
    }

    journal.poll("c3", "sh1");
    journal.observe("c3", "sh1", false, Some(0), "three\n");
    let done = journal.snap();
    assert_eq!(tools(&done).len(), 1);
    assert_eq!(kept(&done), "one\ntwo\nthree");
    let (row, line) = tools(&done)[0];
    assert!(row.rev > tools(&running)[0].0.rev);
    assert_eq!(line.process, Some(ProcessStatus::Completed));
    assert_eq!((line.state, &*line.verb), (ToolState::Done, "Ran"));
}

#[test]
fn shell_wait_reports_a_failed_inherited_process_on_the_wait() {
    let mut journal = Journal::new();
    journal.turn("t1");
    journal.start("run", "worker");
    journal.observe("run", "sh1", true, None, "");
    journal.call("join", &json!({"action":"wait","ids":["sh1","1:sh1"]}));
    journal.push(
        "message",
        json!({"role":"tool","tool_call_id":"join","text":json!({
        "complete":true,"results":[
            {"id":"sh1","running":false,"exit_code":0,"output":"ok"},
            {"id":"1:sh1","running":false,"exit_code":7,"output":"failed"}
        ]
    }).to_string()}),
    );
    let snap = journal.snap();
    assert_eq!(tools(&snap)[0].1.state, ToolState::Done);
    assert_eq!(tools(&snap)[1].1.state, ToolState::Failed);
}

#[test]
fn shell_wait_updates_all_earlier_processes_like_cold_replay() {
    for ids in [json!(["sh1", "sh2"]), json!(r#"["sh1","sh2"]"#)] {
        check_wait_replay(&ids);
    }
}

fn check_wait_replay(ids: &Value) {
    let mut journal = Journal::new();
    journal.turn("t1");
    for id in ["sh1", "sh2"] {
        journal.start(id, "worker");
        journal.observe(id, id, true, None, "started\n");
    }
    journal.end("t1");
    journal.turn("t2");
    assert!(
        tools(&journal.snap())
            .iter()
            .all(|(_, line)| line.process == Some(ProcessStatus::Running))
    );
    journal.call("join", &json!({"action":"wait","ids":ids}));
    journal.push(
        "message",
        json!({"role":"tool","tool_call_id":"join","text":json!({
        "complete":true,"results":[
            {"id":"sh1","running":false,"exit_code":0,"output":"finished\n"},
            {"id":"sh2","running":false,"exit_code":7,"output":"failed\n"}
        ]
    }).to_string()}),
    );
    let warm = journal.snap();
    let mut reopened = Folder::new("s".into());
    reopened.apply(journal.history);
    let cold = reopened.snapshot(Duration::ZERO);
    assert_eq!(tools(&warm)[0].1.process, Some(ProcessStatus::Completed));
    assert_eq!(tools(&warm)[1].1.process, Some(ProcessStatus::Failed(7)));
    assert_eq!(kept(&warm), "started\nfinished");
    assert_eq!(dumped(&warm), dumped(&cold));
}

#[test]
fn a_process_preview_reopens_and_drops_its_old_epoch_on_reset() {
    let replay = |text: &str| {
        let mut journal = Journal::new();
        journal.turn("t1");
        journal.start("c1", "make");
        journal.observe("c1", "sh1", true, None, text);
        assert_eq!(kept(&journal.snap()), text.trim_end_matches('\n'));
        journal.end("t1");
        journal.turn("t2");
        journal.poll("c2", "sh1");
        journal.observe("c2", "sh1", false, Some(7), "finished\n");
        journal
    };
    let mut original = replay("original\n");
    let warm = original.snap();
    let mut reopened = Folder::new("s".into());
    reopened.apply(original.history.iter().cloned());
    let cold = reopened.snapshot(Duration::ZERO);
    assert_eq!(dumped(&cold), dumped(&warm));
    assert_eq!(kept(&cold), "original\nfinished");
    assert_eq!(tools(&cold)[0].1.process, Some(ProcessStatus::Failed(7)));

    // the replacement reuses the same origin and observation sequences.
    // none of the old output survives a reset.
    let mut replacement = replay("replacement\n");
    original.folder.apply([Signal::Reset]);
    original.folder.apply(replacement.history.iter().cloned());
    let reset = original.snap();
    assert_eq!(dumped(&reset), dumped(&replacement.snap()));
    assert_eq!(kept(&reset), "replacement\nfinished");
}

#[test]
fn a_report_keeps_its_own_row_only_when_the_product_says() {
    // (what the result adds to its message, whether it keeps a row).
    let cases: [(&str, Value, bool); 7] = [
        ("an ordinary report", json!({}), false),
        ("a failed report", json!({"failed": true}), true),
        ("an interrupted report", json!({"interrupted": true}), true),
        ("a skipped report", json!({"skipped": true}), true),
        (
            "attachments",
            json!({"attachments": [{"ref": "ab".repeat(32), "name": "s.png", "mime": "image/png", "size": 1}]}),
            true,
        ),
        (
            "test results",
            json!({"facts": {"shell": {"id": "sh1", "background": true},
                "tests": {"runner": "cargo", "totals": {"tests": 1, "passed": 1}, "files": []}}}),
            true,
        ),
        (
            "a report that exited",
            json!({"facts": {"shell": {"id": "sh1", "exit_code": 0}}}),
            false,
        ),
    ];
    for (what, extra, keeps) in cases {
        let mut journal = Journal::new();
        journal.turn("t1");
        journal.start("c1", "make");
        journal.observe("c1", "sh1", true, None, "a\n");
        journal.poll("c2", "sh1");
        let mut message = json!({"role": "tool", "tool_call_id": "c2",
            "text": json!({"id": "sh1", "running": true, "output": "b\n"}).to_string()});
        for (key, value) in extra.as_object().expect("object") {
            message[key] = value.clone();
        }
        journal.push("message", message);
        let snap = journal.snap();
        let count = tools(&snap).len();
        assert_eq!(count == 2, keeps, "{what}\n{}", dumped(&snap));
    }
}

#[test]
fn the_kept_output_is_the_last_16_kib_and_the_preview_is_12_lines_or_1600_bytes() {
    // lines of two-byte characters, so the cut can fall inside one.
    let line = format!("{}\n", "\u{e9}".repeat(99));
    let output = line.repeat(300);
    assert!(output.len() > 2 * 16 * 1024 / 2);
    let mut journal = Journal::new();
    journal.turn("t1");
    journal.start("c1", "yes");
    journal.observe("c1", "sh1", false, Some(0), &output);
    let snap = journal.snap();
    let expected = {
        let cut = output.len() - 16 * 1024;
        let at = output.ceil_char_boundary(cut);
        output[at..].trim_end_matches('\n').to_owned()
    };
    assert_eq!(kept(&snap), expected);
    assert!(
        dumped(&snap).contains("earlier output omitted"),
        "{}",
        dumped(&snap)
    );
    let chunks: Vec<_> = snap
        .rows
        .iter()
        .filter_map(|r| match &*r.body {
            RowBody::Output(o) if o.kind == OutputKind::Terminal => Some(o),
            _ => None,
        })
        .collect();
    // 12 lines of 199 bytes show: 2,388 bytes is more than 1,600, so the
    // bytes limit comes first.
    assert!(chunks[0].preview && chunks[0].text().len() <= 1600);
    // what the preview leaves out of the kept output and its newline.
    assert_eq!(
        chunks[0].remaining,
        (expected.len() + 1 - chunks[0].text().len()) as u64
    );
    assert!(chunks[1..].iter().all(|c| c.more && c.lines <= 40));
    // the chunks tile the kept output: each starts where the last ended,
    // or after the newline that ended it.
    let mut end = 0;
    for chunk in &chunks {
        assert!(
            chunk.range.start == end || chunk.range.start == end + 1 && end > 0,
            "{chunk:?}"
        );
        end = chunk.range.end;
    }
    assert_eq!(end as usize, expected.len());

    // a short output: 12 lines show, and the rest is the hidden bytes.
    let mut journal = Journal::new();
    journal.turn("t1");
    journal.start("c1", "seq 20");
    let text = (1..=20).fold(String::new(), |text, n| text + &n.to_string() + "\n");
    journal.observe("c1", "sh1", false, Some(0), &text);
    let snap = journal.snap();
    let chunks: Vec<_> = snap
        .rows
        .iter()
        .filter_map(|r| match &*r.body {
            RowBody::Output(o) if o.kind == OutputKind::Terminal => Some(o),
            _ => None,
        })
        .collect();
    assert_eq!(chunks[0].text(), "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12");
    assert_eq!(chunks[0].lines, 12);
    // "\n13\n...\n20\n" is hidden: 8 numbers of 2 bytes + 8 newlines + the one before.
    assert_eq!(chunks[0].remaining, 1 + 8 * 3);
    assert_eq!((chunks[1].first_line, chunks[1].lines), (13, 8));
    assert!(!dumped(&snap).contains("omitted"));

    // a single long line is cut at 1,600 bytes.
    let mut journal = Journal::new();
    journal.turn("t1");
    journal.start("c1", "long");
    journal.observe(
        "c1",
        "sh1",
        false,
        Some(0),
        &format!("{}\n", "x".repeat(5000)),
    );
    let snap = journal.snap();
    let chunks: Vec<_> = snap
        .rows
        .iter()
        .filter_map(|r| match &*r.body {
            RowBody::Output(o) if o.kind == OutputKind::Terminal => Some(o),
            _ => None,
        })
        .collect();
    assert_eq!(chunks[0].text().len(), 1600);
    assert_eq!(chunks[0].remaining, 5001 - 1600);
    assert_eq!(chunks[1].text().len(), 3400);
}

#[test]
fn a_cut_or_missing_output_leaves_a_marker_in_the_joined_text() {
    let mut journal = Journal::new();
    journal.turn("t1");
    journal.start("c1", "make");
    journal.observe("c1", "sh1", true, None, "head\n");
    journal.poll("c2", "sh1");
    let text = json!({"id": "sh1", "running": true, "truncated": true, "output": "tail\n"});
    journal.push(
        "message",
        json!({"role": "tool", "tool_call_id": "c2", "text": text.to_string()}),
    );
    // facts only: the journal kept no output for this report, which
    // counts as cut as well.
    journal.poll("c3", "sh1");
    journal.push(
        "message",
        json!({"role": "tool", "tool_call_id": "c3", "text": "capped",
            "facts": {"shell": {"id": "sh1", "background": true}}}),
    );
    let snap = journal.snap();
    assert_eq!(
        kept(&snap),
        "head\n\n[Output gap: this observation was truncated]\ntail\n\n\
         [Output gap: this observation was truncated]\n\n\
         [Output unavailable; inspect the original observation]"
    );
}

#[test]
fn shell_activity_keeps_an_early_diagnostic_after_quiet_and_output_polls() {
    let mut journal = Journal::new();
    journal.turn("t1");
    journal.start("run", "cargo check --workspace");
    journal.observe("run", "job", true, None, "");
    let started = journal.snap();
    let id = tools(&started)[0].0.id;
    journal.poll("early", "job");
    let warning = "src/main.rs:8:5: warning: unused value\n";
    let late_output = format!(
        "head\n{}{warning}{}",
        "λ".repeat(10_001) + "\n",
        "quiet\n".repeat(3000)
    );
    journal.observe("early", "job", true, None, &late_output);
    let early = journal.snap();
    let original = |snap: &SessionSnap| {
        let rows = rows(snap);
        rows.windows(2)
            .find_map(|pair| match (&*pair[0].body, &*pair[1].body) {
                (RowBody::Tool(line), RowBody::Output(o))
                    if line.output_warning
                        && o.kind == OutputKind::Result
                        && o.source.contains(warning) =>
                {
                    assert!(o.source.starts_with("head\n"));
                    assert!(o.source.contains("[Output gap:"));
                    assert!(o.source.len() <= 20_000);
                    Some(pair[0].id)
                }
                _ => None,
            })
    };
    let early_id = original(&early).expect("original warning");
    let output = "checking package\n".repeat(80);
    for n in 0..40 {
        let call = format!("p{n}");
        journal.poll(&call, "job");
        journal.observe(
            &call,
            "job",
            true,
            None,
            if n % 2 == 0 { "" } else { &output },
        );
        let snap = journal.snap();
        assert_eq!(tools(&snap).len(), 1);
        assert_eq!(tools(&snap)[0].0.id, id);
        assert_eq!(tools(&snap)[0].1.process, Some(ProcessStatus::Running));
    }
    journal.poll("last", "job");
    journal.observe("last", "job", false, Some(0), "Finished\n");
    let snap = journal.snap();
    assert_eq!(tools(&snap).len(), 1);
    assert_eq!(tools(&snap)[0].0.id, id);
    assert_eq!(tools(&snap)[0].1.process, Some(ProcessStatus::Completed));
    assert!(!kept(&snap).contains(warning));
    assert!(dumped(&snap).contains("omitted"));
    assert_eq!(original(&snap), Some(early_id));
    assert!(tools(&snap)[0].1.process_has_reports);
    assert!(tools(&snap)[0].1.output_warning);
    let copied = journal
        .folder
        .shell_transcript(id)
        .expect("copy transcript");
    assert!(copied.transcript.contains(warning));
    let group = snap
        .rows
        .iter()
        .find_map(|r| match &*r.body {
            RowBody::Group(group) => Some(group),
            _ => None,
        })
        .expect("work disclosure");
    assert_eq!(group.calls, 43);
    assert_eq!(&*group.label, "Ran a command, made 42 shell control calls");
    assert!(
        snap.rows
            .iter()
            .any(|r| matches!(&*r.body, RowBody::Originals(h) if (h.count, h.hidden) == (43, 10)))
    );
    let mut cold = Folder::new(Arc::from("s"));
    cold.apply(journal.history);
    let cold = cold.snapshot(Duration::ZERO);
    let cold_tools = tools(&cold);
    assert_eq!(cold_tools[0].0.id, id);
    assert!(cold_tools[0].1.process_has_reports);
    assert!(cold_tools[0].1.output_warning);
    assert_eq!(original(&cold), Some(early_id));
    assert_eq!(dumped(&cold), dumped(&snap));
}

#[test]
fn the_original_observations_are_folded_rows_of_each_call() {
    let mut journal = Journal::new();
    journal.turn("t1");
    journal.start("c1", "make");
    journal.observe("c1", "sh1", true, None, "0\n");
    let alone = journal.snap();
    assert!(
        !dumped(&alone).contains("[originals]"),
        "the call alone is its own original"
    );
    for n in 1..=40 {
        let call = format!("p{n}");
        journal.poll(&call, "sh1");
        journal.observe(&call, "sh1", true, None, &format!("{n}\n"));
    }
    let snap = journal.snap();
    let rows = rows(&snap);
    let at = rows
        .iter()
        .position(|r| matches!(&*r.body, RowBody::Originals(_)))
        .expect("originals");
    let RowBody::Originals(head) = &*rows[at].body else {
        unreachable!()
    };
    assert_eq!((head.count, head.hidden), (41, 9), "the newest 32 show");
    assert_eq!(rows[at].fold, ev_live::Fold::Closed, "folded by default");
    let calls: Vec<_> = rows[at + 1..]
        .iter()
        .take_while(|r| r.depth > rows[at].depth)
        .filter(|r| matches!(&*r.body, RowBody::Tool(_)))
        .collect();
    assert_eq!(calls.len(), 32);
    assert!(calls.iter().all(|r| r.depth == rows[at].depth + 1));
    // the call that started the process shows once, as the surface.
    assert_eq!(tools(&snap).len(), 1);
    // the last of them is the last poll, with its own output under it.
    let last = calls.last().expect("a call");
    assert_eq!(last.fold, ev_live::Fold::Closed);
    let RowBody::Tool(line) = &*last.body else {
        unreachable!()
    };
    assert_eq!((&*line.verb, &*line.hint), ("Checked command", "poll sh1"));
}

#[test]
fn a_ref_to_a_merged_report_points_at_the_starting_call() {
    let mut journal = Journal::new();
    journal.turn("t1");
    journal.start("c1", "make");
    journal.observe("c1", "sh1", true, None, "a\n");
    journal.poll("c2", "sh1");
    journal.observe("c2", "sh1", false, Some(0), "b\n");
    let text = "It [ran](ev:ref/sh1).";
    journal.push(
        "message",
        json!({"role": "assistant", "text": text, "marks": [{
            "kind": "ref", "src": [3, 20], "text": [4, 7], "ref": "sh1", "calls": ["c1", "c2"]}]}),
    );
    let snap = journal.snap();
    let origin = tools(&snap)[0].0.id;
    let target = snap
        .rows
        .iter()
        .find_map(|r| match &*r.body {
            RowBody::Text(b) => b.spans.iter().find_map(|s| s.target.clone()),
            _ => None,
        })
        .expect("a target");
    assert_eq!(
        *target,
        LinkTarget::Shell {
            id: "sh1".into(),
            row: Some(origin)
        },
        "the poll has no row; the surface is the run"
    );
}
