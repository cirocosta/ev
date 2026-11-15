//! The activity summary on the snapshot: a golden dump for every fixture
//! journal, and how snapshots share it while a long turn runs.

#![allow(clippy::format_push_string, clippy::too_many_lines)] // helpers build text

use std::sync::Arc;
use std::time::Duration;

use ev_live::summary::SessionSummary;
use ev_live::{Folder, Signal};
use ev_protocol::Event;
use serde_json::{Value, json};

/// Every fixture as its name and path, sorted by name (the protocol's
/// journals and this crate's).
fn fixtures() -> Vec<(String, String)> {
    let root = env!("CARGO_MANIFEST_DIR");
    let mut found = Vec::new();
    for dir in [
        format!("{root}/../ev-protocol/tests/fixtures"),
        format!("{root}/tests/fixtures"),
    ] {
        for entry in std::fs::read_dir(&dir).expect("fixtures") {
            let path = entry.expect("entry").path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if let Some(name) = name.strip_suffix(".jsonl") {
                found.push((name.to_owned(), path.display().to_string()));
            }
        }
    }
    found.sort();
    found
}

/// The summary as text: one fact a line.
fn dump(summary: &SessionSummary) -> String {
    let mut out = String::new();
    let bar = &summary.bar;
    out.push_str(&format!(
        "time: model {}ms, tools {}ms\n",
        bar.model_ms, bar.tools_ms
    ));
    out.push_str("bar:");
    for (kind, share) in &bar.segments {
        out.push_str(&format!(" {kind:?} {:.3}", f64::from(*share)));
    }
    out.push('\n');
    for (name, n) in &*summary.tools {
        out.push_str(&format!("tool {name} {n}\n"));
    }
    for (path, touch) in &*summary.files {
        out.push_str(&format!("file {path} {}\n", touch.label()));
    }
    for child in &*summary.children {
        out.push_str(&format!(
            "child {}/{} {}\n",
            child.machine, child.id, child.status
        ));
    }
    for (path, read) in summary.reads() {
        out.push_str(&format!(
            "read {path} x{} turn {} lines {:?} seq {}\n",
            read.count, read.turn, read.lines, read.seq
        ));
    }
    out
}

#[test]
fn every_fixture_matches_its_golden_summary() {
    let dir = format!("{}/tests/golden/summary", env!("CARGO_MANIFEST_DIR"));
    let bless = std::env::var_os("EV_LIVE_BLESS").is_some_and(|v| v == "1");
    let mut failures = Vec::new();
    for (name, path) in fixtures() {
        let events: Vec<Event> = std::fs::read_to_string(&path)
            .expect("fixture")
            .lines()
            .map(|line| serde_json::from_str(line).expect("event"))
            .collect();
        let mut folder = Folder::new(Arc::from("s"));
        folder.apply(
            events
                .into_iter()
                .map(|event| Signal::Event(Box::new(event))),
        );
        let got = dump(&folder.snapshot(Duration::ZERO).summary);
        let golden = format!("{dir}/{name}.txt");
        if bless {
            std::fs::create_dir_all(&dir).expect("golden dir");
            std::fs::write(&golden, &got).expect("write golden");
            continue;
        }
        match std::fs::read_to_string(&golden) {
            Ok(want) if want == got => {}
            Ok(want) => failures.push(format!("{name}:\n--- golden\n{want}--- got\n{got}")),
            Err(e) => failures.push(format!("{name}: no golden file {golden}: {e}")),
        }
    }
    assert!(
        failures.is_empty(),
        "summaries differ from tests/golden/summary (EV_LIVE_BLESS=1 rewrites them):\n{}",
        failures.join("\n")
    );
}

fn event(seq: u64, kind: &str, payload: &Value) -> Signal {
    let time = format!("2026-10-18T22:{:02}:{:02}+02:00", (seq / 60) % 60, seq % 60);
    let mut value = json!({"seq": seq, "time": time, "type": kind});
    value[kind.replace('.', "_")] = payload.clone();
    Signal::Event(Box::new(serde_json::from_value(value).expect("event")))
}

/// An open turn of `rounds` tool calls: the events from the session's
/// start to the last call's result.
fn open_turn(rounds: u64) -> Vec<Signal> {
    let mut events = vec![
        event(1, "session", &json!({"id": "s", "cwd": "/w"})),
        event(
            2,
            "input",
            &json!({"id": "i", "text": "go", "mode": "queue"}),
        ),
        event(3, "turn.start", &json!({"id": "t"})),
        event(
            4,
            "message",
            &json!({"role": "user", "text": "go", "input": "i"}),
        ),
    ];
    for n in 0..rounds {
        let id = format!("c{n}");
        events.push(event(
            5 + 2 * n,
            "message",
            &json!({"role": "assistant", "tool_calls": [{
                "id": id, "name": "read_file", "arguments": {"path": format!("f{}", n % 7)}
            }]}),
        ));
        events.push(event(
            6 + 2 * n,
            "message",
            &json!({"role": "tool", "text": "ok", "tool_call_id": id}),
        ));
    }
    events
}

#[test]
fn a_long_open_turn_is_summarized_in_proportion_not_at_every_event() {
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(open_turn(400));
    let first = folder.snapshot(Duration::ZERO).summary;
    assert_eq!(first.tools.len(), 1);
    assert_eq!(&*first.tools[0].0, "read_file");
    // one more round: far fewer than a thirty-second of the turn's work,
    // so the last summary stands.
    let mut more = open_turn(401);
    folder.apply(more.split_off(more.len() - 2));
    let second = folder.snapshot(Duration::ZERO).summary;
    assert!(Arc::ptr_eq(&first, &second), "not computed again");
    // enough events make it due, and the count is then exact.
    let mut rounds = 401;
    let mut third = second;
    while Arc::ptr_eq(&first, &third) {
        rounds += 1;
        let mut more = open_turn(rounds);
        folder.apply(more.split_off(more.len() - 2));
        third = folder.snapshot(Duration::ZERO).summary;
        assert!(rounds < 401 + 200, "it became due within the bound");
    }
    assert_eq!(third.tools[0].1, u32::try_from(rounds).unwrap());
    assert_eq!(third.files.len(), 7);
    assert_eq!(third.reads().len(), 7);
}

#[test]
fn a_finished_turn_and_a_new_one_are_summarized_at_once() {
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(open_turn(400));
    let open = folder.snapshot(Duration::ZERO).summary;
    folder.apply([event(
        805,
        "turn.end",
        &json!({"id": "t", "status": "done"}),
    )]);
    let ended = folder.snapshot(Duration::ZERO).summary;
    assert!(!Arc::ptr_eq(&open, &ended), "the end of a turn is due");
    // an unchanged summary keeps its lists.
    folder.apply([event(806, "close", &json!({}))]);
    let after = folder.snapshot(Duration::ZERO).summary;
    assert_eq!(*ended, *after);
}
