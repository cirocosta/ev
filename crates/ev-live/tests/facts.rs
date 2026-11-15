//! The slow facts a details panel reads, on the snapshot: what each is
//! folded from, that snapshots share them while nothing persisted
//! arrived, and the state line over them.

use std::sync::Arc;
use std::time::Duration;

use ev_live::{Folder, SessionSnap, Signal, status::Tone};
use serde_json::{Value, json};

fn event(seq: u64, kind: &str, payload: &Value) -> Signal {
    let time = format!("2026-10-18T22:{:02}:{:02}+02:00", seq / 60, seq % 60);
    let mut value = json!({"seq": seq, "time": time, "type": kind});
    value[kind.replace('.', "_")] = payload.clone();
    Signal::Event(Box::new(serde_json::from_value(value).expect("event")))
}

/// A live frame: no sequence number.
fn frame(kind: &str, payload: &Value) -> Signal {
    let mut value = json!({"time": "2026-10-18T22:09:00+02:00", "type": kind});
    value[kind] = payload.clone();
    Signal::Event(Box::new(serde_json::from_value(value).expect("frame")))
}

fn snap(folder: &mut Folder) -> SessionSnap {
    folder.snapshot(Duration::ZERO)
}

fn start() -> Vec<Signal> {
    vec![event(
        1,
        "session",
        &json!({
            "id": "0123456789abcdef0123",
            "cwd": "/w",
            "settings": {
                "provider": "claude", "model": "m", "effort": "high", "permissions": "ask"
            },
            "pod": {"provider": "docker", "name": "n", "workspace": "/pod/w"},
            "instruction_sources": [
                {"path": "/w/AGENTS.md", "text": "a"}, {"path": "/w/B.md", "text": "b"}
            ],
            "skills": [{"name": "s1", "description": "d", "path": "/w/s1"}],
        }),
    )]
}

#[test]
fn a_session_event_gives_provider_permissions_pod_skills_and_sources() {
    let mut folder = Folder::new("0123456789abcdef0123".into());
    folder.apply(start());
    let snap = snap(&mut folder);
    let facts = &*snap.facts;
    assert_eq!(&*facts.provider, "claude");
    assert_eq!(&*facts.permissions, "ask");
    assert_eq!(&*snap.model, "m");
    assert_eq!(&*snap.effort, "high");
    assert_eq!(facts.pod_workspace.as_deref(), Some("/pod/w"));
    assert_eq!(&*facts.cwd, "/w", "the directory the log records");
    assert_eq!(facts.instruction_sources, 2);
    assert_eq!(&*facts.skills.root, "/w");
    assert_eq!(facts.skills.skills.len(), 1);
    assert_eq!(
        facts.created.map(|t| t.to_rfc3339()).as_deref(),
        Some("2026-10-18T22:00:01+02:00")
    );
    assert!(!facts.can_stop);
    assert_eq!(
        snap.display_title(),
        "0123456789ab",
        "the id when nothing names it"
    );
}

#[test]
fn meta_and_goal_events_say_what_a_person_set() {
    let mut folder = Folder::new("s".into());
    folder.apply(start());
    folder.apply([
        event(2, "meta", &json!({"title": "Mine", "client": "c"})),
        event(
            3,
            "goal",
            &json!({"id": "g1", "action": "set", "objective": "ship it", "budget": 5}),
        ),
    ]);
    let snap = snap(&mut folder);
    assert!(snap.facts.title_edited && !snap.facts.description_edited);
    assert_eq!(snap.display_title(), "Mine");
    assert!(snap.description().is_none());
    let goal = snap.facts.goal.as_ref().expect("goal");
    assert_eq!(
        (goal.objective.as_str(), goal.status.as_str()),
        ("ship it", "working")
    );
    folder.apply([
        event(4, "meta", &json!({"description": "What for"})),
        event(
            5,
            "goal",
            &json!({"id": "g1", "action": "pause", "reason": "r"}),
        ),
    ]);
    let next = folder.snapshot(Duration::ZERO);
    let described = next.description().expect("description");
    assert_eq!((described.text, described.edited), ("What for", true));
    assert_eq!(
        next.facts.goal.as_ref().map(|g| g.status.as_str()),
        Some("paused")
    );
    // a reset to automatic.
    folder.apply([event(6, "meta", &json!({"title": ""}))]);
    assert!(!folder.snapshot(Duration::ZERO).facts.title_edited);
}

#[test]
fn snapshots_share_the_facts_until_a_persisted_event_arrives() {
    let mut folder = Folder::new("s".into());
    folder.apply(start());
    folder.apply([event(
        2,
        "goal",
        &json!({"id": "g1", "action": "set", "objective": "o"}),
    )]);
    let first = snap(&mut folder);
    // a live status frame changes the activity, not the facts.
    folder.apply([frame("status", &json!({"activity": "responding"}))]);
    let second = snap(&mut folder);
    assert_eq!(&*second.activity, "responding");
    assert!(Arc::ptr_eq(&first.facts, &second.facts));
    // an event that changes one fact keeps the others' storage.
    folder.apply([event(3, "meta", &json!({"title": "T"}))]);
    let third = snap(&mut folder);
    assert!(!Arc::ptr_eq(&second.facts, &third.facts));
    assert!(Arc::ptr_eq(
        second.facts.goal.as_ref().unwrap(),
        third.facts.goal.as_ref().unwrap()
    ));
    assert!(Arc::ptr_eq(&second.facts.skills, &third.facts.skills));
    assert!(Arc::ptr_eq(&second.facts.provider, &third.facts.provider));
}

#[test]
fn a_running_turn_and_a_waiting_approval_feed_the_state_line() {
    let mut folder = Folder::new("s".into());
    folder.apply(start());
    folder.apply([
        event(
            2,
            "input",
            &json!({"id": "i1", "text": "go", "mode": "queue"}),
        ),
        event(3, "turn.start", &json!({"id": "t1"})),
        event(
            4,
            "message",
            &json!({"role": "user", "text": "go", "input": "i1"}),
        ),
        event(
            5,
            "message",
            &json!({"role": "assistant", "tool_calls": [{
                "id": "c1", "name": "shell",
                "arguments": {"action": "run", "command": "make test"}
            }]}),
        ),
        event(
            6,
            "approval",
            &json!({"id": "a1", "call_id": "c1", "tool": "shell"}),
        ),
        Signal::Connected,
        frame("live", &json!({"status": {}, "controller": ""})),
    ]);
    let snap = snap(&mut folder);
    assert!(snap.facts.can_stop);
    assert_eq!(&*snap.facts.waiting, "make test");
    let now = chrono::DateTime::parse_from_rfc3339("2026-10-18T22:10:00+02:00").unwrap();
    let line = snap.state_line(now);
    assert_eq!(
        (line.tone, line.word, line.detail.as_str()),
        (Tone::Waiting, "Waiting for your approval", "make test")
    );
    folder.apply([event(
        7,
        "decision",
        &json!({"approval": "a1", "approved": true}),
    )]);
    let line = folder.snapshot(Duration::ZERO).state_line(now);
    assert_eq!((line.tone, line.word), (Tone::Running, "Running"));
    assert_eq!(
        line.detail, "working, 9m",
        "started at 22:00:03, no activity yet"
    );
    folder.apply([event(8, "turn.end", &json!({"id": "t1", "status": "done"}))]);
    let line = folder.snapshot(Duration::ZERO).state_line(now);
    assert_eq!(
        (line.tone, line.word, line.detail.as_str()),
        (Tone::Idle, "Idle", "since 22:00")
    );
}

#[test]
fn a_connection_that_is_not_live_says_so() {
    let mut folder = Folder::new("s".into());
    let now = chrono::DateTime::parse_from_rfc3339("2026-10-18T22:10:00+02:00").unwrap();
    let line = snap(&mut folder).state_line(now);
    assert_eq!((line.tone, line.word), (Tone::Idle, "Connecting"));
    folder.apply([Signal::Lost("no route".into())]);
    let line = snap(&mut folder).state_line(now);
    assert_eq!(
        (line.tone, line.word, line.detail.as_str()),
        (Tone::Blocked, "Reconnecting", "no route")
    );
}

#[test]
fn the_memory_a_session_met_is_shared_until_it_changes() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../ev-protocol/tests/fixtures/remember.jsonl"
    );
    let events: Vec<Signal> = std::fs::read_to_string(path)
        .expect("fixture")
        .lines()
        .map(|line| Signal::Event(Box::new(serde_json::from_str(line).expect("event"))))
        .collect();
    let mut folder = Folder::new("s".into());
    let (head, tail) = events.split_at(events.len() / 2);
    folder.apply(head.iter().cloned());
    let early = snap(&mut folder);
    folder.apply(tail.iter().cloned());
    let late = snap(&mut folder);
    assert!(late.facts.memory.len() >= early.facts.memory.len());
    assert!(
        !late.facts.memory.is_empty(),
        "the fixture remembers a fact"
    );
    let again = snap(&mut folder);
    assert!(Arc::ptr_eq(&late.facts.memory, &again.facts.memory));
}

#[test]
fn an_observation_gives_the_label_and_the_companions_usage() {
    let mut folder = Folder::new("s".into());
    folder.apply(start());
    folder.apply([
        event(
            2,
            "input",
            &json!({"id": "i1", "text": "go", "mode": "queue"}),
        ),
        event(
            3,
            "observation",
            &json!({
                "companion": ev_protocol::companion_id("0123456789abcdef0123"),
                "exchange": "x1", "base": 0, "through": 2,
                "label": {
                    "title": "Auto title", "description": "About", "summary": "Sum",
                    "state": "blocked", "next": "Need details"
                },
                "milestones": [],
                "call": {"model": "m", "usage": {"input_tokens": 10, "output_tokens": 2}}
            }),
        ),
    ]);
    let snap = snap(&mut folder);
    let label = snap.facts.label.as_ref().expect("label");
    assert_eq!((label.title.as_str(), label.through), ("Auto title", 2));
    assert_eq!(
        snap.facts.source_seq, 2,
        "the observation itself is not a source"
    );
    assert_eq!(
        snap.facts.companion_usage.as_ref().map(|u| u.calls),
        Some(1)
    );
    assert_eq!(snap.display_title(), "Auto title");
    let described = snap.description().expect("description");
    assert_eq!((described.text, described.edited), ("About", false));
}

#[test]
fn a_tool_is_named_as_people_read_it() {
    use ev_live::row::tool_label;
    assert_eq!(tool_label("shell"), "shell");
    assert_eq!(tool_label("mcp_search"), "MCP search");
    assert_eq!(tool_label("mcp_select_tool"), "MCP selection");
    assert_eq!(
        tool_label("mcp__github__create_issue"),
        "create_issue on github"
    );
}
