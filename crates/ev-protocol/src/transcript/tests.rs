use std::cell::Cell;

use serde_json::{Value, json};

use super::*;

thread_local! {
    /// How many times a delegation was shown on a call.
    pub(super) static VISITS: Cell<usize> = const { Cell::new(0) };
}

#[test]
fn source_labels_trim_only_their_trailing_separators() {
    let inputs = [
        crate::VolumeInput {
            name: "code".into(),
            repository: "/repo#".into(),
            ..Default::default()
        },
        crate::VolumeInput {
            name: "notes".into(),
            volume: "v".into(),
            path: "docs/案//".into(),
            ..Default::default()
        },
    ];
    assert_eq!(
        describe_sources(&inputs),
        "code=git:/repo, notes=volume:v/docs/案"
    );
}

#[test]
fn source_versions_omit_missing_revisions_and_keep_input_order() {
    let inputs = [
        crate::VolumeInput {
            name: "code".into(),
            commit: "abc".into(),
            ..Default::default()
        },
        crate::VolumeInput::default(),
        crate::VolumeInput {
            name: "issue".into(),
            github_issue: "example#1".into(),
            volume: "v".into(),
            ..Default::default()
        },
    ];
    assert_eq!(source_versions(&inputs), "code@abc, issue@v");
}

/// Overlays the delegations on every tool call, as before.
fn walk_all(entries: &mut [Entry], delegations: &[crate::DelegationState], time: Time) {
    for entry in entries {
        let Entry::Turn(turn) = entry else { continue };
        for item in &mut turn.items {
            if let Item::Tool(tool) = item {
                overlay(delegations, tool, time);
            }
        }
    }
}

/// What delegations did to one tool call before the transcript kept
/// where the subagent calls are.
fn overlay(delegations: &[crate::DelegationState], tool: &mut ToolCallItem, time: Time) {
    let Some(d) = delegations.iter().find(|d| d.call == tool.call.id) else {
        if tool.child.as_ref().is_some_and(|child| {
            delegations
                .iter()
                .any(|d| d.child.starts_with(&child.session))
        }) {
            tool.child = None;
        }
        return;
    };
    tool.child = Some(Child {
        session: d.child.clone(),
        machine: d.machine.clone(),
    });
    tool.result = Some(ToolResult {
        seq: 0,
        time,
        text: d.call_text(),
        failed: d.status == crate::TURN_FAILED,
        interrupted: d.status == crate::TURN_INTERRUPTED,
        skipped: false,
        facts: None,
        run: None,
        attachments: None,
    });
}

fn event(seq: usize, kind: &str, payload: Value) -> Event {
    let mut e = json!({"seq": seq, "time": format!("2026-10-18T10:{:02}:{:02}Z", seq / 60, seq % 60), "type": kind});
    e[kind.replace('.', "_")] = payload;
    serde_json::from_value(e).unwrap()
}

#[test]
fn whitespace_assistant_has_no_row_source_or_response_pointer() {
    let mut transcript = Transcript::default();
    for (seq, (kind, payload)) in [
        ("session", json!({"id":"session"})),
        ("turn.start", json!({"id":"turn"})),
        ("message", json!({"role":"assistant","text":" \n\t"})),
    ]
    .into_iter()
    .enumerate()
    {
        transcript.push(&event(seq + 1, kind, payload));
    }
    let Entry::Turn(turn) = transcript.entries.last().unwrap() else {
        panic!()
    };
    assert_eq!(turn.items, [] as [Item; 0]);
    assert_eq!(turn.calls[0].item, None);
    assert_eq!(transcript.source(3), None);
}

#[test]
fn whitespace_assistant_keeps_tool_source_and_meaningful_text_unchanged() {
    let events = [
        event(1, "session", json!({"id":"s"})),
        event(2, "turn.start", json!({"id":"t"})),
        event(
            3,
            "message",
            json!({"role":"assistant","text":" \n","tool_calls":[{"id":"c","name":"read_file","arguments":{}}]}),
        ),
        event(
            4,
            "message",
            json!({"role":"tool","tool_call_id":"c","text":"result"}),
        ),
        event(
            5,
            "message",
            json!({"role":"assistant","text":" \nmeaningful \t"}),
        ),
    ];
    let t = Transcript::from_events(&events);
    let turn = t.turns().next().unwrap();
    assert_eq!(turn.items.len(), 2);
    assert!(
        matches!(&turn.items[0],Item::Tool(tool) if tool.result.as_ref().unwrap().text == "result")
    );
    assert!(matches!(&turn.items[1],Item::Assistant { text, .. } if text == " \nmeaningful \t"));
    assert_eq!(turn.calls[0].item, Some(0));
    assert_eq!(turn.calls[1].item, Some(1));
    assert_eq!(t.source(3), Some((0, 0)));
    assert_eq!(t.source(4), Some((0, 0)));
}

#[test]
fn parallel_results_retain_completion_sequence_with_equal_timestamps() {
    for nested in [false, true] {
        let mut transcript = Transcript::default();
        let time = Time::default();
        let mut values = vec![
            ("session", json!({"id":"session"})),
            ("turn.start", json!({"id":"turn"})),
        ];
        if nested {
            values.push(("message", json!({"role":"assistant","tool_calls":[{"id":"outer","name":"codemode","arguments":{}}]})));
            for (recipe, id) in [(0, "a"), (1, "b")] {
                values.push(("codemode.call", json!({"parent":"outer","call":{"id":id,"name":"read_file","arguments":{"path":"file"}},
                    "deferred":{"recipe":recipe,"stage":0,"demanded_at":time}})));
            }
        } else {
            values.push((
                "message",
                json!({"role":"assistant","tool_calls":[
                    {"id":"a","name":"read_file","arguments":{"path":"file"}},
                    {"id":"b","name":"read_file","arguments":{"path":"file"}}
                ]}),
            ));
        }
        for (id, start) in [("b", 2), ("a", 8)] {
            let facts = json!({"read":{"path":"file","start":start,"end":start+1}});
            values.push(if nested {
                (
                    "codemode.result",
                    json!({"parent":"outer","call":id,"text":id,"facts":facts}),
                )
            } else {
                (
                    "message",
                    json!({"role":"tool","tool_call_id":id,"facts":facts}),
                )
            });
        }
        let total = values.len() as u64;
        for (index, (kind, payload)) in values.into_iter().enumerate() {
            let mut e = event(index + 1, kind, payload);
            e.time = time;
            transcript.push(&e);
        }
        let Entry::Turn(turn) = transcript.entries.last().unwrap() else {
            panic!("expected turn");
        };
        let results: Vec<_> = turn
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Tool(tool) if tool.call.name == "read_file" => {
                    Some((tool.call.id.as_str(), tool.result.as_ref().unwrap()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].0, "a");
        assert_eq!(results[0].1.seq, total);
        assert_eq!(results[1].0, "b");
        assert_eq!(results[1].1.seq, total - 1);
        if nested {
            assert_eq!(results[0].1.text, "a");
            assert_eq!(results[1].1.text, "b");
            assert_eq!(
                transcript.parent(transcript.entries.len() - 1, 1),
                Some("outer")
            );
            assert_eq!(
                transcript.parent(transcript.entries.len() - 1, 2),
                Some("outer")
            );
        }
        assert_eq!(results[0].1.time, results[1].1.time);
        assert_eq!(
            results[0]
                .1
                .facts
                .as_ref()
                .unwrap()
                .read
                .as_ref()
                .unwrap()
                .start,
            8
        );
    }
}

#[test]
fn diagram_repair_feedback_counts_once_for_compaction() {
    use sha2::{Digest, Sha256};
    let target = format!("{:x}", Sha256::digest(b"broken diagram"));
    let repair = json!({"turn":"t", "target":target, "block":1,
        "language":"svg", "attempt":1, "status":"requested",
        "diagnostic":"bad element", "source":"<svg>"});
    let mut outcome = repair.clone();
    outcome["status"] = json!("corrected");
    let log = vec![
        event(1, "session", json!({"id":"s", "cwd":"/tmp"})),
        event(2, "turn.start", json!({"id":"t"})),
        event(
            3,
            "message",
            json!({"role":"assistant", "text":"broken diagram"}),
        ),
        event(4, "diagram.repair", repair.clone()),
        event(
            5,
            "message",
            json!({"role":"assistant", "text":"correct diagram"}),
        ),
        event(6, "diagram.repair", outcome),
        event(7, "compact", json!({"start":3,"summary":"repaired"})),
    ];
    let mut state = crate::State::default();
    for e in &log {
        state.apply(e).expect("valid repair and compaction");
    }
    // duplicate requests, unknown outcomes, and optional malformed payloads
    // must not shift model-history boundaries.
    let mut log = log;
    for payload in [
        repair,
        json!({"status":"requested"}),
        json!({"attempt":"bad"}),
    ] {
        log.push(event(log.len() + 1, "diagram.repair", payload));
    }
    let borrowed = Transcript::from_events(&log);
    let mut owned = Transcript::default();
    for e in log {
        owned.push_owned(Box::new(e));
    }
    assert_eq!(state.messages, 3);
    assert_eq!(borrowed.state.messages, 3);
    assert_eq!(owned.state.messages, 3);
    assert_eq!(borrowed.state.compact.start, 3);
    assert_eq!(owned.state.compact, borrowed.state.compact);
    assert_eq!(owned.entries, borrowed.entries);
    assert!(
        !borrowed
            .turns()
            .flat_map(|t| &t.items)
            .any(|i| matches!(i, Item::User { .. } | Item::Note(Note::Error(_))))
    );
}

#[test]
fn diagram_repair_notes_are_local_and_never_fixing_after_turn_end() {
    let mut transcript = Transcript::default();
    transcript.push(&event(1, "session", json!({"id":"s", "cwd":"/tmp"})));
    transcript.push(&event(2, "turn.start", json!({"id":"t"})));
    let payload = json!({"turn":"t", "target":"abc", "block":1,
        "language":"mermaid", "attempt":1, "status":"requested",
        "diagnostic":"expected arrow", "source":"graph TD; A - B"});
    transcript.push(&event(3, "diagram.repair", payload.clone()));
    let turn = transcript.turns().next().unwrap();
    let Item::Note(Note::DiagramRepair(repair)) = &turn.items[0] else {
        panic!("not a note")
    };
    assert_eq!(repair.source, "graph TD; A - B");
    assert_eq!(turn.diagram_repair_status(repair), "requested");
    transcript.push(&event(
        4,
        "turn.end",
        json!({"id":"t", "status":"interrupted"}),
    ));
    let turn = transcript.turns().next().unwrap();
    let Item::Note(Note::DiagramRepair(repair)) = &turn.items[0] else {
        panic!()
    };
    assert_eq!(turn.diagram_repair_status(repair), "interrupted");
    // stale callbacks and malformed optional evidence do not create messages.
    transcript.push(&event(5, "diagram.repair", payload));
    transcript.push(&event(6, "diagram.repair", json!({"attempt":"bad"})));
    assert_eq!(transcript.turns().next().unwrap().items.len(), 1);
}

#[test]
fn diagram_repair_outcomes_resolve_only_the_matching_request() {
    let mut transcript = Transcript::default();
    transcript.push(&event(1, "session", json!({"id":"s", "cwd":"/tmp"})));
    transcript.push(&event(2, "turn.start", json!({"id":"t"})));
    for (seq, status) in [(3, "requested"), (4, "corrected")] {
        transcript.push(&event(
            seq,
            "diagram.repair",
            json!({"turn":"t",
            "target":"abc", "block":1, "language":"svg", "attempt":1,
            "status":status, "diagnostic":"bad element"}),
        ));
    }
    let turn = transcript.turns().next().unwrap();
    assert_eq!(turn.items.len(), 2);
    let Item::Note(Note::DiagramRepair(repair)) = &turn.items[0] else {
        panic!()
    };
    assert_eq!(turn.diagram_repair_status(repair), "resolved");
    assert_eq!(transcript.state.messages, 0);
}

#[test]
fn diagram_repair_replay_is_append_only_and_forward_compatible() {
    let mut log = vec![
        event(1, "session", json!({"id":"s", "cwd":"/tmp"})),
        event(2, "turn.start", json!({"id":"t"})),
    ];
    for (i, status) in ["requested", "corrected", "stopped", "unavailable", "future"]
        .iter()
        .enumerate()
    {
        log.push(event(
            i + 3,
            "diagram.repair",
            json!({"turn":"t", "target":"abc",
            "block":1, "attempt":1, "language":"svg", "status":status, "new_field":true}),
        ));
    }
    log.push(event(8, "future.event", json!({"anything":true})));
    log.push(event(9, "diagram.repair", json!({"status":"requested"})));
    log.push(event(
        10,
        "diagram.repair",
        json!({"turn":"other", "target":"abc",
        "block":1, "attempt":1, "language":"svg", "status":"requested"}),
    ));
    let borrowed = Transcript::from_events(&log);
    let mut owned = Transcript::default();
    for event in log {
        owned.push_owned(Box::new(event));
    }
    assert_eq!(owned.entries, borrowed.entries);
    let turn = borrowed.turns().next().unwrap();
    assert_eq!(turn.items.len(), 5);
    let Item::Note(Note::DiagramRepair(repair)) = &turn.items[0] else {
        panic!()
    };
    let mut unmatched = (**repair).clone();
    unmatched.attempt = 2;
    assert_eq!(turn.diagram_repair_status(&unmatched), "requested");
    unmatched.attempt = 1;
    unmatched.target = "different".into();
    assert_eq!(turn.diagram_repair_status(&unmatched), "requested");
    assert_eq!(borrowed.state.messages, 0);
}

#[test]
fn tool_result_preserves_attachments_on_replay() {
    let log = vec![
        event(1, "session", json!({"id": "s", "cwd": "/tmp"})),
        event(2, "turn.start", json!({"id": "t"})),
        event(
            3,
            "message",
            json!({"role": "assistant", "tool_calls": [
                {"id": "shot", "name": "browser", "arguments": {}}
            ]}),
        ),
        event(
            4,
            "message",
            json!({"role": "tool", "tool_call_id": "shot",
            "text": "Captured", "attachments": [{"ref": "abc", "name": "Screenshot",
            "mime": "image/png", "width": 800, "height": 600, "size": 123}]}),
        ),
    ];
    let transcript = Transcript::from_events(&log);
    let Entry::Turn(turn) = transcript
        .entries
        .iter()
        .find(|e| matches!(e, Entry::Turn(_)))
        .unwrap()
    else {
        panic!("turn")
    };
    let Item::Tool(tool) = &turn.items[0] else {
        panic!("tool")
    };
    let attachments = tool.result.as_ref().unwrap().attachments.as_ref().unwrap();
    assert_eq!(attachments[0].reference, "abc");
    assert_eq!(attachments[0].width, 800);
    assert_eq!(attachments[0].name, "Screenshot");
    assert_eq!(attachments[0].height, 600);
    assert_eq!(attachments[0].mime, "image/png");
    assert_eq!(attachments[0].size, 123);
    let mut owned = Transcript::default();
    for e in &log {
        owned.push_owned(Box::new(e.clone()));
    }
    assert_eq!(owned.entries, transcript.entries);
    let mut plain = log;
    plain[3].message.as_mut().unwrap().attachments.clear();
    let plain = Transcript::from_events(&plain);
    let Entry::Turn(turn) = plain.entries.last().unwrap() else {
        panic!("turn")
    };
    let Item::Tool(tool) = &turn.items[0] else {
        panic!("tool")
    };
    assert!(tool.result.as_ref().unwrap().attachments.is_none());
}

/// Subagent calls among other tools over several turns: children
/// that start, update, and end, a call that continues a child by a
/// prefix of its id, and a result of each spawn.
fn delegations_log() -> Vec<Event> {
    let mut log = vec![json!(["session", {"id": "parent", "cwd": "/tmp"}])];
    for turn in 0..4 {
        let call = format!("spawn{turn}");
        let child = child_id("parent", &call);
        log.extend([
            json!(["turn.start", {"id": format!("t{turn}")}]),
            json!(["message", {"role": "assistant", "tool_calls": [
                {"id": format!("sh{turn}"), "name": "shell", "arguments": {"command": "ls"}},
                {"id": call, "name": "subagent", "arguments": {"task": "work"}},
                {"id": format!("again{turn}"), "name": "subagent",
                    "arguments": {"session": child_id("parent", "spawn0")[..8]}},
            ]}]),
            json!(["message", {"role": "tool", "tool_call_id": format!("sh{turn}"), "text": "ok"}]),
            // overlays the spawn before its own delegation exists.
            json!(["delegation", {"action": "pause"}]),
            json!(["delegation", {"action": "start", "child": child, "call": call,
                "task": "work", "status": "starting"}]),
            json!(["message", {"role": "tool", "tool_call_id": call, "text": "handle"}]),
            json!(["delegation", {"action": "update", "child": child, "status": "running"}]),
            json!(["delegation", {"action": "update", "child": child, "status": "running",
                "machine": "xps"}]),
            json!(["turn.end", {"id": format!("t{turn}"), "status": "done"}]),
        ]);
        if turn < 3 {
            log.push(json!(["delegation", {"action": "update", "child": child,
                "status": "done", "text": format!("result {turn}")}]));
        }
    }
    // a pause, input that resumes, and the last child ending and
    // delivered after another pause.
    let last = child_id("parent", "spawn3");
    log.extend([
        json!(["delegation", {"action": "pause"}]),
        json!(["delegation", {"action": "update", "child": last, "status": "unreachable"}]),
        json!(["input", {"id": "in", "text": "go on", "mode": "queue"}]),
        json!(["turn.start", {"id": "t4"}]),
        json!(["delegation", {"action": "pause"}]),
        json!(["delegation", {"action": "update", "child": last, "status": "done",
            "text": "result 3"}]),
        // a delivered report is no longer paused.
        json!(["message", {"role": "user", "delegation": last,
            "text": format!("Subagent {last} on xps (done):\nresult 3")}]),
        // a delegation that starts before its call's row, and a row
        // that reuses the first spawn's call id.
        json!(["delegation", {"action": "start", "child": child_id("parent", "late"),
            "call": "late", "task": "work", "status": "starting"}]),
        json!(["message", {"role": "assistant", "tool_calls": [
            {"id": "late", "name": "subagent", "arguments": {"task": "work"}},
            {"id": "spawn0", "name": "subagent", "arguments": {"task": "work"}},
        ]}]),
        json!(["message", {"role": "tool", "tool_call_id": "late", "text": "handle"}]),
        json!(["message", {"role": "tool", "tool_call_id": "spawn0", "text": "boom",
            "failed": true}]),
    ]);
    log.into_iter()
        .enumerate()
        .map(|(i, v)| event(i + 1, v[0].as_str().unwrap(), v[1].clone()))
        .collect()
}

#[test]
fn peer_mail_payload_survives_event_decode() {
    let mail = json!({"id":"mail-1", "key":"k", "from":{"session":"sender"}, "to":{"session":"recipient"}, "text":"hello"});
    let e = event(1, "mail", mail.clone());
    assert_eq!(serde_json::to_value(e).unwrap()["mail"], mail);
}

#[test]
fn peer_mail_receipt_is_updated_by_delivery() {
    let events = vec![
        event(1, "session", json!({"id":"s"})),
        event(
            2,
            "mail",
            json!({"id":"m", "key":"k", "from":{"session":"sender"}, "to":{"session":"s"}, "text":"hello"}),
        ),
        event(3, "turn.start", json!({"id":"t"})),
        event(
            4,
            "message",
            json!({"role":"user", "mail":"m", "text":"attributed note"}),
        ),
    ];
    let before = Transcript::from_events(events[..2].iter());
    assert!(matches!(
        &before.entries[0],
        Entry::Note(Note::PeerMail {
            delivered: false,
            ..
        })
    ));
    let after = Transcript::from_events(&events);
    assert!(matches!(
        &after.entries[0],
        Entry::Note(Note::PeerMail {
            delivered: true,
            ..
        })
    ));
    assert!(matches!(&after.entries[1], Entry::Turn(turn) if turn.items.is_empty()));
    let mut owned = Transcript::default();
    for event in events {
        owned.push_owned(Box::new(event));
    }
    assert_eq!(after.entries, owned.entries);
}

#[test]
fn orphaned_peer_delivery_remains_visible_as_history() {
    let events = vec![
        event(1, "session", json!({"id":"s"})),
        event(2, "turn.start", json!({"id":"t"})),
        event(
            3,
            "message",
            json!({"role":"user", "mail":"m", "text":"attributed historical note"}),
        ),
    ];
    let transcript = Transcript::from_events(&events);
    assert!(
        matches!(&transcript.entries[0], Entry::Turn(turn) if matches!(&turn.items[0], Item::Note(Note::PeerMailHistory { text, .. }) if text == "attributed historical note"))
    );
}

/// `entries` with the time of each delegation's result cleared.
fn untimed(entries: &[Entry]) -> Vec<Entry> {
    let mut entries = entries.to_vec();
    for entry in &mut entries {
        let Entry::Turn(turn) = entry else { continue };
        for item in &mut turn.items {
            if let Item::Tool(ToolCallItem {
                result: Some(result),
                ..
            }) = item
                && result.seq == 0
            {
                result.time = Time::default();
            }
        }
    }
    entries
}

#[test]
fn delegations_overlay_as_a_walk_of_every_call_does() {
    let mut t = Transcript::default();
    for e in delegations_log() {
        t.push(&e);
        // after every event, whatever overlays it ran, a walk of
        // every call with the state's delegations changes nothing.
        // the walk stamps the event's time; the spawns keep the time
        // of the child's last change.
        let mut walked = t.entries.clone();
        walk_all(&mut walked, t.state.delegations(), e.time);
        assert_eq!(untimed(&walked), untimed(&t.entries), "seq {}", e.seq);
    }
    let errors = |entries: &[Entry]| {
        entries.iter().any(|e| match e {
            Entry::Note(note) => matches!(note, Note::Error(_)),
            Entry::Turn(turn) => turn
                .items
                .iter()
                .any(|i| matches!(i, Item::Note(Note::Error(_)))),
            Entry::Setup(_) => false,
        })
    };
    assert!(!errors(&t.entries), "every event folds");
    let Entry::Turn(turn) = &t.entries[2] else {
        panic!("the third entry is a turn");
    };
    let Item::Tool(spawn) = &turn.items[1] else {
        panic!("the second item is the spawn");
    };
    assert!(spawn.result.as_ref().unwrap().text.contains("result 2"));
    let Item::Tool(again) = &turn.items[2] else {
        panic!("the third item continues a child");
    };
    assert_eq!(again.child, None, "the child is the first spawn's");
    let Some(Entry::Turn(turn)) = t.entries.last() else {
        panic!("the last entry is a turn");
    };
    let Item::Tool(late) = &turn.items[0] else {
        panic!("the first item is the late spawn");
    };
    assert_eq!(late.result.as_ref().unwrap().text, "starting\n\n");
}

#[test]
fn delegation_lookup_reads_replayed_state_by_call() {
    let events = delegations_log();
    let mut borrowed = Transcript::from_events(&events);
    let mut owned = Transcript::default();
    for event in events {
        owned.push_owned(Box::new(event));
    }
    for transcript in [&mut borrowed, &mut owned] {
        // spawn0's row arrives before its start; late's row arrives after.
        for (call, status) in [
            ("spawn0", crate::TURN_DONE),
            ("late", crate::DELEGATION_STARTING),
        ] {
            let delegation = transcript.delegation_by_call(call).unwrap();
            assert_eq!(delegation.call, call);
            assert_eq!(delegation.child, child_id("parent", call));
            assert_eq!(delegation.status, status);
        }
        assert!(transcript.delegation_by_call("again0").is_none());
        transcript.clear();
        assert!(transcript.delegation_by_call("spawn0").is_none());
    }
}

#[test]
fn a_delegation_visits_only_its_own_calls() {
    let turns = 200;
    let mut log = vec![json!(["session", {"id": "parent", "cwd": "/tmp"}])];
    for turn in 0..turns {
        let call = format!("spawn{turn}");
        let child = child_id("parent", &call);
        log.extend([
            json!(["turn.start", {"id": format!("t{turn}")}]),
            json!(["message", {"role": "assistant", "tool_calls": [
                {"id": call, "name": "subagent", "arguments": {"task": "work"}},
            ]}]),
            json!(["delegation", {"action": "start", "child": child, "call": call,
                "task": "work", "status": "starting"}]),
            json!(["delegation", {"action": "update", "child": child, "status": "done",
                "text": "ok"}]),
            json!(["message", {"role": "tool", "tool_call_id": call, "text": "handle"}]),
            json!(["turn.end", {"id": format!("t{turn}"), "status": "done"}]),
        ]);
    }
    let log: Vec<Event> = log
        .into_iter()
        .enumerate()
        .map(|(i, v)| event(i + 1, v[0].as_str().unwrap(), v[1].clone()))
        .collect();
    VISITS.set(0);
    let t = Transcript::from_events(&log);
    // each call once when its start matches it and once on its
    // update, where a walk visited every spawn at every event.
    assert_eq!(VISITS.get(), 2 * turns);
    let Some(Entry::Turn(turn)) = t.entries.last() else {
        panic!("the last entry is a turn");
    };
    let Item::Tool(spawn) = &turn.items[0] else {
        panic!("the first item is the spawn");
    };
    assert_eq!(spawn.result.as_ref().unwrap().text, "done\n\nok");
}
