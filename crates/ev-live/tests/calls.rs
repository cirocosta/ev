//! The calls of each tool on the summary: one per call in order, with
//! the hint made once and scoped by the directory a shell call named, a
//! failed flag, the time, and the id of the call's row in the feed.

use std::sync::Arc;
use std::time::Duration;

use ev_live::summary::{Call, CallAt, summarize_watched};
use ev_live::{Folder, Signal};
use ev_protocol::{Event, Transcript};
use serde_json::{Value, json};

fn fixtures() -> Vec<Vec<Event>> {
    let root = env!("CARGO_MANIFEST_DIR");
    let mut all = Vec::new();
    for dir in [
        format!("{root}/../ev-protocol/tests/fixtures"),
        format!("{root}/tests/fixtures"),
    ] {
        for entry in std::fs::read_dir(&dir).expect("fixtures") {
            let path = entry.expect("entry").path();
            if path.extension().is_some_and(|e| e == "jsonl") {
                all.push(
                    std::fs::read_to_string(&path)
                        .expect("fixture")
                        .lines()
                        .map(|line| serde_json::from_str(line).expect("event"))
                        .collect(),
                );
            }
        }
    }
    all
}

fn watched() -> Folder {
    let mut folder = Folder::new(Arc::from("s"));
    folder.watch_calls(true);
    folder
}

fn fold(events: Vec<Event>) -> Folder {
    let mut folder = watched();
    folder.apply(
        events
            .into_iter()
            .map(|event| Signal::Event(Box::new(event))),
    );
    folder
}

#[test]
fn every_tool_lists_each_of_its_calls_and_each_row_is_found_by_its_place() {
    let mut checked = 0;
    for events in fixtures() {
        let now = chrono::DateTime::parse_from_rfc3339("2030-01-01T00:00:00Z").expect("a time");
        let scratch = summarize_watched(&Transcript::from_events(&events), now);
        let mut folder = fold(events);
        let snap = folder.snapshot(Duration::ZERO);
        let summary = &snap.summary;
        for (name, count) in &*summary.tools {
            let calls = summary.calls_of(name).expect("the tool's calls");
            assert_eq!(calls.len(), *count as usize, "{name}");
            assert_eq!(calls.iter_from(0).count(), calls.len());
            assert_eq!(calls.iter_from(1).count(), calls.len().saturating_sub(1));
            let at: Vec<CallAt> = calls.iter_from(0).map(Call::at).collect();
            let rows = folder.call_rows(&at).expect("rows");
            assert_eq!(rows.len(), at.len());
            // the plan, a question and a poll of a shell process are shown
            // by other rows than their own
            if matches!(
                &**name,
                "read_file" | "edit_file" | "write_file" | "grep_files"
            ) {
                for (call, row) in at.iter().zip(&rows) {
                    let row = row.as_ref().expect("a row for the call");
                    assert_eq!(row.id, call.row, "{name}");
                    let ev_live::RowBody::Tool(line) = &*row.body else {
                        panic!("{name}: the call's row is not a tool row");
                    };
                    assert_eq!(&*line.name, &**name);
                    // and the row is the one the tree holds
                    assert!(snap.rows.iter().any(|r| r.id == call.row));
                    checked += 1;
                }
            }
        }
        // the memo's lists are what a walk from nothing makes
        assert_eq!(summary.calls, scratch.calls);
    }
    assert!(checked > 0, "no fixture had a call");
}

#[test]
fn a_call_holds_no_text_so_folding_one_builds_no_hint() {
    // every field is listed: a hint would have to be added here, and
    // each of these is a copy, an id, or a pointer to a directory a shell
    // call named that the summary already holds
    let mut folder = watched();
    folder.apply(turn(
        &[("read_file", json!({"path": "/w/a.rs"}), false)],
        true,
    ));
    let snap = folder.snapshot(Duration::ZERO);
    let call = snap
        .summary
        .calls_of("read_file")
        .expect("reads")
        .get(0)
        .expect("a call");
    let Call {
        row: _,
        entry: _,
        item: _,
        failed: _,
        time: _,
        own: None,
        scope: None,
    } = call
    else {
        panic!("a call that names no directory records none");
    };
    assert!(std::mem::size_of::<Call>() <= 96);
}

#[test]
fn a_call_that_is_not_where_the_summary_said_gives_no_row() {
    let mut folder = watched();
    folder.apply(turn(
        &[("read_file", json!({"path": "/w/a.rs"}), false)],
        true,
    ));
    let snap = folder.snapshot(Duration::ZERO);
    let call = snap
        .summary
        .calls_of("read_file")
        .expect("reads")
        .get(0)
        .expect("a call")
        .at();
    let wrong = [
        CallAt {
            row: ev_live::RowId(call.row.0 ^ 1),
            ..call
        },
        CallAt { entry: 99, ..call },
        CallAt { item: 99, ..call },
    ];
    for wrong in wrong {
        assert!(folder.call_rows(&[wrong]).expect("rows")[0].is_none());
    }
    assert!(folder.call_rows(&[call]).expect("rows")[0].is_some());
}

fn raw(seq: u64, kind: &str, payload: &Value) -> Event {
    let time = format!("2026-10-18T22:{:02}:{:02}+02:00", (seq / 60) % 60, seq % 60);
    let mut value = json!({"seq": seq, "time": time, "type": kind});
    value[kind.replace('.', "_")] = payload.clone();
    serde_json::from_value(value).expect("event")
}

fn event(seq: u64, kind: &str, payload: &Value) -> Signal {
    Signal::Event(Box::new(raw(seq, kind, payload)))
}

/// A turn of calls `(tool, arguments, failed)`, each with its result.
fn turn(calls: &[(&str, Value, bool)], end: bool) -> Vec<Signal> {
    turn_events(calls, end)
        .into_iter()
        .map(|event| Signal::Event(Box::new(event)))
        .collect()
}

fn turn_events(calls: &[(&str, Value, bool)], end: bool) -> Vec<Event> {
    let event = raw;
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
    let mut seq = 5;
    for (n, (name, arguments, failed)) in calls.iter().enumerate() {
        let id = format!("c{n}");
        events.push(event(
            seq,
            "message",
            &json!({"role": "assistant", "tool_calls": [{
                "id": id, "name": name, "arguments": arguments
            }]}),
        ));
        let mut result = json!({"role": "tool", "text": "ok", "tool_call_id": id});
        if *failed {
            result["failed"] = json!(true);
        }
        events.push(event(seq + 1, "message", &result));
        seq += 2;
    }
    if end {
        events.push(event(
            seq,
            "turn.end",
            &json!({"id": "t", "status": "done"}),
        ));
    }
    events
}

/// The line the old panel showed for the call (`scoped_call_hint` in
/// the old viewer's inspector): the first of the session's directory,
/// the call's own and the carried scope that holds the path is the root.
fn old_panel_hint(tool: &ev_protocol::ToolCallItem, session: &str, scope: &str) -> String {
    let arg = |name: &str| {
        tool.call
            .arguments
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    let root = [session, arg("cwd"), scope]
        .into_iter()
        .find(|root| root.starts_with('/') && std::path::Path::new(arg("path")).starts_with(root))
        .unwrap_or(session);
    ev_live::row::internals::shared_hint(tool, root).to_string()
}

#[test]
fn the_panels_line_is_the_rows_hint_with_the_scope_taken_off_a_path() {
    let calls = [
        ("read_file", json!({"path": "/other/a.rs"}), false),
        ("shell", json!({"command": "ls", "cwd": "/other"}), false),
        ("read_file", json!({"path": "/other/b.rs"}), false),
        (
            "read_file",
            json!({"path": "/w/c.rs", "start_line": 4}),
            true,
        ),
        (
            "grep_files",
            json!({"query": "x", "path": "/other/sub"}),
            false,
        ),
        (
            "glob_files",
            json!({"pattern": "*.rs", "path": "/other"}),
            false,
        ),
        ("grep_files", json!({"query": "y", "path": "src"}), false),
        (
            "write_file",
            json!({"path": "/own/d.rs", "cwd": "/own"}),
            false,
        ),
        ("edit_file", json!({"path": "/elsewhere/e.rs"}), false),
        ("shell", json!({"command": "ls", "cwd": "relative"}), false),
        (
            "shell",
            json!({"command": "ls", "action": "poll", "id": "p", "cwd": "/poll"}),
            false,
        ),
        ("read_file", json!({"path": "/poll/f.rs"}), false),
    ];
    for end in [true, false] {
        let mut folder = watched();
        folder.apply(turn(&calls, end));
        let snap = folder.snapshot(Duration::ZERO);
        let items = {
            let events = turn_events(&calls, end);
            Transcript::from_events(&events)
        };
        let tools: Vec<&ev_protocol::ToolCallItem> = items
            .turns()
            .flat_map(|t| t.items.iter())
            .filter_map(|i| match i {
                ev_protocol::Item::Tool(t) => Some(t),
                _ => None,
            })
            .collect();
        // walk as the old panel did, carrying the scope
        let mut scope = "/w".to_string();
        let mut checked = 0;
        let mut seen = std::collections::HashMap::new();
        for tool in tools {
            let arg = |n: &str| tool.call.arguments.get(n).and_then(Value::as_str);
            if tool.call.name == "shell"
                && arg("action").is_none_or(|a| a.is_empty() || a == "run")
                && let Some(dir) = arg("cwd").filter(|d| d.starts_with('/'))
            {
                scope = dir.to_string();
            }
            let nth = seen.entry(tool.call.name.clone()).or_insert(0);
            let call = snap
                .summary
                .calls_of(&tool.call.name)
                .and_then(|calls| calls.get(*nth))
                .expect("the call");
            *nth += 1;
            let row = folder.call_rows(&[call.at()]).expect("rows").remove(0);
            let Some(row) = row else { continue };
            let ev_live::RowBody::Tool(line) = &*row.body else {
                continue;
            };
            let shown = ev_live::row::scoped_hint(
                &tool.call.name,
                &line.hint,
                call.own.as_deref(),
                call.scope.as_deref(),
            );
            assert_eq!(
                shown,
                old_panel_hint(tool, "/w", &scope),
                "{} {}, turn ended: {end}",
                tool.call.name,
                tool.call.arguments
            );
            checked += 1;
        }
        assert!(checked >= 8, "{checked} calls compared");
        let reads = snap.summary.calls_of("read_file").expect("reads");
        let failed: Vec<bool> = reads.iter_from(0).map(|c| c.failed).collect();
        assert_eq!(failed, [false, false, true, false]);
    }
}

#[test]
fn the_scope_a_finished_turn_left_goes_on_in_the_turn_that_follows() {
    let mut folder = watched();
    folder.apply(turn(
        &[("shell", json!({"command": "ls", "cwd": "/other"}), false)],
        true,
    ));
    // the finished turn is published, then a new one starts
    let first = folder.snapshot(Duration::ZERO);
    assert_eq!(first.summary.calls_of("shell").expect("shell").len(), 1);
    let more = vec![
        event(
            8,
            "input",
            &json!({"id": "j", "text": "more", "mode": "queue"}),
        ),
        event(9, "turn.start", &json!({"id": "u"})),
        event(
            10,
            "message",
            &json!({"role": "user", "text": "more", "input": "j"}),
        ),
        event(
            11,
            "message",
            &json!({"role": "assistant", "tool_calls": [{
                "id": "d0", "name": "read_file", "arguments": {"path": "/other/z.rs"}
            }]}),
        ),
        event(
            12,
            "message",
            &json!({"role": "tool", "text": "ok", "tool_call_id": "d0"}),
        ),
    ];
    folder.apply(more);
    let snap = folder.snapshot(Duration::ZERO);
    let reads = snap.summary.calls_of("read_file").expect("reads");
    let call = reads.get(0).expect("a call");
    assert_eq!(call.scope.as_deref(), Some("/other"));
    let row = folder
        .call_rows(&[call.at()])
        .expect("rows")
        .remove(0)
        .expect("a row");
    let ev_live::RowBody::Tool(line) = &*row.body else {
        panic!("a tool row");
    };
    assert_eq!(&*line.hint, "/other/z.rs");
    let shown = ev_live::row::scoped_hint("read_file", &line.hint, None, call.scope.as_deref());
    assert_eq!(shown, "./z.rs");
}

#[test]
fn a_link_names_its_session_on_its_own_machine_or_another() {
    use ev_live::summary::ChildLink;
    let own: Arc<str> = "alpha".into();
    let link = |machine: &str| ChildLink {
        machine: machine.into(),
        id: "c1".into(),
        status: "done".into(),
    };
    assert_eq!(link("").key(&own), ev_live::SessionKey::new("alpha", "c1"));
    assert_eq!(
        link("beta").key(&own),
        ev_live::SessionKey::new("beta", "c1")
    );
}
