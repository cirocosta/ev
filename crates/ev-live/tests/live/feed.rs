//! The feed model: tool lines and their verbs, detail rows, activity
//! groups, streaming, and the invariants every journal keeps.

#![allow(
    clippy::format_collect,
    clippy::format_push_string,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::needless_pass_by_value,
    clippy::assert_is_empty,
    clippy::similar_names
)] // test helpers build text by formatting, and a table of cases is long

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use ev_live::row::internals::{output_rows, verb};
use ev_live::row::{
    BlockKind, Decision, DiffKind, Fold, NoteKind, OutputKind, Role, RowBody, ToolState, TurnState,
};
use ev_live::{Firehose, Folder, Params, Row, RowId, SessionSnap, Signal, Source, Tree, dump};
use ev_protocol::{Event, ToolCall, ToolResult};
use serde_json::{Value, json};

const WORK_GROUP_PARITY: &str =
    include_str!("../../../ev-protocol/tests/fixtures/grouping/work-group-parity.jsonl");

fn event(seq: u64, kind: &str, payload: Value) -> Signal {
    let mut event =
        json!({"seq": seq, "time": format!("2026-11-01T12:00:{:02}Z", seq % 60), "type": kind});
    event[kind.replace('.', "_")] = payload;
    Signal::Event(Box::new(serde_json::from_value(event).expect("event")))
}

/// A session with one open turn, which a test feeds event by event.
struct Feed {
    folder: Folder,
    seq: u64,
}

impl Feed {
    fn new() -> Self {
        let mut feed = Self {
            folder: Folder::new(Arc::from("s")),
            seq: 0,
        };
        feed.push("session", json!({"id": "s", "cwd": "/work"}));
        feed.push("turn.start", json!({"id": "t1"}));
        feed.push(
            "message",
            json!({"role": "user", "text": "go", "input": ""}),
        );
        feed
    }

    fn push(&mut self, kind: &str, payload: Value) {
        self.seq += 1;
        self.folder.apply(vec![event(self.seq, kind, payload)]);
    }

    fn call(&mut self, id: &str, name: &str, arguments: Value) {
        self.push(
            "message",
            json!({"role": "assistant", "tool_calls": [{"id": id, "name": name, "arguments": arguments}]}),
        );
    }

    fn result(&mut self, id: &str, text: &str) {
        self.push(
            "message",
            json!({"role": "tool", "tool_call_id": id, "text": text,
                "facts": {"shell": {"id": "", "exit_code": 0}}}),
        );
    }

    fn shell(&mut self, id: &str, command: &str) {
        self.call(id, "shell", json!({"command": command}));
        self.result(id, "ok\n");
    }

    fn snap(&mut self) -> SessionSnap {
        self.folder.snapshot(Duration::ZERO)
    }
}

fn rows(snap: &SessionSnap) -> Vec<&Row> {
    snap.rows.iter().collect()
}

type RenderedRow = (RowId, u8, Fold, Arc<RowBody>);

/// Live and replay agree on the rendered rows, not their revisions.
fn rendered(snap: &SessionSnap) -> Vec<RenderedRow> {
    snap.rows
        .iter()
        .map(|row| (row.id, row.depth, row.fold, Arc::clone(&row.body)))
        .collect()
}

#[test]
fn feed_targets_keep_file_arguments_and_only_exact_owned_child_routes() {
    let mut feed = Feed::new();
    let child = ev_protocol::child_id("s", "call");
    feed.call(
        "read",
        "read_file",
        json!({"path": "/work/report:123", "start_line": 42}),
    );
    feed.call(
        "call",
        "subagent",
        json!({"task": "test", "machine": "worker"}),
    );
    let snap = feed.snap();
    let tools = |snap: &SessionSnap| {
        snap.rows
            .iter()
            .filter_map(|row| match &*row.body {
                RowBody::Tool(line) => Some((
                    line.file_target.as_deref().cloned(),
                    line.agent_targets.as_deref().map(|t| {
                        (
                            t.entries
                                .iter()
                                .map(|entry| (entry.label.clone(), entry.route.clone()))
                                .collect::<Vec<_>>(),
                            t.more,
                        )
                    }),
                )),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let before = tools(&snap);
    let file = before[0].0.as_ref().expect("recorded file");
    assert_eq!(
        (&*file.path, file.line, &*file.cwd, &*file.session.id),
        ("/work/report:123", Some(42), "/work", "s")
    );
    assert!(
        before[1].1.is_none(),
        "predicted route is not even a binding"
    );
    feed.push("delegation", json!({"action":"start", "child":child, "call":"call", "task":"test", "machine":"worker", "permissions":"ask", "status":"starting"}));
    feed.call(
        "wait",
        "subagent",
        json!({"sessions": [&child[..8], child, "11111111111111111111111111111111", child], "machine":"not-worker"}),
    );
    feed.call("generic", "subagent", json!({}));
    let after = tools(&feed.snap());
    let route = ev_live::SessionKey::new("worker", &child);
    assert_eq!(
        after[1].1,
        Some((vec![(String::new(), Some(route.clone()))], 0))
    );
    assert_eq!(
        after[2].1,
        Some((
            vec![
                (child[..8].into(), None),
                (child[..12].into(), Some(route)),
                ("111111111111".into(), None),
            ],
            1
        ))
    );
    assert!(after[3].1.is_none());
}

#[test]
fn commentary_groups_its_search_and_command_but_not_the_answer() {
    let mut feed = Feed::new();
    feed.push(
        "message",
        json!({"role": "assistant", "phase": "commentary", "text": "I'll verify the **macOS** permission APIs and Ev's existing `hooks`.", "tool_calls": [
            {"id": "search", "name": "grep_files", "arguments": {"query": "permission"}},
            {"id": "shell", "name": "shell", "arguments": {"command": "git status --short"}}
        ]}),
    );
    feed.push(
        "message",
        json!({"role": "assistant", "phase": "final_answer", "text": "We can build it ourselves."}),
    );
    let snap = feed.snap();
    assert_eq!(shape(&snap), "T0 U1 R1 R2 N3 X3 X3 o4 A1");
    assert!(group(&snap, 2).intent.is_none());
    let head = group(&snap, 3);
    assert_eq!(
        head.intent.as_deref(),
        Some("I'll verify the macOS permission APIs and Ev's existing hooks.")
    );
    assert_eq!(&*head.label, "Searched once, ran a command");
}

#[test]
fn commentary_titles_keep_literal_code_punctuation() {
    for (note, expected) in [
        (
            "Search `crates/**/*.rs` for **stale** names.",
            "Search crates/**/*.rs for stale names.",
        ),
        (
            "Check ``2**10 `units`!`` here.",
            "Check 2**10 `units`! here.",
        ),
    ] {
        let mut feed = Feed::new();
        feed.push(
            "message",
            json!({"role": "assistant", "phase": "commentary", "text": note,
                "tool_calls": [{"id": "g", "name": "grep_files", "arguments": {"query":"stale"}}]}),
        );
        assert_eq!(group(&feed.snap(), 2).intent.as_deref(), Some(expected));
    }
}

#[test]
fn commentary_and_one_send_form_a_work_group_in_live_and_replay() {
    let derive = |incremental| {
        let mut feed = Feed::new();
        let events = [
            event(
                feed.seq + 1,
                "message",
                json!({
                    "role": "assistant", "phase": "commentary", "text": "I'll send the result.",
                    "tool_calls": [{"id": "send", "name": "session_send", "arguments": {
                        "recipients": [{"session": "abcdef0123456789"}], "text": "Done."
                    }}]
                }),
            ),
            event(
                feed.seq + 2,
                "message",
                json!({"role": "tool", "tool_call_id": "send", "text": "sent"}),
            ),
            event(
                feed.seq + 3,
                "message",
                json!({"role": "assistant", "phase": "final_answer", "text": "Sent."}),
            ),
        ];
        if incremental {
            for event in events {
                feed.folder.apply(vec![event]);
                let _ = feed.snap();
            }
        } else {
            feed.folder.apply(Vec::from(events));
        }
        let snap = feed.snap();
        assert_eq!(shape(&snap), "T0 U1 R1 N2 X2 o3 A1");
        let head = group(&snap, 2);
        assert_eq!(head.calls, 1);
        assert_eq!(head.intent.as_deref(), Some("I'll send the result."));
        rendered(&snap)
    };
    assert_eq!(derive(true), derive(false));
}

#[test]
fn commentary_folds_nest_under_the_original_activity_group_in_live_and_replay() {
    let replay = |incremental| {
        let mut feed = Feed::new();
        feed.call("a", "read_file", json!({"path":"a"}));
        feed.call("b", "read_file", json!({"path":"b"}));
        let mut previous = feed.snap();
        let original = rows(&previous)[2].id;
        let events = [
            event(
                feed.seq + 1,
                "message",
                json!({"role":"assistant","phase":"commentary","text":"Run the check."}),
            ),
            event(
                feed.seq + 2,
                "message",
                json!({"role":"assistant","tool_calls":[{"id":"c","name":"shell","arguments":{"command":"true"}}]}),
            ),
            event(
                feed.seq + 3,
                "message",
                json!({"role":"assistant","phase":"commentary","text":"Have an agent check the result.","tool_calls":[
                    {"id":"review","name":"subagent","arguments":{"task":"Review the result"}},
                    {"id":"read","name":"read_file","arguments":{"path":"result"}}
                ]}),
            ),
            event(
                feed.seq + 4,
                "message",
                json!({"role":"assistant","phase":"final_answer","text":"Done."}),
            ),
        ];
        if incremental {
            for event in events {
                feed.folder.apply(vec![event]);
                let next = feed.snap();
                // attaching a note may replace its position, not the earlier work.
                assert!(
                    next.rows.iter().take(5).map(|row| row.id).eq(previous
                        .rows
                        .iter()
                        .take(5)
                        .map(|row| row.id))
                );
                previous = next;
            }
        } else {
            feed.folder.apply(Vec::from(events));
        }
        let snap = feed.snap();
        let heads: Vec<_> = snap
            .rows
            .iter()
            .filter_map(|row| match &*row.body {
                RowBody::Group(head) => Some((row.id, head.intent.as_deref())),
                _ => None,
            })
            .collect();
        assert_eq!(heads.len(), 3);
        assert_eq!(heads[0], (original, None));
        assert_eq!(heads[1].1, Some("Run the check."));
        assert_eq!(heads[2].1, Some("Have an agent check the result."));
        let calls: Vec<_> = snap
            .rows
            .iter()
            .filter_map(|row| match &*row.body {
                RowBody::Group(head) => {
                    Some((row.depth, head.calls, head.compact_off, head.compact_on))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            calls,
            [
                (1, 5, Fold::Open, Fold::Closed),
                (2, 1, Fold::Open, Fold::Open),
                (2, 2, Fold::Open, Fold::Open)
            ]
        );
        let prose: Vec<_> = snap
            .rows
            .iter()
            .filter_map(|row| match &*row.body {
                RowBody::Text(text) if text.role != Role::User => Some((text.role, row.depth)),
                _ => None,
            })
            .collect();
        assert_eq!(prose, [(Role::Note, 3), (Role::Note, 3), (Role::Answer, 1)]);
        rendered(&snap)
    };
    assert_eq!(replay(true), replay(false));
}

#[test]
fn commentary_binds_across_brief_thinking_but_not_to_the_earlier_read() {
    let mut feed = Feed::new();
    feed.call("read", "read_file", json!({"path":"a"}));
    feed.push(
        "message",
        json!({"role":"assistant","phase":"commentary","text":"Check the capture."}),
    );
    let _ = feed.snap();
    feed.push(
        "thinking",
        json!({"op":"delta","turn":"t1","segment":"short","delta":" "}),
    );
    let _ = feed.snap();
    feed.push("thinking", json!({"op":"end","turn":"t1","segment":"short","duration_ms":13,"truncated":false,"interrupted":false}));
    let _ = feed.snap();
    feed.call("image", "view_artifact", json!({"path":"capture.png"}));
    feed.push(
        "message",
        json!({"role":"assistant","phase":"final_answer","text":"Done."}),
    );
    let snap = feed.snap();
    assert_eq!(shape(&snap), "T0 U1 R1 X2 R2 N3 X3 A1");
    assert_eq!(group(&snap, 2).calls, 2);
    assert_eq!(group(&snap, 4).calls, 1);
}

#[test]
fn commentary_attaches_to_work_but_not_to_the_question_card() {
    let mut feed = Feed::new();
    feed.push("message", json!({"role":"assistant","phase":"commentary","text":"Check the config and ask.","tool_calls":[
        {"id":"read","name":"read_file","arguments":{"path":"config"}},
        {"id":"ask","name":"ask","arguments":{}}
    ]}));
    feed.push(
        "question",
        json!({"id":"q","call_id":"ask","questions":[{"question":"Continue?","options":[]}]}),
    );
    let snap = feed.snap();
    assert_eq!(shape(&snap), "T0 U1 R1 N2 X2 Q1");
    assert_eq!(
        group(&snap, 2).intent.as_deref(),
        Some("Check the config and ask.")
    );
}

#[test]
fn failed_question_calls_without_cards_remain_visible_without_claiming_commentary() {
    for name in ["ask", "ask_async"] {
        let mut feed = Feed::new();
        feed.push(
            "message",
            json!({"role":"assistant","phase":"commentary","text":"Ask which target to check."}),
        );
        feed.call("q", name, json!({}));
        assert_eq!(shape(&feed.snap()), "T0 U1 A1");
        feed.push(
            "message",
            json!({"role":"tool","tool_call_id":"q","failed":true,"text":"missing questions"}),
        );
        feed.call("read", "read_file", json!({"path":"build.log"}));
        let snap = feed.snap();
        let row = snap.rows.get(3).expect("standalone failed question call");
        assert_eq!(row.depth, 1);
        assert!(matches!(row.body.as_ref(), RowBody::Tool(line)
            if line.name.as_ref() == name && line.state == ToolState::Failed));
        assert!(
            !snap
                .rows
                .iter()
                .any(|r| matches!(r.body.as_ref(), RowBody::Group(_)))
        );
    }
}

#[test]
fn a_late_question_card_regroups_the_same_work_as_replay() {
    let messages = [
        (
            "message",
            json!({"role":"assistant","phase":"commentary","text":"Check the config and ask.","tool_calls":[
                {"id":"read","name":"read_file","arguments":{"path":"config"}},
                {"id":"ask","name":"ask","arguments":{}}
            ]}),
        ),
        (
            "message",
            json!({"role":"tool","tool_call_id":"ask","failed":true,"text":"missing questions"}),
        ),
        (
            "question",
            json!({"id":"q","call_id":"ask","questions":[{"question":"Continue?","options":[]}]}),
        ),
        (
            "message",
            json!({"role":"assistant","phase":"final_answer","text":"The config is ready."}),
        ),
    ];
    let derive = |live| {
        let mut feed = Feed::new();
        if live {
            for (kind, payload) in &messages[..2] {
                feed.push(kind, payload.clone());
                let _ = feed.snap();
            }
            assert!(feed.snap().rows.iter().any(|row| matches!(&*row.body,
                RowBody::Tool(line) if line.name.as_ref() == "ask" && line.state == ToolState::Failed)));
        }
        let remaining = if live { &messages[2..] } else { &messages[..] };
        feed.folder.apply(
            remaining
                .iter()
                .enumerate()
                .map(|(i, (kind, payload))| event(feed.seq + 1 + i as u64, kind, payload.clone())),
        );
        feed.snap()
    };
    let replay = derive(false);
    assert_eq!(shape(&replay), "T0 U1 R1 N2 X2 Q1 A1");
    let live = derive(true);
    assert_eq!(rendered(&live), rendered(&replay));
}

#[test]
fn an_empty_response_consumes_an_unused_commentary_note() {
    let mut feed = Feed::new();
    feed.push(
        "message",
        json!({"role":"assistant","phase":"commentary","text":"This stays inline."}),
    );
    let _ = feed.snap();
    feed.push("message", json!({"role":"assistant"}));
    feed.call("read", "read_file", json!({"path":"build.log"}));
    assert_eq!(shape(&feed.snap()), "T0 U1 A1 X1");
}

#[test]
fn a_consumed_poll_keeps_outer_work_together_without_an_inner_disclosure() {
    let events = || {
        WORK_GROUP_PARITY
            .lines()
            .map(|line| Signal::Event(Box::new(serde_json::from_str(line).unwrap())))
    };
    let replay = |incremental| {
        let mut folder = Folder::new(Arc::from("work-group-parity"));
        let mut head_id = None;
        if incremental {
            for signal in events() {
                folder.apply([signal]);
                let prefix = folder.snapshot(Duration::ZERO);
                if let Some(head) = prefix
                    .rows
                    .iter()
                    .find(|row| matches!(&*row.body, RowBody::Group(group) if row.depth == 1 && group.intent.is_none()))
                {
                    assert_eq!(*head_id.get_or_insert(head.id), head.id);
                }
            }
        } else {
            folder.apply(events());
        }
        let snap = folder.snapshot(Duration::ZERO);
        let heads: Vec<_> = snap
            .rows
            .iter()
            .filter_map(|row| match &*row.body {
                RowBody::Group(head) => Some((row.depth, head)),
                _ => None,
            })
            .collect();
        assert_eq!(heads.len(), 4, "{}", shape(&snap));
        assert!(heads.iter().all(|(_, head)| !head.running));
        assert_eq!(
            heads
                .iter()
                .map(|(depth, head)| (*depth, head.calls))
                .collect::<Vec<_>>(),
            [(1, 4), (2, 1), (2, 1), (2, 1)]
        );
        assert_eq!(
            heads
                .iter()
                .map(|(_, head)| head.intent.as_deref())
                .collect::<Vec<_>>(),
            [
                None,
                Some("I’ll start the build."),
                Some("I’ll mark the check complete."),
                Some("I’ll inspect the build log.")
            ]
        );
        let tools: Vec<_> = snap
            .rows
            .iter()
            .filter_map(|row| match &*row.body {
                RowBody::Tool(tool) if row.depth >= 2 && row.depth <= 3 => Some(tool.name.as_ref()),
                _ => None,
            })
            .collect();
        assert_eq!(
            tools,
            ["shell", "read_file"],
            "the poll is merged into the process surface"
        );
        let notes: Vec<_> = snap
            .rows
            .iter()
            .filter_map(|row| match &*row.body {
                RowBody::Text(text) if text.role == Role::Note || text.role == Role::Answer => {
                    Some((text.text.as_ref(), row.depth))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            notes,
            [
                ("I’ll start the build.", 3),
                ("I’ll check the result.", 2),
                ("I’ll mark the check complete.", 3),
                ("I’ll inspect the build log.", 3),
                ("The build passed.", 1)
            ]
        );
        assert!(
            snap.rows
                .iter()
                .any(|row| row.depth == 3 && matches!(&*row.body, RowBody::Plan(_)))
        );
        rendered(&snap)
    };
    assert_eq!(replay(false), replay(true));
}

#[test]
fn commentary_gains_a_disclosure_when_a_merged_poll_fails() {
    let mut lines = WORK_GROUP_PARITY.lines();
    let prefix: Vec<_> = lines.by_ref().take(8).collect();
    let mut failure: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    failure["message"] = json!({
        "role":"tool", "tool_call_id":"poll", "failed":true, "text":"poll failed"
    });
    let failure = failure.to_string();
    let parse = |line: &str| Signal::Event(Box::new(serde_json::from_str(line).unwrap()));
    let mut live = Folder::new(Arc::from("failed-poll"));
    live.apply(prefix.iter().map(|line| parse(line)));
    let before = live.snapshot(Duration::ZERO);
    assert!(before.rows.iter().any(|row| row.depth == 2 && matches!(&*row.body,
        RowBody::Text(text) if text.role == Role::Note && text.text.as_ref() == "I’ll check the result.")));
    let outer = before
        .rows
        .iter()
        .find(|row| {
            row.depth == 1
                && matches!(&*row.body,
        RowBody::Group(head) if head.intent.is_none() && head.calls == 2)
        })
        .unwrap()
        .id;
    live.apply([parse(&failure)]);
    let after = live.snapshot(Duration::ZERO);
    assert!(after.rows.iter().any(|row| row.depth == 2 && matches!(&*row.body,
        RowBody::Group(head) if head.intent.as_deref() == Some("I’ll check the result.") && head.calls == 1 && head.failed == 1)));
    assert!(after.rows.iter().any(|row| row.id == outer
        && row.depth == 1
        && matches!(&*row.body,
        RowBody::Group(head) if head.intent.is_none() && head.calls == 2 && head.failed == 1)));
    let mut replay = Folder::new(Arc::from("failed-poll"));
    replay.apply(
        prefix
            .iter()
            .map(|line| parse(line))
            .chain([parse(&failure)]),
    );
    assert_eq!(rendered(&after), rendered(&replay.snapshot(Duration::ZERO)));
}

#[test]
fn rowless_plan_calls_do_not_publish_an_empty_disclosure() {
    let mut feed = Feed::new();
    feed.call("p1", "plan", json!({}));
    feed.call("p2", "plan", json!({}));
    // no row of the calls: the turn has shown nothing yet
    assert_eq!(shape(&feed.snap()), "T0 U1 K1");
    feed.push("message", json!({"role":"tool","tool_call_id":"p2","text":"ok","facts":{"plan":{"title":"Check","goal":"Check","steps":[{"text":"done","status":"done"}]}}}));
    let snap = feed.snap();
    assert_eq!(shape(&snap), "T0 U1 R1 L2");
    assert_eq!(group(&snap, 2).calls, 2);
}

/// One letter per row, as in the rows tests, plus its depth.
fn shape(snap: &SessionSnap) -> String {
    snap.rows
        .iter()
        .map(|row| {
            let letter = match &*row.body {
                RowBody::Setup(_) => 'G',
                RowBody::Turn(_) => 'T',
                RowBody::Text(b) => match b.role {
                    Role::User => 'U',
                    Role::Answer => 'A',
                    Role::Thinking => 'k',
                    Role::Note | Role::Said | Role::Voice => 'N',
                },
                RowBody::Thinking(_) => 'K',
                RowBody::Tool(_) => 'X',
                RowBody::Group(_) => 'R',
                RowBody::Output(_) => 'o',
                RowBody::Diff(_) => 'd',
                RowBody::Approval(_) => 'P',
                RowBody::Question(_) => 'Q',
                RowBody::AsyncQuestion(_) => 'q',
                RowBody::Plan(_) => 'L',
                RowBody::Tests(_) => 'e',
                RowBody::TestFile(_) => 'f',
                RowBody::TestCase(_) => 'c',
                RowBody::Child(_) => 'C',
                RowBody::Attachments(_) => 'F',
                RowBody::Originals(_) => 'g',
                RowBody::Note(_) => 'N',
                RowBody::TurnEnd(_) => 'E',
            };
            format!("{letter}{}", row.depth)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn group(snap: &SessionSnap, at: usize) -> &ev_live::row::GroupHead {
    match &*rows(snap)[at].body {
        RowBody::Group(head) => head,
        other => panic!("row {at} is {other:?}"),
    }
}

fn tool_call(name: &str, args: Value) -> ToolCall {
    ToolCall {
        id: "c".into(),
        name: name.into(),
        arguments: args,
    }
}

fn tool_result(failed: bool, interrupted: bool, skipped: bool) -> ToolResult {
    ToolResult {
        seq: 1,
        attachments: None,
        time: chrono::Utc::now().fixed_offset(),
        text: "ok".into(),
        failed,
        interrupted,
        skipped,
        facts: None,
        run: None,
    }
}

#[test]
fn every_tools_verbs_follow_the_outcome() {
    // (tool, arguments, running, done)
    let table: &[(&str, Value, &str, &str)] = &[
        ("read_file", json!({}), "Reading", "Read"),
        ("write_file", json!({}), "Writing", "Wrote"),
        ("edit_file", json!({}), "Editing", "Edited"),
        (
            "glob_files",
            json!({}),
            "Listing files matching",
            "Listed files matching",
        ),
        ("grep_files", json!({}), "Searching", "Searched"),
        ("codemode", json!({}), "Running program", "Ran program"),
        ("skill", json!({}), "Loading skill", "Loaded skill"),
        (
            "skill",
            json!({"resource": "a.md"}),
            "Reading skill resource",
            "Read skill resource",
        ),
        (
            "session_send",
            json!({}),
            "Sending a note to",
            "Sent a note to",
        ),
        (
            "session_self",
            json!({}),
            "Reading session identity",
            "Read session identity",
        ),
        (
            "session_list",
            json!({}),
            "Listing sessions",
            "Listed sessions",
        ),
        (
            "session_read",
            json!({}),
            "Reading session records",
            "Read session records",
        ),
        (
            "session_attention",
            json!({}),
            "Checking session attention",
            "Checked session attention",
        ),
        (
            "session_context",
            json!({}),
            "Reading session context",
            "Read session context",
        ),
        (
            "session_schedule",
            json!({"action": "create"}),
            "Scheduling",
            "Scheduled",
        ),
        (
            "session_schedule",
            json!({"action": "list"}),
            "Listing schedules",
            "Listed schedules",
        ),
        ("machines", json!({}), "Listing machines", "Listed machines"),
        ("report_bug", json!({}), "Reporting bug", "Reported bug"),
        (
            "report_bug",
            json!({"action": "status"}),
            "Checking bug report",
            "Checked bug report",
        ),
        ("plan", json!({}), "Updating plan", "Updated plan"),
        ("ask", json!({}), "Asking", "Asked"),
        ("mcp_search", json!({}), "Searching tools", "Searched tools"),
        ("mcp_select_tool", json!({}), "Selecting", "Selected"),
        ("mcp__srv__tool", json!({}), "Calling", "Called"),
        (
            "subagent",
            json!({"models": true, "action": "models"}),
            "Listing agent models",
            "Listed agent models",
        ),
        (
            "subagent",
            json!({"action": "stop"}),
            "Requesting stop for agent",
            "Requested stop for agent",
        ),
        (
            "subagent",
            json!({"task": "x"}),
            "Scheduling agent",
            "Scheduled agent",
        ),
        ("subagent", json!({}), "Waiting for", "Waited for"),
        (
            "get_goal",
            json!({}),
            "Checking the goal",
            "Checked the goal",
        ),
        (
            "update_goal",
            json!({"status": "complete", "reason": "done"}),
            "Finishing the goal",
            "Marked the goal done",
        ),
        (
            "update_goal",
            json!({"status": "blocked"}),
            "Stopping the goal",
            "Marked the goal blocked",
        ),
        (
            "present_plan",
            json!({}),
            "Presenting the plan",
            "Presented the plan",
        ),
        ("browser", json!({"action": "open"}), "Opening", "Opened"),
        (
            "browser",
            json!({"action": "scroll"}),
            "Requesting scroll",
            "Requested scroll",
        ),
        (
            "browser",
            json!({"action": "snapshot"}),
            "Inspecting page",
            "Inspected page",
        ),
        (
            "browser",
            json!({"action": "snapshot", "selector": "a"}),
            "Inspecting",
            "Inspected",
        ),
        (
            "browser",
            json!({"action": "screenshot"}),
            "Taking screenshot",
            "Took screenshot",
        ),
        (
            "computer",
            json!({"action": "click"}),
            "Requesting click",
            "Requested click",
        ),
        (
            "computer",
            json!({"action": "windows"}),
            "Listing windows",
            "Listed windows",
        ),
        (
            "computer",
            json!({"action": "nothing"}),
            "Using computer",
            "Used computer",
        ),
        (
            "custom_thing",
            json!({}),
            "Calling custom_thing",
            "Called custom_thing",
        ),
    ];
    for (name, args, running, done) in table {
        let call = tool_call(name, args.clone());
        assert_eq!(verb(&call, None), *running, "{name} {args}");
        assert_eq!(
            verb(&call, Some(&tool_result(false, false, false))),
            *done,
            "{name} {args}"
        );
        let attempt = verb(&call, Some(&tool_result(true, false, false)));
        assert!(
            attempt.starts_with("Attempted to ") || attempt.starts_with("Attempted to"),
            "{name}: {attempt}"
        );
        assert_eq!(
            attempt,
            verb(&call, Some(&tool_result(false, true, false))),
            "{name}"
        );
        let skipped = verb(&call, Some(&tool_result(false, false, true)));
        assert!(skipped.starts_with("Skipped "), "{name}: {skipped}");
    }
    // the examples of the product's page.
    let edit = tool_call("edit_file", json!({}));
    assert_eq!(
        verb(&edit, Some(&tool_result(true, false, false))),
        "Attempted to edit"
    );
    assert_eq!(
        verb(&edit, Some(&tool_result(false, false, true))),
        "Skipped editing"
    );
    // a shell call says what the evidence shows.
    let shell = tool_call("shell", json!({"command": "ls"}));
    assert_eq!(verb(&shell, None), "Starting");
    assert_eq!(
        verb(&shell, Some(&tool_result(false, false, false))),
        "Requested command"
    );
    assert_eq!(
        verb(&shell, Some(&tool_result(true, false, false))),
        "Attempted to start"
    );
    let mut ran = tool_result(false, false, false);
    ran.facts = Some(Box::new(
        serde_json::from_value(json!({"shell": {"id": "s", "exit_code": 1}})).expect("facts"),
    ));
    assert_eq!(verb(&shell, Some(&ran)), "Ran");
    ran.facts = Some(Box::new(
        serde_json::from_value(json!({"shell": {"id": "s", "background": true}})).expect("facts"),
    ));
    assert_eq!(verb(&shell, Some(&ran)), "Started");
    let poll = tool_call("shell", json!({"action": "poll", "id": "s"}));
    assert_eq!(verb(&poll, None), "Checking command");
    let write = tool_call("write_file", json!({}));
    let mut created = tool_result(false, false, false);
    created.facts = Some(Box::new(
        serde_json::from_value(json!({"edit": {"path": "a", "created": true}})).expect("facts"),
    ));
    assert_eq!(verb(&write, Some(&created)), "Created");
    let experiment = tool_call("experiment", json!({"command": "x"}));
    assert_eq!(verb(&experiment, None), "Running experiment:");
}

#[test]
fn github_rows_name_the_action_and_show_only_safe_subjects() {
    let mut feed = Feed::new();
    for (id, name, args) in [
        (
            "pr",
            "mcp__ev_github__get_pull_request",
            json!({"number":2430,"repository":"octo/project"}),
        ),
        (
            "body",
            "mcp__ev_github__get_body",
            json!({"number":2430,"section":"pull","body":"private"}),
        ),
        ("ci", "mcp__ev_github__get_checks", json!({"number":2430})),
        (
            "job",
            "mcp__ev_github__get_job_log",
            json!({"job_id":301,"query":"private"}),
        ),
        ("other", "mcp__another__get_checks", json!({"number":2430})),
        (
            "unknown",
            "mcp__ev_github__future_tool",
            json!({"number":2430}),
        ),
    ] {
        feed.call(id, name, args);
    }
    let snap = feed.snap();
    let lines: Vec<_> = snap
        .rows
        .iter()
        .filter_map(|row| match &*row.body {
            RowBody::Tool(line) => {
                Some((line.name.as_ref(), line.verb.as_ref(), line.hint.as_ref()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        lines,
        [
            ("mcp__ev_github__get_pull_request", "Reading PR", "#2430"),
            (
                "mcp__ev_github__get_body",
                "Reading PR description",
                "#2430"
            ),
            ("mcp__ev_github__get_checks", "Reading CI checks", "#2430"),
            (
                "mcp__ev_github__get_job_log",
                "Reading Actions log",
                "job #301"
            ),
            (
                "mcp__another__get_checks",
                "Calling",
                "get_checks on another"
            ),
            (
                "mcp__ev_github__future_tool",
                "Calling",
                "future_tool on ev_github"
            ),
        ]
    );
}

#[test]
fn github_writes_only_use_completion_language_with_an_applied_receipt() {
    let call = tool_call("mcp__ev_github__merge_pull_request", json!({"number":2430}));
    let mut result = tool_result(false, false, false);
    assert_eq!(verb(&call, None), "Merging PR");
    for text in [
        "ok",
        r#"{"phase":"unknown"}"#,
        r#"{"phase":"applied"}"#,
        r#"{"phase":"applied","operation_id":"0123456789abcdef0123456789abcdef","merged":false}"#,
    ] {
        result.text = text.into();
        assert_eq!(verb(&call, Some(&result)), "Requested PR merge");
    }
    for text in [
        r#"{"phase":"applied","receipt":{"merged":true}}"#,
        r#"{"phase":"applied","operation_id":"0123456789abcdef0123456789abcdef","merged":true}"#,
    ] {
        result.text = text.into();
        assert_eq!(verb(&call, Some(&result)), "Merged PR");
    }
    let comment = tool_call("mcp__ev_github__post_comment", json!({"number":7}));
    result.text =
        r#"{"phase":"applied","operation_id":"0123456789abcdef0123456789abcdef","number":7}"#
            .into();
    assert_eq!(verb(&comment, Some(&result)), "Posted comment");
    result.failed = true;
    assert_eq!(verb(&call, Some(&result)), "Attempted to merge PR");
}

#[test]
fn github_watch_interrupted_without_a_new_read() {
    let mut feed = Feed::new();
    feed.call(
        "watch",
        "mcp__ev_github__watch_pull_request",
        json!({"number":2430}),
    );
    feed.result(
        "watch",
        r#"{"version":"seen","changed":null,"interrupted":true}"#,
    );
    let snap = feed.snap();
    let line = snap
        .rows
        .iter()
        .find_map(|row| match &*row.body {
            RowBody::Tool(line) => Some(line),
            _ => None,
        })
        .expect("watch row");
    assert_eq!(&*line.verb, "Attempted to watch PR");
    assert_eq!(line.state, ToolState::Interrupted);
}

#[test]
fn github_idempotent_write_receipts_do_not_claim_a_transition() {
    let mut receipt = tool_result(false, false, false);
    let ready = tool_call("mcp__ev_github__mark_pull_ready", json!({"number":2430}));
    receipt.text = r#"{"phase":"applied","receipt":{"ready_outcome":"already_ready"}}"#.into();
    assert_eq!(verb(&ready, Some(&receipt)), "PR was already ready");
    receipt.text = r#"{"phase":"applied","receipt":{"ready_outcome":"marked_ready"}}"#.into();
    assert_eq!(verb(&ready, Some(&receipt)), "Marked PR ready");
    for text in [
        r#"{"phase":"applied","receipt":{"ready_outcome":"ready_on_github"}}"#,
        r#"{"phase":"applied","operation_id":"0123456789abcdef0123456789abcdef","draft":false,"state":"open"}"#,
    ] {
        receipt.text = text.into();
        assert_eq!(verb(&ready, Some(&receipt)), "Confirmed PR ready");
    }
    let thread = tool_call(
        "mcp__ev_github__set_thread_resolution",
        json!({"resolved":false}),
    );
    receipt.text = r#"{"phase":"applied","receipt":{"resolved":false}}"#.into();
    assert_eq!(verb(&thread, Some(&receipt)), "Confirmed thread open");
    receipt.text =
        r#"{"phase":"applied","operation_id":"0123456789abcdef0123456789abcdef","resolved":true}"#
            .into();
    assert_eq!(verb(&thread, Some(&receipt)), "Confirmed thread resolved");
}

#[test]
fn github_rejections_are_failed_rows_even_with_a_transport_success() {
    let mut feed = Feed::new();
    feed.call(
        "merge",
        "mcp__ev_github__merge_pull_request",
        json!({"number":7}),
    );
    feed.result("merge", r#"{"phase":"rejected","operation_id":"0123456789abcdef0123456789abcdef","error":{"message":"The PR was marked ready, but the merge was refused.\nRetry guidance."}}"#);
    let snap = feed.snap();
    let line = snap
        .rows
        .iter()
        .find_map(|row| match &*row.body {
            RowBody::Tool(line) => Some(line),
            _ => None,
        })
        .expect("merge row");
    assert_eq!(line.state, ToolState::Failed);
    assert_eq!(&*line.verb, "Attempted to merge PR");
    assert_eq!(
        line.reason.as_deref(),
        Some("The PR was marked ready, but the merge was refused.")
    );
}

#[test]
fn goal_and_plan_calls_say_what_they_did_not_their_json() {
    let mut feed = Feed::new();
    feed.call("c1", "get_goal", json!({}));
    feed.call(
        "c2",
        "update_goal",
        json!({"id": "g", "status": "complete", "reason": "the test passed"}),
    );
    feed.call("c3", "present_plan", json!({"path": "p.md"}));
    let snap = feed.snap();
    let hints: Vec<(String, String)> = rows(&snap)
        .into_iter()
        .filter_map(|r| match &*r.body {
            RowBody::Tool(t) => Some((t.verb.to_string(), t.hint.to_string())),
            _ => None,
        })
        .collect();
    let hints: Vec<_> = hints
        .iter()
        .map(|(v, h)| (v.as_str(), h.as_str()))
        .collect();
    assert_eq!(
        hints,
        [
            ("Checking the goal", ""),
            ("Finishing the goal", "the test passed"),
            ("Presenting the plan", ""),
        ]
    );
}

#[test]
fn agent_wait_hints_show_safe_bounded_explicit_targets() {
    let mut feed = Feed::new();
    let cases = [
        (
            "subagent",
            json!({"sessions": ["abcdef0123456789"]}),
            "agent abcdef012345",
        ),
        (
            "subagent",
            json!({"sessions": ["abcdef0123456789", "fedcba9876543210", "123456abcdef7890", "four", "five"]}),
            "agents abcdef012345, fedcba987654, 123456abcdef +2",
        ),
        (
            "subagent",
            json!({"action": "stop", "session": "ab\ncd\u{202e}ef0123456789"}),
            "agent ab cd ef0123",
        ),
        (
            "subagent",
            json!({"sessions": [null, "", "\n", "short"]}),
            "agent short",
        ),
        ("subagent", json!({"sessions": []}), "agent"),
        ("subagent", json!({}), "agent"),
        (
            "subagent",
            json!({"machine": "desk", "task": "Review the result"}),
            "desk · Review the result",
        ),
        (
            "session_schedule",
            json!({"action": "create", "instruction": "Check tomorrow"}),
            "Check tomorrow",
        ),
    ];
    for (i, (tool, args, _)) in cases.iter().enumerate() {
        feed.call(&i.to_string(), tool, args.clone());
    }
    let snap = feed.snap();
    let hints: Vec<_> = snap
        .rows
        .iter()
        .filter_map(|row| match &*row.body {
            RowBody::Tool(tool) => Some(tool.hint.as_ref()),
            _ => None,
        })
        .collect();
    assert_eq!(hints, cases.map(|(_, _, expected)| expected));
}

#[test]
fn a_tool_line_has_its_hint_state_reason_and_counts() {
    let mut feed = Feed::new();
    feed.call(
        "c1",
        "shell",
        json!({"command": "set -e\ncargo check\ncargo test"}),
    );
    feed.push(
        "message",
        json!({"role": "tool", "tool_call_id": "c1", "text": "boom\nmore", "failed": false,
            "facts": {"shell": {"id": "", "exit_code": 2, "output_lines": 2}}}),
    );
    feed.call("c2", "edit_file", json!({"path": "/work/src/a.rs"}));
    feed.push(
        "message",
        json!({"role": "tool", "tool_call_id": "c2", "text": "no such file", "failed": true}),
    );
    feed.call(
        "c3",
        "read_file",
        json!({"path": "/elsewhere/b.rs", "start_line": 7}),
    );
    feed.push(
        "message",
        json!({"role": "tool", "tool_call_id": "c3", "text": "x", "skipped": true}),
    );
    let snap = feed.snap();
    let tools: Vec<_> = rows(&snap)
        .into_iter()
        .filter_map(|r| match &*r.body {
            RowBody::Tool(t) => Some(t),
            _ => None,
        })
        .collect();
    // setup lines are not the preview; two statements joined by `; `.
    assert_eq!(&*tools[0].hint, "cargo check; cargo test");
    assert_eq!(
        (tools[0].state, tools[0].verb.as_ref()),
        (ToolState::Failed, "Ran")
    );
    assert_eq!(tools[0].reason.as_deref(), Some("exit 2"));
    assert_eq!(tools[0].output_lines, Some(2));
    assert_eq!(&*tools[1].hint, "./src/a.rs");
    assert_eq!(tools[1].state, ToolState::Failed);
    assert_eq!(tools[1].reason.as_deref(), Some("no such file"));
    assert_eq!(tools[1].verb, "Attempted to edit");
    assert_eq!(&*tools[2].hint, "/elsewhere/b.rs:7");
    assert_eq!(tools[2].state, ToolState::Skipped);
    assert_eq!(tools[2].reason.as_deref(), Some("skipped for new input"));
    assert_eq!(tools[2].verb, "Skipped reading");
}

#[test]
fn late_edit_results_update_their_call_and_failed_edits_have_no_counts() {
    let mut feed = Feed::new();
    feed.call("late", "edit_file", json!({"path": "/work/late.rs"}));
    feed.call("failed", "edit_file", json!({"path": "/work/failed.rs"}));
    for (id, failed, added) in [("failed", true, 4), ("late", false, 7)] {
        feed.push(
            "message",
            json!({"role": "tool", "tool_call_id": id, "text": "done", "failed": failed,
                "facts": {"edit": {"path": format!("/work/{id}.rs"), "added": added, "removed": 1}}}),
        );
    }
    let snap = feed.snap();
    let edits: Vec<_> = snap
        .rows
        .iter()
        .filter_map(|row| match &*row.body {
            RowBody::Tool(tool) => Some((tool.hint.as_ref(), tool.added, tool.removed)),
            _ => None,
        })
        .collect();
    assert_eq!(edits, [("./late.rs", 7, 1), ("./failed.rs", 0, 0)]);
}

#[test]
fn diff_lines_carry_old_and_new_numbers() {
    let mut feed = Feed::new();
    feed.call("c", "edit_file", json!({"path": "/work/a.rs"}));
    feed.push(
        "message",
        json!({"role": "tool", "tool_call_id": "c", "text": "ok", "facts": {
            "edit": {"path": "/work/a.rs", "added": 2, "removed": 1},
            "diff": {"path": "/work/a.rs", "more": 3, "hunks": [
                {"old_start": 10, "old_lines": 3, "new_start": 10, "new_lines": 4, "section": "fn f()",
                 "lines": [" keep", "-old", "+new one", "+new two", " tail"]},
                {"old_start": 50, "old_lines": 0, "new_start": 51, "new_lines": 1,
                 "lines": ["+late"]}]}}}),
    );
    let snap = feed.snap();
    assert_eq!(shape(&snap), "T0 U1 X1 d2", "the edit precedes its diff");
    let chunk = rows(&snap)
        .into_iter()
        .find_map(|r| match &*r.body {
            RowBody::Diff(d) => Some(d.clone()),
            _ => None,
        })
        .expect("a diff row");
    let lines: Vec<(DiffKind, u32, u32, String)> = chunk
        .lines
        .iter()
        .map(|l| (l.kind, l.old, l.new, chunk.line_text(l).to_owned()))
        .collect();
    assert_eq!(
        lines,
        [
            (DiffKind::Hunk, 0, 0, "@@ -10,3 +10,4 @@ fn f()".to_owned()),
            (DiffKind::Context, 10, 10, " keep".trim_start().to_owned()),
            (DiffKind::Removed, 11, 0, "old".to_owned()),
            (DiffKind::Added, 0, 11, "new one".to_owned()),
            (DiffKind::Added, 0, 12, "new two".to_owned()),
            (DiffKind::Context, 12, 13, "tail".to_owned()),
            (DiffKind::Hunk, 0, 0, "@@ -50,0 +51,1 @@".to_owned()),
            (DiffKind::Added, 0, 51, "late".to_owned()),
        ]
    );
    assert_eq!(chunk.omitted, 3);
    // a diff of a file in the session's directory starts open.
    let tool = rows(&snap)
        .into_iter()
        .find(|r| matches!(&*r.body, RowBody::Tool(_)))
        .expect("tool");
    assert_eq!(tool.fold, Fold::Open);
    let RowBody::Tool(line) = &*tool.body else {
        unreachable!()
    };
    assert_eq!((line.added, line.removed), (2, 1));
    assert_eq!(&*line.hint, "./a.rs:11", "the hint names the first change");
}

#[test]
fn a_diff_of_another_directory_starts_closed_and_long_diffs_are_chunks() {
    let mut feed = Feed::new();
    feed.call("c", "edit_file", json!({"path": "/elsewhere/a.rs"}));
    let lines: Vec<String> = (0..95).map(|n| format!("+line {n}")).collect();
    feed.push(
        "message",
        json!({"role": "tool", "tool_call_id": "c", "text": "ok", "facts": {
            "diff": {"path": "/elsewhere/a.rs", "hunks": [
                {"old_start": 0, "old_lines": 0, "new_start": 1, "new_lines": 95, "lines": lines}]}}}),
    );
    let snap = feed.snap();
    let tool = rows(&snap)
        .into_iter()
        .find(|r| matches!(&*r.body, RowBody::Tool(_)))
        .expect("tool");
    assert_eq!(tool.fold, Fold::Closed);
    let sizes: Vec<(usize, bool)> = rows(&snap)
        .into_iter()
        .filter_map(|r| match &*r.body {
            RowBody::Diff(d) => Some((d.lines.len(), d.more)),
            _ => None,
        })
        .collect();
    // 1 hunk line and 95 lines: 96 in chunks of 40.
    assert_eq!(sizes, [(40, false), (40, true), (16, true)]);
}

#[test]
fn output_is_chunked_and_capped() {
    let mut feed = Feed::new();
    let text: String = (1..=200).map(|n| format!("line {n}\n")).collect();
    feed.call("c", "read_file", json!({"path": "/work/a"}));
    feed.result("c", &text);
    let snap = feed.snap();
    let chunks: Vec<_> = rows(&snap)
        .into_iter()
        .filter_map(|r| match &*r.body {
            RowBody::Output(o) => Some(o.clone()),
            _ => None,
        })
        .collect();
    let got: Vec<(u32, u32, bool, bool)> = chunks
        .iter()
        .map(|c| (c.first_line, c.lines, c.preview, c.more))
        .collect();
    assert_eq!(
        got,
        [
            (1, 15, true, false),
            (16, 40, false, true),
            (56, 40, false, true),
            (96, 40, false, true),
            (136, 40, false, true),
            (176, 25, false, true)
        ]
    );
    assert!(chunks[1].text().starts_with("line 16\n") && chunks[5].text().ends_with("line 200"));
    // the chunks share one source.
    assert!(Arc::ptr_eq(&chunks[0].source, &chunks[3].source));

    // a result past 20,000 bytes states how many characters remain.
    let mut big: String = (1..=1000)
        .map(|n| format!("{n:07} aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n"))
        .collect();
    assert!(big.len() > 20_000);
    let cut = 19_999;
    big.insert(cut, '界');
    let mut feed = Feed::new();
    feed.call("c", "read_file", json!({"path": "/work/a"}));
    feed.result("c", &big);
    let snap = feed.snap();
    let outputs: Vec<_> = rows(&snap)
        .into_iter()
        .filter_map(|r| match &*r.body {
            RowBody::Output(o) => Some(o.clone()),
            _ => None,
        })
        .collect();
    let last = outputs.last().expect("rows");
    assert_eq!(last.kind, OutputKind::Truncated);
    let shown: usize = outputs
        .iter()
        .filter(|o| o.kind == OutputKind::Result)
        .map(|o| o.text().len())
        .sum();
    // every line but the last of the capped text is followed by a newline.
    // the newline between two chunks is in neither.
    let chunks = outputs
        .iter()
        .filter(|o| o.kind == OutputKind::Result)
        .count();
    assert_eq!(shown + chunks - 1, cut, "the cap stops before the scalar");
    assert_eq!(
        last.remaining as usize,
        big[cut..].trim_end().chars().count()
    );
    assert!(last.text().is_empty());
    assert_eq!(output_rows("a\nb"), 1);
    assert_eq!(output_rows(""), 0);
}

#[test]
fn groups_form_grow_and_end() {
    let mut feed = Feed::new();
    feed.shell("c1", "cargo check");
    let one = feed.snap();
    assert_eq!(shape(&one), "T0 U1 X1 o2");
    let first_id = rows(&one)[2].id;

    feed.call("c2", "shell", json!({"command": "cargo test"}));
    let two = feed.snap();
    // a running command is a process that has not reported: its surface
    // already shows the command.
    assert_eq!(shape(&two), "T0 U1 R1 X2 o3 X2 o3");
    let head = group(&two, 2);
    assert_eq!(
        (&*head.label, head.calls, head.running),
        ("Ran 2 commands", 2, true)
    );
    assert_eq!(
        head.preview.as_deref(),
        Some("cargo test"),
        "the running call's hint"
    );
    // the first call keeps its id as it moves under the group.
    let moved = rows(&two)[3];
    assert_eq!(moved.id, first_id);
    assert!(moved.rev > rows(&one)[2].rev);
    assert_eq!(rows(&two)[2].fold, Fold::Open, "open while an item runs");

    feed.result("c2", "ok");
    let done = feed.snap();
    let head = group(&done, 2);
    // the results carry no run: the server measured nothing, so no total
    assert!(!head.running && head.preview.is_none() && head.elapsed_ms.is_none());
    assert_eq!(rows(&done)[2].fold, Fold::Open, "the turn has not moved on");

    // a third call touches the head and its own rows only.
    feed.shell("c3", "cargo fmt");
    let three = feed.snap();
    assert_eq!(shape(&three), "T0 U1 R1 X2 o3 X2 o3 X2 o3");
    assert!(
        rows(&done)[3].same(rows(&three)[3]),
        "the first call is untouched"
    );
    assert!(rows(&done)[4].same(rows(&three)[4]));
    assert_eq!(group(&three, 2).label.as_ref(), "Ran 3 commands");

    // streaming text does not touch the group: the product has no rule
    // that holds a group open for it, and Compact folds groups of a
    // running turn too.
    feed.folder.apply(vec![event(
        0,
        "text",
        json!({"turn": "t1", "offset": 0, "delta": "Looking"}),
    )]);
    let streaming = feed.snap();
    assert!(rows(&three)[2].same(rows(&streaming)[2]));
    // an answer ends the run, and the turn ends. The group's folds do not
    // depend on either: the application picks the one for its Compact
    // setting, and the head is the row it was.
    feed.push("message", json!({"role": "assistant", "text": "Done."}));
    let ended = feed.snap();
    assert!(rows(&three)[2].same(rows(&ended)[2]));
    assert!(rows(&three)[3].same(rows(&ended)[3]));
    feed.push("turn.end", json!({"id": "t1", "status": "done"}));
    let done = feed.snap();
    assert!(rows(&three)[2].same(rows(&done)[2]));
    for (what, snap) in [("running", &two), ("settled", &three), ("done", &done)] {
        let at = rows(snap)
            .iter()
            .position(|r| matches!(&*r.body, RowBody::Group(_)))
            .unwrap();
        let head = group(snap, at);
        assert_eq!(rows(snap)[at].fold, Fold::Open, "{what}");
        assert_eq!(
            (head.compact_off, head.compact_on),
            (Fold::Open, Fold::Closed),
            "{what}"
        );
    }
}

#[test]
fn a_run_needs_two_items_and_an_answer_or_a_message_ends_it() {
    let mut feed = Feed::new();
    feed.shell("c1", "a");
    feed.push("message", json!({"role": "assistant", "text": "between"}));
    feed.shell("c2", "b");
    let snap = feed.snap();
    assert!(
        !snap
            .rows
            .iter()
            .any(|r| matches!(&*r.body, RowBody::Group(_))),
        "{}",
        shape(&snap)
    );
    feed.shell("c3", "c");
    feed.push(
        "message",
        json!({"role": "user", "text": "stop", "input": ""}),
    );
    feed.shell("c4", "d");
    feed.shell("c5", "e");
    let snap = feed.snap();
    let heads: Vec<&str> = rows(&snap)
        .into_iter()
        .filter_map(|r| match &*r.body {
            RowBody::Group(g) => Some(&*g.label),
            _ => None,
        })
        .collect();
    assert_eq!(heads, ["Ran 2 commands", "Ran 2 commands"]);
}

#[test]
fn outgoing_and_incoming_mail_join_work_but_approvals_end_a_run() {
    let mut feed = Feed::new();
    feed.shell("a1", "one");
    feed.shell("a2", "two");
    feed.call(
        "s1",
        "session_send",
        json!({"recipients": [{"session": "abcdef0123456789"}]}),
    );
    feed.result("s1", "sent");
    feed.shell("a3", "three");
    feed.shell("a4", "four");
    feed.call("a5", "shell", json!({"command": "five"}));
    feed.push(
        "approval",
        json!({"id": "ap", "call_id": "a5", "tool": "shell", "effect": "runs five"}),
    );
    feed.push("decision", json!({"approval": "ap", "approved": true}));
    feed.result("a5", "ok");
    feed.shell("a6", "six");
    feed.push(
        "mail",
        json!({"id":"m", "key":"k", "from":{"session":"sender"}, "to":{"session":"s"}, "text":"hello"}),
    );
    feed.shell("a7", "seven");
    feed.shell("a8", "eight");
    let snap = feed.snap();
    let labels: Vec<String> = rows(&snap)
        .into_iter()
        .filter_map(|r| match &*r.body {
            RowBody::Group(g) => Some(format!("{}@{}", g.label, r.depth)),
            _ => None,
        })
        .collect();
    // [a1 a2 send a3 a4 a5] | approval | [a6 incoming-mail a7 a8]
    assert_eq!(
        labels,
        ["Ran 5 commands, used a tool@1", "Ran 3 commands@1"],
        "{}",
        shape(&snap)
    );
    let approval = rows(&snap)
        .into_iter()
        .find_map(|r| match &*r.body {
            RowBody::Approval(a) => Some(a),
            _ => None,
        })
        .expect("approval");
    assert_eq!(approval.decision, Decision::Approved);
    let mail = snap
        .rows
        .iter()
        .find(|row| matches!(&*row.body, RowBody::Note(note) if note.kind == NoteKind::Mail))
        .expect("incoming mail");
    assert_eq!(mail.depth, 2);
}

#[test]
fn incoming_mail_stays_in_order_with_work_in_live_and_replay() {
    let derive = |incremental| {
        let mut feed = Feed::new();
        let mail = |id, sender, text| json!({"id": id, "key": id, "from": {"session": sender}, "to": {"session": "s"}, "text": text});
        let call = |id| json!({"role": "assistant", "tool_calls": [{"id": id, "name": "shell", "arguments": {"command": id}}]});
        let events: Vec<_> = [
            ("mail", mail("lead", "sender", "No work yet")),
            ("message", call("a")),
            ("mail", mail("first", "worker-one", "First reply")),
            (
                "message",
                json!({"role": "user", "mail": "first", "text": "First reply"}),
            ),
            ("message", call("b")),
            ("mail", mail("second", "worker-two", "Second reply")),
            ("message", call("c")),
            (
                "message",
                json!({"role": "assistant", "phase": "final_answer", "text": "Done."}),
            ),
            ("mail", mail("after", "sender", "After the answer")),
            ("message", call("d")),
            (
                "message",
                json!({"role": "user", "mail": "historical", "text": "History"}),
            ),
            ("message", call("e")),
            ("turn.end", json!({"id": "t1", "status": "done"})),
            ("mail", mail("between", "sender", "Between turns")),
            ("turn.start", json!({"id": "t2"})),
            ("mail", mail("next", "sender", "No work in this turn yet")),
            ("message", call("f")),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (kind, payload))| event(feed.seq + i as u64 + 1, kind, payload))
        .collect();
        if incremental {
            for signal in events {
                feed.folder.apply(vec![signal]);
                let _ = feed.snap();
            }
        } else {
            feed.folder.apply(events);
        }
        let snap = feed.snap();
        assert_eq!(
            shape(&snap),
            "T0 U1 N1 R1 X2 o3 N2 X2 o3 N2 X2 o3 A1 N1 X1 o2 N1 X1 o2 E1 N0 T0 N1 X1 o2"
        );
        assert_eq!(group(&snap, 3).calls, 3);
        for (at, sender, body) in [
            (6, "Mail from session worker-one", "First reply"),
            (
                9,
                "Mail from session worker-two (not delivered yet)",
                "Second reply",
            ),
        ] {
            let RowBody::Note(note) = &*rows(&snap)[at].body else {
                panic!("expected a mail note at {at}");
            };
            assert_eq!(note.kind, NoteKind::Mail);
            assert_eq!((&*note.text, &*note.detail), (sender, body));
        }
        rendered(&snap)
    };
    assert_eq!(derive(true), derive(false));
}

#[test]
fn a_plan_row_stands_for_the_first_plan_call_and_updates_in_place() {
    let mut feed = Feed::new();
    let plan = |step: &str| json!({"plan": {"title": "T", "goal": "G", "steps": [{"text": "a", "status": step}, {"text": "b", "status": "pending"}]}});
    feed.call("p1", "plan", json!({"title": "T"}));
    feed.push(
        "message",
        json!({"role": "tool", "tool_call_id": "p1", "text": "ok", "facts": plan("in_progress")}),
    );
    feed.shell("c1", "x");
    feed.shell("c2", "y");
    let first = feed.snap();
    feed.call("p2", "plan", json!({"title": "T"}));
    let before = feed.snap();
    assert_eq!(shape(&before), "T0 U1 R1 L2 X2 o3 X2 o3");
    let plan_row = rows(&before)[3];
    assert!(
        plan_row.same(rows(&first)[3]),
        "a call without a result leaves the plan alone"
    );
    assert_eq!(group(&before, 2).calls, group(&first, 2).calls + 1);
    assert_eq!(plan_row.fold, Fold::Open, "open while the turn runs");
    feed.push(
        "message",
        json!({"role": "tool", "tool_call_id": "p2", "text": "ok", "facts": plan("done")}),
    );
    let after = feed.snap();
    // the later call has no row; the plan row changed in place.
    assert_eq!(shape(&after), "T0 U1 R1 L2 X2 o3 X2 o3");
    assert_eq!(rows(&after)[3].id, plan_row.id);
    assert!(rows(&after)[3].rev > plan_row.rev);
    let RowBody::Plan(p) = &*rows(&after)[3].body else {
        panic!("plan")
    };
    assert_eq!((p.done, p.steps.len()), (1, 2));
    feed.push("turn.end", json!({"id": "t1", "status": "done"}));
    let ended = feed.snap();
    assert_eq!(
        rows(&ended)[3].fold,
        Fold::Open,
        "stays open when the turn ends"
    );
}

#[test]
fn thoughts_count_in_a_group_and_a_group_can_be_only_thoughts() {
    let mut feed = Feed::new();
    let think = |feed: &mut Feed, segment: &str, text: &str| {
        feed.push(
            "thinking",
            json!({"op": "delta", "turn": "t1", "segment": segment, "delta": text}),
        );
        feed.push(
            "thinking",
            json!({"op": "end", "turn": "t1", "segment": segment, "duration_ms": 2500,
                "truncated": false, "interrupted": false}),
        );
    };
    think(&mut feed, "s0", "first thought");
    think(&mut feed, "s1", "second thought");
    let snap = feed.snap();
    assert_eq!(group(&snap, 2).label.as_ref(), "2 thoughts");
    assert_eq!(rows(&snap)[2].fold, Fold::Open);
    let RowBody::Thinking(head) = &*rows(&snap)[3].body else {
        panic!("thinking")
    };
    assert_eq!(head.label.as_ref(), "Thought for 2s");
    assert_eq!(rows(&snap)[3].fold, Fold::Closed, "thinking starts closed");
    assert_eq!(rows(&snap)[4].depth, 3, "its text is rows beneath it");
    feed.shell("c1", "ls");
    let snap = feed.snap();
    let head = group(&snap, 2);
    assert_eq!(
        (&*head.label, head.thoughts, head.calls),
        ("Ran a command and thought", 2, 1),
        "the thinking is said too"
    );
    // a segment that still receives text is live.
    feed.push(
        "thinking",
        json!({"op": "delta", "turn": "t1", "segment": "s2", "delta": "still"}),
    );
    let snap = feed.snap();
    assert!(group(&snap, 2).running);
}

#[test]
fn a_missing_thinking_end_does_not_keep_a_finished_turns_group_running() {
    let mut feed = Feed::new();
    feed.shell("c1", "ls");
    feed.push(
        "thinking",
        json!({"op": "delta", "turn": "t1", "segment": "s0", "delta": "no end event"}),
    );
    assert!(group(&feed.snap(), 2).running, "thought is initially live");
    feed.push("turn.end", json!({"id": "t1", "status": "interrupted"}));
    let snap = feed.snap();
    let head = group(&snap, 2);
    assert_eq!(&*head.label, "Ran a command and thought");
    assert!(!head.running, "interrupted thought is not live: {head:?}");
}

#[test]
fn group_labels_name_mixed_calls() {
    let mut feed = Feed::new();
    for id in ["b1", "b2"] {
        feed.call(id, "browser", json!({"action": "snapshot"}));
        feed.result(id, "ok");
    }
    let snap = feed.snap();
    let head = group(&snap, 2);
    // one sentence, as the iOS app says a run of tools
    assert_eq!(head.label.as_ref(), "Used the browser 2 times");
    assert_eq!(head.tally.as_ref(), "");
    feed.call("r1", "read_file", json!({"path": "/work/a"}));
    feed.result("r1", "x");
    let snap = feed.snap();
    let head = group(&snap, 2);
    assert_eq!(head.label.as_ref(), "Used the browser 2 times, read a file");
    assert_eq!(head.tally.as_ref(), "");
}

/// A finished command, with the server's measure of its run unless `run`
/// is none.
fn timed(feed: &mut Feed, id: &str, run: Option<(&str, i64)>) {
    feed.call(id, "shell", json!({"command": id}));
    let mut result = json!({"role": "tool", "tool_call_id": id, "text": "ok",
        "facts": {"shell": {"id": "", "exit_code": 0}}});
    if let Some((start, ms)) = run {
        result["run"] = json!({"start": start, "duration_ms": ms});
    }
    feed.push("message", result);
}

#[test]
fn a_call_shows_a_duration_only_when_the_server_measured_its_run() {
    let mut feed = Feed::new();
    timed(&mut feed, "a", Some(("2026-11-01T12:00:10Z", 2000)));
    timed(&mut feed, "b", None);
    let snap = feed.snap();
    let lines: Vec<Option<u64>> = rows(&snap)
        .iter()
        .filter_map(|r| match &*r.body {
            RowBody::Tool(t) => Some(t.duration_ms),
            _ => None,
        })
        .collect();
    // the call without a run has timestamps (a call and its result) but
    // no duration: the old viewer shows none either
    assert_eq!(lines, [Some(2000), None]);
}

#[test]
fn a_group_has_a_total_only_when_every_call_has_a_measured_run() {
    let mut feed = Feed::new();
    timed(&mut feed, "a", Some(("2026-11-01T12:00:10Z", 2000)));
    timed(&mut feed, "b", Some(("2026-11-01T12:00:11Z", 4000)));
    let all = feed.snap();
    // from the first start to the last end, the runs overlapping
    assert_eq!(group(&all, 2).elapsed_ms, Some(5000));
    timed(&mut feed, "c", None);
    let one_short = feed.snap();
    assert_eq!(group(&one_short, 2).elapsed_ms, None);
}

#[test]
fn a_group_counts_failures_changes_and_elapsed_time() {
    let mut feed = Feed::new();
    feed.call("e1", "edit_file", json!({"path": "/work/a"}));
    feed.push(
        "message",
        json!({"role": "tool", "tool_call_id": "e1", "text": "ok",
            "facts": {"edit": {"path": "/work/a", "added": 5, "removed": 2}},
            "run": {"start": "2026-11-01T12:00:10Z", "duration_ms": 1500}}),
    );
    feed.call("c1", "shell", json!({"command": "false"}));
    feed.push(
        "message",
        json!({"role": "tool", "tool_call_id": "c1", "text": "bad",
            "facts": {"shell": {"id": "", "exit_code": 1}},
            "run": {"start": "2026-11-01T12:00:20Z", "duration_ms": 500}}),
    );
    let snap = feed.snap();
    let head = group(&snap, 2);
    assert_eq!((head.failed, head.added, head.removed), (1, 5, 2));
    assert_eq!(
        head.elapsed_ms,
        Some(10_500),
        "from the first start to the last end"
    );
    assert_eq!(head.label.as_ref(), "Made an edit, ran a command");
    assert_eq!(head.tally.as_ref(), "");
}

/// A feed whose answer text is streamed in frames of `sizes` and then
/// recorded.
fn streamed_then_recorded(text: &str, seed: u64) -> (SessionSnap, SessionSnap, Vec<SessionSnap>) {
    let mut feed = Feed::new();
    let mut state = seed | 1;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut at = 0;
    let mut snaps = Vec::new();
    while at < text.len() {
        let mut end = (at + 1 + (next() % 70) as usize).min(text.len());
        while !text.is_char_boundary(end) {
            end += 1;
        }
        feed.folder.apply(vec![event(
            0,
            "text",
            json!({"turn": "t1", "offset": at, "delta": &text[at..end]}),
        )]);
        at = end;
        if next() % 3 == 0 {
            snaps.push(feed.snap());
        }
    }
    let before = feed.snap();
    feed.push("message", json!({"role": "assistant", "text": text}));
    let after = feed.snap();
    (before, after, snaps)
}

fn direct(text: &str) -> SessionSnap {
    let mut feed = Feed::new();
    feed.push("message", json!({"role": "assistant", "text": text}));
    feed.snap()
}

fn dump_of(snap: &SessionSnap) -> String {
    let mut out = String::new();
    dump(&snap.rows, &mut out);
    out
}

fn answers() -> Vec<String> {
    let mut texts: Vec<String> = vec![
        "plain words only.".into(),
        "# Title\n\nA paragraph with **bold** and `code`.\n\n- one\n- two\n  - nested\n\n> quoted\n\n```rust\nfn main() {}\n```\n\n| a | b |\n|---|--:|\n| 1 | 2 |\n\nThe end.".into(),
        "1. first\n2. second\n\n   continued\n\n- [ ] task\n- [x] done".into(),
        format!("```\n{}```\n\nafter", (1..=95).map(|n| format!("l{n}\n")).collect::<String>()),
        "an unterminated ```fence\n\n```py\nx = 1".into(),
        "![img](http://x/y.png) and <b>html</b>\n\n---\n\nlast  \nbreak".into(),
        "unicode: héllo → wörld ✓\n\nnext".into(),
    ];
    // every assistant message of the fixtures.
    let dir = format!(
        "{}/../ev-protocol/tests/fixtures",
        env!("CARGO_MANIFEST_DIR")
    );
    for file in std::fs::read_dir(dir).expect("fixtures") {
        let path = file.expect("entry").path();
        if path.extension().is_none_or(|e| e != "jsonl") {
            continue;
        }
        for line in std::fs::read_to_string(&path).expect("read").lines() {
            let event: Event = serde_json::from_str(line).expect("event");
            if let Some(m) = &event.message
                && m.role == "assistant"
                && !m.text.is_empty()
            {
                texts.push(m.text.clone());
            }
        }
    }
    texts
}

#[test]
fn streaming_then_recording_equals_recording_directly() {
    for (n, text) in answers().iter().enumerate() {
        let want = direct(text);
        for seed in [1u64, 7, 99] {
            let (before, after, seen) = streamed_then_recorded(text, seed + n as u64);
            assert_eq!(dump_of(&after), dump_of(&want), "text {n} seed {seed}");
            let ids = |s: &SessionSnap| s.rows.iter().map(|r| r.id).collect::<Vec<_>>();
            assert_eq!(ids(&after), ids(&want), "text {n}: ids");
            // while it streams, the same ids as the recorded blocks, and only the
            // last row is live.
            let answer_ids: Vec<RowId> = ids(&want)[2..].to_vec();
            for snap in seen.iter().chain([&before]) {
                let live: Vec<RowId> = ids(snap)[2..].to_vec();
                assert!(live.len() <= answer_ids.len(), "text {n}");
                assert_eq!(live, answer_ids[..live.len()], "text {n}: stream ids");
                let flags: Vec<bool> = snap
                    .rows
                    .range(2..snap.rows.len())
                    .map(|r| matches!(&*r.body, RowBody::Text(b) if b.live))
                    .collect();
                assert!(
                    flags.iter().rev().skip(1).all(|f| !f),
                    "text {n}: only the last row is live\n{}",
                    dump_of(snap)
                );
            }
            // recording changes only the last rows: the others keep their
            // id, content and revision.
            let changed = after
                .rows
                .iter()
                .zip(before.rows.iter())
                .filter(|(a, b)| !a.same(b))
                .count();
            assert!(
                changed <= 2,
                "text {n} seed {seed}: recording changed {changed} rows"
            );
        }
    }
}

#[test]
fn a_delta_changes_only_the_last_rows() {
    let text = &answers()[1];
    let mut feed = Feed::new();
    let mut previous = feed.snap();
    let mut at = 0;
    while at < text.len() {
        let end = (at + 5).min(text.len());
        feed.folder.apply(vec![event(
            0,
            "text",
            json!({"turn": "t1", "offset": at, "delta": &text[at..end]}),
        )]);
        at = end;
        let next = feed.snap();
        let mut changed = 0;
        for (a, b) in previous.rows.iter().zip(next.rows.iter()) {
            changed += usize::from(!a.same(b));
        }
        changed += next.rows.len().abs_diff(previous.rows.len());
        assert!(
            changed <= 3,
            "a delta of 5 bytes changed {changed} rows at {at}"
        );
        previous = next;
    }
}

#[test]
fn a_link_definition_removes_its_tentative_stream_row() {
    let mut feed = Feed::new();
    // the line that waits for the model's first row leaves with that row
    let before = feed.snap();
    feed.push("text", json!({"turn":"t1","offset":0,"delta":"[ref]"}));
    assert_eq!(feed.snap().rows.len(), before.rows.len());

    feed.push("text", json!({"turn":"t1","offset":5,"delta":": /page\n"}));
    let after = feed.snap();
    assert_eq!(after.rows.len(), before.rows.len());
    let kept = before.rows.len() - 1;
    assert!(
        before
            .rows
            .iter()
            .zip(after.rows.iter())
            .take(kept)
            .all(|(a, b)| a.same(b))
    );
}

#[test]
fn a_turn_ends_with_its_time_tokens_error_or_missing_key() {
    let end = |payload: Value| {
        let mut feed = Feed::new();
        feed.push("turn.end", payload);
        let snap = feed.snap();
        let last = rows(&snap).pop().expect("a row");
        let RowBody::TurnEnd(end) = &*last.body else {
            panic!("a turn end")
        };
        let RowBody::Turn(head) = &*rows(&snap)[0].body else {
            panic!("a turn")
        };
        (
            end.state,
            end.label.to_string(),
            end.error.clone(),
            end.missing_key.clone(),
            end.input_tokens,
            head.state,
        )
    };
    let done = end(
        json!({"id": "t1", "status": "done", "usage": {"input_tokens": 1200, "output_tokens": 30}}),
    );
    assert_eq!(
        (done.0, done.4, done.5),
        (TurnState::Done, 1200, TurnState::Done)
    );
    assert!(done.1.starts_with("Worked for "), "{}", done.1);
    let failed = end(json!({"id": "t1", "status": "error", "error": "model refused"}));
    assert_eq!(failed.0, TurnState::Failed);
    assert_eq!(failed.2.as_deref(), Some("model refused"));
    let key = end(
        json!({"id": "t1", "status": "error", "error": "no key", "reason": "credentials", "connection": "conn-7"}),
    );
    assert!(key.1.starts_with("Worked for "), "{}", key.1);
    assert_eq!((key.2, key.3.as_deref()), (None, Some("conn-7")));
    let interrupted = end(json!({"id": "t1", "status": "interrupted"}));
    assert_eq!(interrupted.0, TurnState::Interrupted);
}

#[test]
fn an_approval_and_a_question_settle_in_place() {
    let mut feed = Feed::new();
    feed.call("c1", "shell", json!({"command": "rm -rf build"}));
    feed.push(
        "approval",
        json!({"id": "a1", "call_id": "c1", "tool": "shell", "effect": "removes build", "required": true}),
    );
    let pending = feed.snap();
    let approval = |snap: &SessionSnap| {
        rows(snap)
            .into_iter()
            .find_map(|r| match &*r.body {
                RowBody::Approval(a) => Some((r.id, r.rev, a.decision, a.reason.to_string())),
                _ => None,
            })
            .expect("an approval row")
    };
    let first = approval(&pending);
    assert_eq!(first.2, Decision::Pending);
    feed.push(
        "decision",
        json!({"approval": "a1", "approved": false, "reason": "too risky"}),
    );
    let settled = approval(&feed.snap());
    assert_eq!(
        (settled.0, settled.2, settled.3.as_str()),
        (first.0, Decision::Denied, "too risky")
    );
    assert!(settled.1 > first.1);

    feed.call("q1", "ask", json!({}));
    feed.push(
        "question",
        json!({"id": "qq", "call_id": "q1", "questions": [{"question": "Which?", "options": [{"title": "a"}, {"title": "b", "recommended": true}]}]}),
    );
    let snap = feed.snap();
    // the ask call shows as its question, not as a call.
    assert!(
        !rows(&snap)
            .iter()
            .any(|r| matches!(&*r.body, RowBody::Tool(t) if &*t.name == "ask"))
    );
    let question = rows(&snap)
        .into_iter()
        .find_map(|r| match &*r.body {
            RowBody::Question(q) => Some(q),
            _ => None,
        })
        .expect("a question row");
    assert_eq!(question.queries[0].options.len(), 2);
    assert!(question.queries[0].options[1].recommended);
    feed.push(
        "answer",
        json!({"question": "qq", "answers": [{"options": [1], "text": "go on"}]}),
    );
    let snap = feed.snap();
    let answered = rows(&snap)
        .into_iter()
        .find_map(|r| match &*r.body {
            RowBody::Question(q) => Some(q),
            _ => None,
        })
        .expect("a question row");
    assert_eq!(answered.queries[0].answer.as_ref(), "b, go on");
    assert!(answered.queries[0].options[1].chosen);
}

/// Every journal the tests know: the fixtures and a rich firehose.
fn journals() -> Vec<(String, Vec<Event>)> {
    let dir = format!(
        "{}/../ev-protocol/tests/fixtures",
        env!("CARGO_MANIFEST_DIR")
    );
    let mut out = Vec::new();
    for file in std::fs::read_dir(dir).expect("fixtures") {
        let path = file.expect("entry").path();
        if path.extension().is_none_or(|e| e != "jsonl") {
            continue;
        }
        let events = std::fs::read_to_string(&path)
            .expect("read")
            .lines()
            .map(|line| serde_json::from_str(line).expect("event"))
            .collect();
        out.push((
            path.file_name()
                .expect("name")
                .to_string_lossy()
                .into_owned(),
            events,
        ));
    }
    out.push(("firehose".into(), firehose_events(3_000)));
    out
}

fn firehose_events(count: usize) -> Vec<Event> {
    let firehose = Firehose::new(Params {
        seed: 4,
        sessions: 1,
        replay_events: count,
        rich: true,
        ..Params::default()
    });
    let key = firehose.key(0).expect("key").clone();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let cancel = tokio_util::sync::CancellationToken::new();
        let task = tokio::spawn(firehose.follow(key, 0, cancel.clone(), tx));
        let mut events = Vec::new();
        'replay: while let Some(batch) = rx.recv().await {
            for signal in batch.signals {
                if let Signal::Event(event) = signal {
                    if event.kind == "live" {
                        break 'replay;
                    }
                    if event.persisted() {
                        events.push(*event);
                    }
                }
            }
        }
        cancel.cancel();
        let _ = task.await;
        events
    })
}

fn snap_of(events: &[Event], chunk: usize) -> (SessionSnap, HashMap<RowId, u32>) {
    let mut folder = Folder::new(Arc::from("s"));
    let mut seen: HashMap<RowId, u32> = HashMap::new();
    let mut last = folder.snapshot(Duration::ZERO);
    for part in events.chunks(chunk) {
        folder.apply(
            part.iter()
                .map(|e| Signal::Event(Box::new(e.clone())))
                .collect::<Vec<_>>(),
        );
        last = folder.snapshot(Duration::ZERO);
        for row in &last.rows {
            let before = seen.insert(row.id, row.rev).unwrap_or(0);
            assert!(row.rev >= before, "a revision fell");
        }
    }
    (last, seen)
}

fn same_rows(a: &Tree<Row>, b: &Tree<Row>, name: &str) {
    assert_eq!(a.len(), b.len(), "{name}: row count");
    for (at, (x, y)) in a.iter().zip(b.iter()).enumerate() {
        assert_eq!(
            (x.id, x.depth, x.fold),
            (y.id, y.depth, y.fold),
            "{name}: row {at}"
        );
        assert_eq!(x.body, y.body, "{name}: row {at} body");
    }
}

#[test]
fn event_by_event_equals_one_batch_for_every_journal() {
    for (name, events) in journals() {
        let (whole, _) = snap_of(&events, usize::MAX);
        for chunk in [1, 2, 5, 17] {
            let (stepped, _) = snap_of(&events, chunk);
            same_rows(
                &whole.rows,
                &stepped.rows,
                &format!("{name} in chunks of {chunk}"),
            );
        }
        assert_eq!(ev_live::row::duplicate_id(&whole.rows), None, "{name}");
    }
}

#[test]
fn no_row_has_more_than_40_lines() {
    for (name, events) in journals() {
        let (snap, _) = snap_of(&events, usize::MAX);
        for row in &snap.rows {
            let lines = match &*row.body {
                RowBody::Text(b) if matches!(b.kind, BlockKind::Diagram { .. }) => 0,
                RowBody::Text(b) => b.text.lines().count().max(1),
                RowBody::Output(o) => o.text().lines().count(),
                RowBody::Diff(d) => d.lines.len(),
                _ => 0,
            };
            assert!(lines <= 40, "{name}: a row of {lines} lines");
            if let RowBody::Output(o) = &*row.body {
                assert!(o.lines <= if o.preview { 15 } else { 40 }, "{name}");
            }
        }
    }
}

#[test]
fn a_rich_firehose_exercises_every_row_it_promises() {
    let events = firehose_events(3_000);
    let (snap, _) = snap_of(&events, usize::MAX);
    let mut kinds = std::collections::HashSet::new();
    for row in &snap.rows {
        kinds.insert(match &*row.body {
            RowBody::Text(b) => format!("{:?}", std::mem::discriminant(&b.kind)),
            RowBody::Diff(_) => "diff".into(),
            RowBody::Group(_) => "group".into(),
            RowBody::Output(_) => "output".into(),
            RowBody::Tool(_) => "tool".into(),
            _ => String::new(),
        });
    }
    for kind in ["diff", "group", "output", "tool"] {
        assert!(kinds.contains(kind), "no {kind} rows");
    }
    let dumped = dump_of(&snap);
    for tag in [
        "code rust",
        "[ans h2]",
        "[ans th",
        "[ans li0",
        "Edited ./src/lib.rs",
        "Ran ",
    ] {
        assert!(dumped.contains(tag), "no {tag:?} in the dump");
    }
    assert!(!dumped.contains("[note Error]"));
}

#[test]
fn ids_are_stable_and_unique_across_every_journal() {
    for (name, events) in journals() {
        let (snap, seen) = snap_of(&events, 7);
        assert_eq!(ev_live::row::duplicate_id(&snap.rows), None, "{name}");
        assert!(!seen.is_empty(), "{name}");
    }
}

#[test]
fn a_plan_call_with_no_recorded_plan_is_no_row_and_ends_no_run() {
    let mut feed = Feed::new();
    feed.shell("c1", "x");
    feed.call("p1", "plan", json!({"title": "T"}));
    feed.push(
        "message",
        json!({"role": "tool", "tool_call_id": "p1", "text": "ok"}),
    );
    feed.shell("c2", "y");
    let snap = feed.snap();
    // the plan call counts in the group before it has a row.
    assert_eq!(shape(&snap), "T0 U1 R1 X2 o3 X2 o3", "{}", dump_of(&snap));
    assert_eq!(group(&snap, 2).calls, 3);

    // the recorded plan shows at the turn's first plan call, in place.
    let plan =
        json!({"plan": {"title": "T", "goal": "G", "steps": [{"text": "a", "status": "pending"}]}});
    feed.call("p2", "plan", json!({"title": "T"}));
    feed.push(
        "message",
        json!({"role": "tool", "tool_call_id": "p2", "text": "ok", "facts": plan}),
    );
    let snap = feed.snap();
    // the row sits where the first plan call was, inside the same run.
    assert_eq!(
        shape(&snap),
        "T0 U1 R1 X2 o3 L2 X2 o3",
        "{}",
        dump_of(&snap)
    );
    assert_eq!(rows(&snap)[5].fold, Fold::Open, "open while the turn runs");
    feed.push("turn.end", json!({"id": "t1", "status": "done"}));
    let ended = feed.snap();
    assert_eq!(rows(&ended)[5].id, rows(&snap)[5].id);
    assert_eq!(
        rows(&ended)[5].fold,
        Fold::Open,
        "stays open after the turn"
    );
}

#[test]
fn a_group_of_many_kinds_names_two_and_sums_the_rest_with_its_skips() {
    let mut feed = Feed::new();
    feed.shell("s1", "ls");
    feed.shell("s2", "pwd");
    for (id, name) in [
        ("r1", "read_file"),
        ("e1", "edit_file"),
        ("g1", "grep_files"),
    ] {
        feed.call(id, name, json!({"path": "/work/a"}));
        feed.push(
            "message",
            json!({"role": "tool", "tool_call_id": id, "text": "ok"}),
        );
    }
    feed.call("k1", "read_file", json!({"path": "/work/b"}));
    feed.push(
        "message",
        json!({"role": "tool", "tool_call_id": "k1", "text": "x", "skipped": true}),
    );
    let snap = feed.snap();
    let head = group(&snap, 2);
    // two kinds by name, then the read, the edit, the search and the
    // skipped call summed
    assert_eq!(
        head.label.as_ref(),
        "Made an edit, ran 2 commands, 3 other calls"
    );
    assert_eq!(head.tally.as_ref(), "", "no tests ran");
}

/// The `(text, lines)` of each file edit's row, in order.
fn edits(snap: &SessionSnap) -> Vec<(String, (u64, u64))> {
    snap.rows
        .iter()
        .filter_map(|row| match &*row.body {
            RowBody::Note(n) if n.kind == NoteKind::FileEdit => Some((n.text.to_string(), n.lines)),
            _ => None,
        })
        .collect()
}

#[test]
fn edits_of_one_file_in_a_row_read_as_one_row_that_counts_them() {
    let mut feed = Feed::new();
    feed.push("turn.end", json!({"id": "t1", "status": "done"}));
    let save = |feed: &mut Feed, client: &str, path: &str, added: u64| {
        feed.push(
            "file.edit",
            json!({"client": client, "edit": {"path": path, "added": added, "removed": 1,
                "before_hash": "a".repeat(16), "after_hash": "b".repeat(16)}}),
        );
    };
    let desk = "ev-desk-1-2";
    save(&mut feed, desk, "/work/p.md", 5);
    assert_eq!(edits(&feed.snap()), [("You edited ./p.md".into(), (5, 1))]);
    save(&mut feed, desk, "/work/p.md", 3);
    save(&mut feed, desk, "/work/p.md", 3);
    let snap = feed.snap();
    assert_eq!(
        edits(&snap),
        [("You edited ./p.md · 3 edits".into(), (11, 3))],
        "{}",
        dump_of(&snap)
    );
    // another file, or another client, starts a row of its own, even one
    // that reads the same
    save(&mut feed, desk, "/work/q.md", 1);
    save(&mut feed, "ev-desk-9-9", "/work/q.md", 1);
    save(&mut feed, "ev-cli-7", "/work/q.md", 2);
    save(&mut feed, "ev-cli-8", "/work/q.md", 2);
    save(&mut feed, desk, "/work/p.md", 1);
    assert_eq!(
        edits(&feed.snap()),
        [
            ("You edited ./p.md · 3 edits".into(), (11, 3)),
            ("You edited ./q.md".into(), (1, 1)),
            ("You edited ./q.md".into(), (1, 1)),
            ("Edited outside the session: ./q.md".into(), (2, 1)),
            ("Edited outside the session: ./q.md".into(), (2, 1)),
            ("You edited ./p.md".into(), (1, 1)),
        ]
    );
}

/// A session whose turn is followed by `n` saves of one file.
fn saves(n: usize) -> Vec<Signal> {
    let mut events = vec![
        event(1, "session", json!({"id": "s", "cwd": "/work"})),
        event(2, "turn.start", json!({"id": "t1"})),
        event(
            3,
            "message",
            json!({"role": "user", "text": "go", "input": ""}),
        ),
        event(4, "turn.end", json!({"id": "t1", "status": "done"})),
    ];
    for i in 0..n {
        events.push(event(
            5 + i as u64,
            "file.edit",
            json!({"client": "ev-desk-1-2", "edit": {"path": "/work/p.md", "added": 1, "removed": 0,
                "before_hash": "a".repeat(16), "after_hash": "b".repeat(16)}}),
        ));
    }
    events
}

fn rows_of(folder: &mut Folder) -> Vec<(RowId, String)> {
    folder
        .snapshot(Duration::ZERO)
        .rows
        .iter()
        .map(|r| (r.id, format!("{:?}", r.body)))
        .collect()
}

#[test]
fn a_run_of_edits_reads_the_same_appended_one_by_one_or_replayed_cold() {
    for n in [1, 2, 3, 50] {
        let events = saves(n);
        let mut cold = Folder::new(Arc::from("s"));
        cold.apply(events.clone());
        let mut warm = Folder::new(Arc::from("s"));
        for event in events {
            warm.apply(vec![event]);
            // a snapshot per append, as a live window takes them
            let _ = warm.snapshot(Duration::ZERO);
        }
        assert_eq!(rows_of(&mut warm), rows_of(&mut cold), "{n} saves");
        let last = edits(&cold.snapshot(Duration::ZERO));
        let want = if n == 1 {
            "You edited ./p.md".to_owned()
        } else {
            format!("You edited ./p.md · {n} edits")
        };
        assert_eq!(last, [(want, (n as u64, 0))]);
    }
}

/// Appending and replaying long runs of edits: each edit costs the same
/// whatever the run's length. A measurement, not a gate:
/// `cargo test --release -p ev-live --test live -- --ignored --nocapture edit_runs`
#[test]
#[ignore = "a measurement; run it in Release with --nocapture"]
#[allow(clippy::cast_precision_loss)] // counts far below 2^52
fn edit_runs_cost_the_same_per_edit_at_any_length() {
    use std::time::Instant;
    let sizes: Vec<usize> = std::env::var("SIZES").map_or(vec![1_000, 10_000, 50_000], |v| {
        v.split(',').filter_map(|n| n.parse().ok()).collect()
    });
    for n in sizes {
        let events = saves(n);
        let started = Instant::now();
        let mut cold = Folder::new(Arc::from("s"));
        cold.apply(events.clone());
        let _ = cold.snapshot(Duration::ZERO);
        let cold_us = started.elapsed().as_secs_f64() * 1e6;
        let mut warm = Folder::new(Arc::from("s"));
        let started = Instant::now();
        for event in events {
            warm.apply(vec![event]);
            let _ = warm.snapshot(Duration::ZERO);
        }
        let warm_us = started.elapsed().as_secs_f64() * 1e6;
        println!(
            "{n:>6} saves: cold {:>8.3} us/edit, appended {:>8.3} us/edit",
            cold_us / n as f64,
            warm_us / n as f64
        );
    }
}

/// A mix of runs: two saves of A, one of B, a save of B by another client,
/// a mode note between saves of A, then two more of A.
fn mixed() -> Vec<Signal> {
    let mut events = vec![
        event(1, "session", json!({"id": "s", "cwd": "/work"})),
        event(2, "turn.start", json!({"id": "t1"})),
        event(
            3,
            "message",
            json!({"role": "user", "text": "go", "input": ""}),
        ),
        event(4, "turn.end", json!({"id": "t1", "status": "done"})),
    ];
    let save = |seq: u64, client: &str, path: &str, added: u64| {
        event(
            seq,
            "file.edit",
            json!({"client": client, "edit": {"path": path, "added": added, "removed": 0,
                "before_hash": "a".repeat(16), "after_hash": "b".repeat(16)}}),
        )
    };
    events.push(save(5, "ev-desk-1-2", "/work/a.md", 1));
    events.push(save(6, "ev-desk-1-2", "/work/a.md", 2));
    events.push(save(7, "ev-desk-1-2", "/work/b.md", 4));
    events.push(save(8, "ev-desk-9-9", "/work/b.md", 8));
    events.push(save(9, "ev-desk-1-2", "/work/a.md", 16));
    events.push(event(10, "planning", json!({"enabled": true})));
    events.push(save(11, "ev-desk-1-2", "/work/a.md", 32));
    events.push(save(12, "ev-desk-1-2", "/work/a.md", 64));
    events
}

#[test]
fn edit_runs_read_the_same_however_the_events_are_batched() {
    let events = mixed();
    let mut cold = Folder::new(Arc::from("s"));
    cold.apply(events.clone());
    let want = rows_of(&mut cold);
    assert_eq!(
        edits(&cold.snapshot(Duration::ZERO)),
        [
            ("You edited ./a.md · 2 edits".to_owned(), (3, 0)),
            ("You edited ./b.md".to_owned(), (4, 0)),
            ("You edited ./b.md".to_owned(), (8, 0)),
            ("You edited ./a.md".to_owned(), (16, 0)),
            ("You edited ./a.md · 2 edits".to_owned(), (96, 0)),
        ]
    );
    // one by one, and split in two at every boundary
    let mut warm = Folder::new(Arc::from("s"));
    for event in events.clone() {
        warm.apply(vec![event]);
        let _ = warm.snapshot(Duration::ZERO);
    }
    assert_eq!(rows_of(&mut warm), want, "one event at a time");
    for cut in 1..events.len() {
        let mut split = Folder::new(Arc::from("s"));
        split.apply(events[..cut].to_vec());
        let _ = split.snapshot(Duration::ZERO);
        split.apply(events[cut..].to_vec());
        assert_eq!(rows_of(&mut split), want, "split at {cut}");
    }
}

#[test]
fn a_note_popped_and_an_edit_in_its_place_read_the_same_warm_or_cold() {
    let save = |seq: u64| {
        event(
            seq,
            "file.edit",
            json!({"client": "ev-desk-1-2", "edit": {"path": "/work/p.md", "added": 1, "removed": 0,
                "before_hash": "a".repeat(16), "after_hash": "b".repeat(16)}}),
        )
    };
    let events = vec![
        event(1, "session", json!({"id": "s", "cwd": "/work"})),
        save(2),
        event(3, "voice", json!({"action": "end", "by": "me"})),
        // a voice that starts again drops the end note; the next save, which
        // continues the first save's run, takes its place in the same batch
        event(4, "voice", json!({"action": "start", "by": "me"})),
        save(5),
    ];
    let mut cold = Folder::new(Arc::from("s"));
    cold.apply(events.clone());
    let mut warm = Folder::new(Arc::from("s"));
    warm.apply(events[..3].to_vec());
    let _ = warm.snapshot(Duration::ZERO);
    warm.apply(events[3..].to_vec());
    assert_eq!(rows_of(&mut warm), rows_of(&mut cold));
}

#[test]
fn commentary_head_reuses_immutable_intent_across_tool_results() {
    let mut feed = Feed::new();
    feed.push("message",json!({"role":"assistant","phase":"commentary","text":"Check the **first** file, then the `second`.","tool_calls":[
        {"id":"a","name":"read_file","arguments":{"path":"a"}},
        {"id":"b","name":"read_file","arguments":{"path":"b"}}
    ]}));
    let before = feed.snap();
    let intent = |snap: &SessionSnap| {
        snap.rows
            .iter()
            .find_map(|row| match &*row.body {
                RowBody::Group(head) => head.intent.clone(),
                _ => None,
            })
            .expect("inner commentary intent")
    };
    let old = intent(&before);
    let old_head = before
        .rows
        .iter()
        .find(|row| matches!(&*row.body, RowBody::Group(head) if head.intent.is_some()))
        .expect("commentary head");
    feed.result("a", "first result");
    feed.result("b", "second result");
    let after = feed.snap();
    let new = intent(&after);
    assert_eq!(&*old, "Check the first file, then the second.");
    assert_eq!(old, new);
    let new_head = after
        .rows
        .iter()
        .find(|row| row.id == old_head.id)
        .expect("same commentary head");
    assert_ne!(
        old_head.rev, new_head.rev,
        "the activity header must refresh"
    );
    assert_ne!(old_head.body, new_head.body);
    assert!(
        Arc::ptr_eq(&old, &new),
        "the immutable note's normalized preview should be reused"
    );
}
