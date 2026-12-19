//! Rows follow what the fold touched: edits to earlier entries, edits
//! between two publishes, ids across turns, and revisions.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use ev_live::{Folder, Row, RowBody, RowId, SessionSnap, Signal, Tree};
use ev_protocol::{Event, child_id};
use serde_json::{Value, json};

fn raw(seq: u64, kind: &str, payload: Value) -> Event {
    let mut event =
        json!({"seq":seq,"time":format!("2026-11-01T12:00:{:02}Z", seq % 60),"type":kind});
    event[kind.replace('.', "_")] = payload;
    serde_json::from_value(event).expect("event")
}

fn number(events: Vec<(&str, Value)>) -> Vec<Event> {
    events
        .into_iter()
        .zip(1u64..)
        .map(|((kind, payload), seq)| raw(seq, kind, payload))
        .collect()
}

fn signals(events: &[Event]) -> Vec<Signal> {
    events
        .iter()
        .map(|e| Signal::Event(Box::new(e.clone())))
        .collect()
}

fn snap(folder: &mut Folder) -> SessionSnap {
    folder.snapshot(Duration::ZERO)
}

fn fixtures() -> Vec<(String, Vec<Event>)> {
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
            .map(|line| serde_json::from_str(line).expect("decode"))
            .collect();
        out.push((
            path.file_name()
                .expect("name")
                .to_string_lossy()
                .into_owned(),
            events,
        ));
    }
    assert!(out.len() >= 15);
    out
}

fn rows_of(rows: &Tree<Row>) -> Vec<(RowId, u8, ev_live::Fold, &RowBody)> {
    rows.iter()
        .map(|row| (row.id, row.depth, row.fold, &*row.body))
        .collect()
}

/// Folds `events` in one batch, one by one, and in chunks of three;
/// every way gives the same rows, ids stay unique, and a row id's
/// revision never falls.
fn same_every_way(name: &str, events: &[Event]) -> SessionSnap {
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(events));
    let whole = snap(&mut folder);
    assert_eq!(ev_live::row::duplicate_id(&whole.rows), None, "{name}");
    for chunk in [1, 3] {
        let mut folder = Folder::new(Arc::from("s"));
        let mut seen: HashMap<RowId, u32> = HashMap::new();
        let mut last = snap(&mut folder);
        for events in events.chunks(chunk) {
            folder.apply(signals(events));
            last = snap(&mut folder);
            for row in &last.rows {
                let before = seen.insert(row.id, row.rev).unwrap_or(0);
                assert!(row.rev >= before, "{name}: a revision fell");
            }
        }
        assert_eq!(
            rows_of(&last.rows),
            rows_of(&whole.rows),
            "{name}: chunks of {chunk}"
        );
        assert_eq!(last.pending, whole.pending, "{name}: chunks of {chunk}");
    }
    whole
}

#[test]
fn every_fixture_gives_the_same_rows_every_way() {
    for (name, events) in fixtures() {
        same_every_way(&name, &events);
    }
}

#[test]
fn voice_delegation_links_to_the_delivered_turn_and_preserves_its_words() {
    let utterance = |text: &str| json!({"action":"utterance","room":"r","generation":1,"utterance_id":"u","role":"user","text":text});
    let events = number(vec![
        ("session", json!({"id":"s","cwd":"/tmp"})),
        ("voice", utterance("run tests")),
        (
            "input",
            json!({"id":"in1","text":"voice context","mode":"steer","voice":{"request":"d1","human":"run tests","revision":1}}),
        ),
        ("turn.start", json!({"id":"t1"})),
        (
            "message",
            json!({"role":"user","text":"voice context","input":"in1"}),
        ),
        ("turn.end", json!({"id":"t1","status":"done"})),
        ("turn.start", json!({"id":"t2"})),
        ("voice", utterance("run the tests")),
    ]);
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&events[..2]));
    folder.apply(signals(&events[2..3]));
    let queued = snap(&mut folder);
    assert_eq!(queued.pending.len(), 1);
    assert_eq!(&*queued.pending[0].id, "in1");
    assert!(queued.pending[0].from_voice);
    assert!(queued.pending[0].recorded);
    assert_eq!(
        queued.pending,
        same_every_way("queued voice input", &events[..3]).pending
    );

    folder.apply(signals(&events[3..5]));
    assert!(snap(&mut folder).pending.is_empty());
    let snap = same_every_way("delivered voice input", &events);
    assert!(snap.pending.is_empty());
    let mut voice = Vec::new();
    let mut links = Vec::new();
    for row in &snap.rows {
        if let RowBody::Note(note) = row.body.as_ref() {
            match note.kind {
                ev_live::row::NoteKind::Voice => voice.push((&*note.text, &*note.detail)),
                ev_live::row::NoteKind::VoiceDelegation(turn) => links.push((&*note.text, turn)),
                _ => {}
            }
        }
    }
    assert_eq!(voice, [("You · Voice", "run the tests")]);
    let first_turn = snap
        .rows
        .iter()
        .find(|r| matches!(r.body.as_ref(), RowBody::Turn(_)))
        .unwrap();
    assert_eq!(links, [("From Live Voice · Turn 1", first_turn.id)]);
}

#[test]
fn discarding_a_voice_input_removes_it_without_a_turn_link() {
    let events = number(vec![
        ("session", json!({"id":"s","cwd":"/tmp"})),
        (
            "input",
            json!({"id":"in1","text":"voice context","mode":"steer","voice":{"request":"d1","human":"run tests"}}),
        ),
        ("discard", json!({"input":"in1","reason":"removed"})),
    ]);
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&events[..2]));
    assert!(snap(&mut folder).pending[0].from_voice);
    folder.apply(signals(&events[2..]));
    assert!(snap(&mut folder).pending.is_empty());
    let replay = same_every_way("discarded voice input", &events);
    assert!(replay.pending.is_empty());
    assert!(!replay.rows.iter().any(|row| matches!(
        row.body.as_ref(),
        RowBody::Note(note) if matches!(note.kind, ev_live::row::NoteKind::VoiceDelegation(_))
    )));
}

fn subagent(call: &str) -> Value {
    json!({"role":"assistant","tool_calls":[{"id":call,"name":"subagent","arguments":{"task":"work"}}]})
}

fn delegation_journal(first: &str, second: &str) -> Vec<Event> {
    let (c1, c2) = (child_id("parent", "call1"), child_id("parent", "call2"));
    number(vec![
        ("session", json!({"id":"parent","cwd":"/tmp"})),
        ("turn.start", json!({"id":"t1"})),
        ("message", subagent("call1")),
        (
            "delegation",
            json!({"action":"start","child":c1,"call":"call1","task":"work","permissions":"ask","status":"starting"}),
        ),
        (
            "message",
            json!({"role":"tool","tool_call_id":"call1","text":"handle"}),
        ),
        ("turn.end", json!({"id":"t1","status":"done"})),
        ("turn.start", json!({"id":"t2"})),
        ("message", subagent("call2")),
        (
            "delegation",
            json!({"action":"start","child":c2,"call":"call2","task":"work","permissions":"ask","status":"starting"}),
        ),
        (
            "message",
            json!({"role":"tool","tool_call_id":"call2","text":"handle"}),
        ),
        (
            "delegation",
            json!({"action":"update","child":c1,"status":"running","text":first}),
        ),
        (
            "delegation",
            json!({"action":"update","child":c1,"status":"running","text":second}),
        ),
        ("turn.end", json!({"id":"t2","status":"done"})),
        ("turn.start", json!({"id":"t3"})),
        (
            "delegation",
            json!({"action":"update","child":c2,"status":"error","text":"broke"}),
        ),
    ])
}

/// The output of each tool call: the text of its output rows.
fn tool_outputs(rows: &Tree<Row>) -> Vec<String> {
    let mut outputs: Vec<String> = Vec::new();
    for row in rows {
        match &*row.body {
            RowBody::Tool(_) => outputs.push(String::new()),
            RowBody::Output(chunk) => {
                if let Some(last) = outputs.last_mut() {
                    last.push_str(chunk.text());
                }
            }
            _ => {}
        }
    }
    outputs
}

#[test]
fn delegation_updates_rewrite_spawn_rows_of_earlier_turns() {
    let events = delegation_journal("result one", "result two");
    let whole = same_every_way("delegations", &events);
    let outputs = tool_outputs(&whole.rows);
    assert!(outputs[0].contains("result two"), "{outputs:?}");
    assert!(outputs[1].contains("broke"), "{outputs:?}");

    // the update that lands in turn three rewrites the call of turn two,
    // two turns back, in the snapshot after it.
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&events[..events.len() - 1]));
    let before = snap(&mut folder);
    folder.apply(signals(&events[events.len() - 1..]));
    let after = snap(&mut folder);
    let (old, new) = (tool_outputs(&before.rows), tool_outputs(&after.rows));
    assert!(!old[1].contains("broke") && new[1].contains("broke"));
}

#[test]
fn two_same_length_updates_between_publishes_are_both_shown() {
    // "result A" and "result B" are the same length: an update that
    // replaces a text by another of its length must still show.
    let events = delegation_journal("result A", "result B");
    let upto = events.len() - 5;
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&events[..upto]));
    let before = snap(&mut folder);
    assert!(!tool_outputs(&before.rows)[0].contains("result"));
    // both updates in one batch, then one publish.
    folder.apply(signals(&events[upto..upto + 2]));
    let after = snap(&mut folder);
    assert!(
        tool_outputs(&after.rows)[0].contains("result B"),
        "{:?}",
        tool_outputs(&after.rows)
    );
    // and one at a time, publishing between.
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&events[..=upto]));
    assert!(tool_outputs(&snap(&mut folder).rows)[0].contains("result A"));
    folder.apply(signals(&events[upto + 1..=upto + 1]));
    assert!(tool_outputs(&snap(&mut folder).rows)[0].contains("result B"));
}

fn mail_journal() -> (Vec<Event>, usize) {
    let me = "a".repeat(32);
    let peer = "b".repeat(32);
    let id = ev_protocol::peer::mail_id(&peer, "k", &me);
    let message =
        json!({"id":id,"key":"k","from":{"session":peer},"to":{"session":me},"text":"hello"});
    let events = number(vec![
        ("session", json!({"id":me,"cwd":"/tmp"})),
        ("mail", message),
        ("turn.start", json!({"id":"t1"})),
        ("message", json!({"role":"user","mail":id,"text":"hello"})),
        ("turn.end", json!({"id":"t1","status":"done"})),
    ]);
    (events, 3)
}

fn notes(rows: &Tree<Row>) -> Vec<String> {
    rows.iter()
        .filter_map(|row| match &*row.body {
            RowBody::Note(note) => Some(note.text.to_string()),
            _ => None,
        })
        .collect()
}

/// The approvals of the rows as `tool decision`.
fn approvals(rows: &Tree<Row>) -> Vec<String> {
    rows.iter()
        .filter_map(|row| match &*row.body {
            RowBody::Approval(a) => Some(format!("{} {:?}", a.tool, a.decision)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_mail_delivery_updates_the_note_that_arrived_before_the_turn() {
    let (events, delivery) = mail_journal();
    let whole = same_every_way("mail", &events);
    let who = format!("Mail from session {}", "b".repeat(12));
    assert_eq!(notes(&whole.rows), std::slice::from_ref(&who));

    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&events[..delivery]));
    let before = snap(&mut folder);
    assert_eq!(notes(&before.rows), [format!("{who} (not delivered yet)")]);
    folder.apply(signals(&events[delivery..=delivery]));
    let after = snap(&mut folder);
    assert_eq!(notes(&after.rows), [who]);
    let mut regions = Vec::new();
    after
        .rows
        .diff(&before.rows, Row::same, |change| regions.push(change));
    assert!(
        regions.iter().any(|r| r.new.start == 0),
        "the first row, the note, changed: {regions:?}"
    );
}

fn approval_journal() -> Vec<Event> {
    let mut events = vec![
        ("session", json!({"id":"s","cwd":"/tmp"})),
        ("turn.start", json!({"id":"t1"})),
        (
            "message",
            json!({"role":"assistant","tool_calls":[{"id":"c1","name":"bash","arguments":{"command":"ls"}}]}),
        ),
        (
            "approval",
            json!({"id":"a1","call_id":"c1","tool":"bash","effect":"runs ls"}),
        ),
    ];
    // a long tail of other items after the approval.
    for round in 0..30 {
        let call = format!("x{round}");
        events.push((
            "message",
            json!({"role":"assistant","tool_calls":[{"id":call,"name":"read","arguments":{"path":"a"}}]}),
        ));
        events.push((
            "message",
            json!({"role":"tool","tool_call_id":call,"text":"ok"}),
        ));
    }
    events.push(("decision", json!({"approval":"a1","approved":false})));
    number(events)
}

#[test]
fn a_decision_updates_its_approval_row_wherever_it_is() {
    let events = approval_journal();
    let whole = same_every_way("approval", &events);
    assert_eq!(approvals(&whole.rows), ["bash Denied"]);
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&events[..events.len() - 1]));
    let before = snap(&mut folder);
    assert_eq!(approvals(&before.rows), ["bash Pending"]);
    let id = before
        .rows
        .iter()
        .find(|r| matches!(&*r.body, RowBody::Approval(_)))
        .map(|r| (r.id, r.rev))
        .expect("approval row");
    folder.apply(signals(&events[events.len() - 1..]));
    let after = snap(&mut folder);
    let now = after
        .rows
        .iter()
        .find(|r| matches!(&*r.body, RowBody::Approval(_)))
        .map(|r| (r.id, r.rev))
        .expect("approval row");
    assert_eq!(now.0, id.0, "the same row");
    assert!(now.1 > id.1);
    let mut regions = Vec::new();
    after
        .rows
        .diff(&before.rows, Row::same, |change| regions.push(change));
    assert_eq!(regions.len(), 1, "only the approval changed: {regions:?}");
    assert_eq!(regions[0].new.len(), 1);
}

#[test]
fn the_stream_rev_never_falls_when_a_note_lands_before_it() {
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&number(vec![
        ("session", json!({"id":"s","cwd":"/tmp"})),
        ("turn.start", json!({"id":"t1"})),
    ])));
    let frame = |offset: usize, delta: &str| {
        Signal::Event(Box::new(
            serde_json::from_value(json!({"seq":0,"time":"2026-11-01T12:00:00Z","type":"text",
                "text":{"turn":"t1","offset":offset,"delta":delta}}))
            .expect("frame"),
        ))
    };
    folder.apply(vec![frame(0, "hello")]);
    snap(&mut folder);
    folder.apply(vec![frame(5, " there")]);
    let first = snap(&mut folder);
    let tail = first.rows.iter().last().expect("stream row").clone();
    assert!(tail.rev > 0);
    assert!(matches!(&*tail.body, RowBody::Text(block) if block.live));
    // two notes (items) land before the tail, then it grows.
    folder.apply(signals(&[
        raw(3, "voice", json!({"action":"start","by":"a"})),
        raw(
            4,
            "voice",
            json!({"action":"utterance","role":"user","text":"hi"}),
        ),
    ]));
    let second = snap(&mut folder);
    let moved = second.rows.iter().last().expect("stream row");
    assert_eq!(moved.id, tail.id);
    assert!(moved.rev >= tail.rev, "{} < {}", moved.rev, tail.rev);
    folder.apply(vec![frame(11, " world")]);
    let third = snap(&mut folder);
    let grown = third.rows.iter().last().expect("stream row");
    assert!(grown.rev > moved.rev);
}

/// Two turns that reuse a thinking segment, a call, an approval and a
/// question id: ids are unique within a turn only.
fn reusing_journal() -> Vec<Event> {
    let mut events = vec![("session", json!({"id":"s","cwd":"/tmp"}))];
    for turn in ["t1", "t2"] {
        events.push(("turn.start", json!({"id":turn})));
        events.push((
            "thinking",
            json!({"op":"delta","turn":turn,"segment":"s0","delta":"hm"}),
        ));
        events.push((
            "thinking",
            json!({"op":"end","turn":turn,"segment":"s0","duration_ms":1,"truncated":false,"interrupted":false}),
        ));
        events.push((
            "message",
            json!({"role":"assistant","tool_calls":[{"id":"call_0","name":"bash","arguments":{"command":"ls"}},{"id":"call_1","name":"ask","arguments":{}}]}),
        ));
        events.push((
            "approval",
            json!({"id":"a0","call_id":"call_0","tool":"bash","effect":"runs ls"}),
        ));
        events.push((
            "question",
            json!({"id":"q0","call_id":"call_1","questions":[{"question":"which?","options":[{"title":"a"}]}]}),
        ));
        events.push(("decision", json!({"approval":"a0","approved":true})));
        events.push((
            "answer",
            json!({"question":"q0","answers":[{"options":[0]}]}),
        ));
        events.push((
            "message",
            json!({"role":"tool","tool_call_id":"call_0","text":"out"}),
        ));
        events.push((
            "message",
            json!({"role":"tool","tool_call_id":"call_1","text":"done"}),
        ));
        events.push(("turn.end", json!({"id":turn,"status":"done"})));
    }
    number(events)
}

#[test]
fn ids_are_unique_when_two_turns_reuse_segment_and_call_ids() {
    let events = reusing_journal();
    let whole = same_every_way("reuse", &events);
    let ids: HashSet<_> = whole.rows.iter().map(|r| r.id).collect();
    assert_eq!(ids.len(), whole.rows.len());
    let thinking = whole
        .rows
        .iter()
        .filter(|r| matches!(&*r.body, RowBody::Thinking(_)))
        .count();
    let tools = whole
        .rows
        .iter()
        .filter(|r| matches!(&*r.body, RowBody::Tool(_)))
        .count();
    // the `ask` calls show as their questions, not as calls.
    assert_eq!((thinking, tools), (2, 2), "{:?}", rows_of(&whole.rows));
}

#[test]
fn fixture_ids_are_unique() {
    for (name, events) in fixtures() {
        let snap = same_every_way(&name, &events);
        assert_eq!(ev_live::row::duplicate_id(&snap.rows), None, "{name}");
    }
}

#[test]
fn a_row_id_keeps_rising_across_a_reset() {
    let events = reusing_journal();
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&events));
    let before: HashMap<RowId, u32> = snap(&mut folder)
        .rows
        .iter()
        .map(|row| (row.id, row.rev))
        .collect();
    folder.apply(vec![Signal::Reset]);
    folder.apply(signals(&events));
    let after = snap(&mut folder);
    let mut returned = 0;
    for row in &after.rows {
        if let Some(rev) = before.get(&row.id) {
            returned += 1;
            assert!(row.rev > *rev, "a row came back with an older revision");
        }
    }
    assert_eq!(returned, after.rows.len(), "the same journal, the same ids");
}

#[test]
fn an_approval_names_its_call_and_what_it_allows_whole() {
    let command = format!("cargo test -p ev-live -- {}", "--exact name ".repeat(40));
    let events = number(vec![
        ("session", json!({"id":"s","cwd":"/tmp"})),
        ("turn.start", json!({"id":"t1"})),
        (
            "message",
            json!({"role":"assistant","tool_calls":[
                {"id":"c0","name":"shell","arguments":{"action":"run","command":"true"}},
                {"id":"c1","name":"shell","arguments":{"action":"run","command":command}}]}),
        ),
        (
            "approval",
            json!({"id":"a1","call_id":"c1","tool":"shell","effect":"runs a long command"}),
        ),
    ]);
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&events));
    let shown = snap(&mut folder);
    let tool_rows: Vec<RowId> = shown
        .rows
        .iter()
        .filter(|r| matches!(&*r.body, RowBody::Tool(_)))
        .map(|r| r.id)
        .collect();
    assert_eq!(tool_rows.len(), 2);
    let approval = shown
        .rows
        .iter()
        .find_map(|r| match &*r.body {
            RowBody::Approval(a) => Some(a),
            _ => None,
        })
        .expect("approval row");
    // the second call, not "the nearest unfinished one of the same tool".
    assert_eq!(approval.call, Some(tool_rows[1]));
    assert_eq!(&*approval.call_id, "c1");
    assert_eq!(&*approval.subject, command, "the command is not cut");
    assert_eq!(&*approval.effect, "runs a long command");
}

#[test]
fn an_approval_of_a_call_with_no_row_names_none() {
    let events = number(vec![
        ("session", json!({"id":"s","cwd":"/tmp"})),
        ("turn.start", json!({"id":"t1"})),
        (
            "approval",
            json!({"id":"a1","call_id":"elsewhere","tool":"shell","effect":"runs ls"}),
        ),
    ]);
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&events));
    let shown = snap(&mut folder);
    let Some(RowBody::Approval(approval)) = shown
        .rows
        .iter()
        .map(|r| &*r.body)
        .find(|b| matches!(b, RowBody::Approval(_)))
    else {
        panic!("approval row");
    };
    assert_eq!(approval.call, None);
    assert_eq!(&*approval.call_id, "elsewhere");
    assert!(approval.subject.is_empty());
}

#[test]
fn a_question_names_its_ask_call() {
    let events = number(vec![
        ("session", json!({"id":"s","cwd":"/tmp"})),
        ("turn.start", json!({"id":"t1"})),
        (
            "message",
            json!({"role":"assistant","tool_calls":[{"id":"c1","name":"ask","arguments":{"questions":[{"question":"Which?","options":[{"title":"A"}]}]}}]}),
        ),
        (
            "question",
            json!({"id":"q1","call_id":"c1","questions":[{"question":"Which?","options":[{"title":"A"}]}]}),
        ),
    ]);
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&events));
    let shown = snap(&mut folder);
    let question = shown
        .rows
        .iter()
        .find_map(|r| match &*r.body {
            RowBody::Question(q) => Some(q),
            _ => None,
        })
        .expect("question row");
    assert_eq!(&*question.call_id, "c1");
    // the question stands in for the call: no Tool row carries its id.
    let call = question.call.expect("the call is in the turn");
    assert!(shown.rows.iter().all(|r| r.id != call));
}

/// A recall message of facts `ids`, as the server records before a step.
fn recall(ids: &[&str], more: usize) -> Value {
    let facts: Vec<Value> = ids
        .iter()
        .map(|id| json!({"id":id,"level":"project","text":format!("fact {id}")}))
        .collect();
    json!({"role":"user","text":"[ev memory] notes","memory":{"facts":facts,"more":more}})
}

fn shell_step(call: &str) -> [(&'static str, Value); 2] {
    [
        (
            "message",
            json!({"role":"assistant","tool_calls":[{"id":call,"name":"shell","arguments":{"action":"run","command":"ls"}}]}),
        ),
        (
            "message",
            json!({"role":"tool","text":"ok","tool_call_id":call}),
        ),
    ]
}

#[test]
fn a_turn_shows_one_recall_line_with_the_union_of_its_facts() {
    let mut events = vec![
        ("session", json!({"id":"s","cwd":"/tmp"})),
        ("turn.start", json!({"id":"t1"})),
        ("message", recall(&["a", "b"], 0)),
        ("message", json!({"role":"user","text":"go"})),
    ];
    events.extend(shell_step("c1"));
    events.push(("message", recall(&["b", "c"], 0)));
    events.extend(shell_step("c2"));
    events.push(("message", recall(&["a"], 2)));
    events.extend(shell_step("c3"));
    events.push(("turn.end", json!({"id":"t1","status":"done"})));
    let events = number(events);
    let whole = same_every_way("recalls", &events);
    let mut dump = String::new();
    ev_live::row::dump(&whole.rows, &mut dump);
    let heads: Vec<_> = whole
        .rows
        .iter()
        .filter_map(|r| match &*r.body {
            RowBody::Memory(m) => Some((r.id, m.label.to_string(), m.available.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(heads.len(), 1, "{dump}");
    assert_eq!(heads[0].1, "Recalled 3 memories");
    assert_eq!(heads[0].2.as_deref(), Some("2 other memories available"));
    let facts: Vec<String> = whole
        .rows
        .iter()
        .filter_map(|r| match &*r.body {
            RowBody::MemoryFact(f) => Some(f.source[f.range.clone()].to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(facts, ["fact a", "fact b", "fact c"]);
    // a hidden recall does not split the turn's calls into groups.
    let groups = whole
        .rows
        .iter()
        .filter(|r| matches!(&*r.body, RowBody::Group(_)))
        .count();
    assert_eq!(groups, 1, "{dump}");
    // every recall's "in this session" names the one line.
    let places = &whole.facts.memory_rows;
    assert!(!places.is_empty(), "{dump}");
    assert!(places.iter().all(|p| *p == Some(heads[0].0)), "{places:?}");
}

/// The texts and ids of the recalled fact rows, in order.
fn fact_rows(rows: &Tree<Row>) -> Vec<(RowId, String)> {
    rows.iter()
        .filter_map(|r| match &*r.body {
            RowBody::MemoryFact(f) => Some((r.id, f.source[f.range.clone()].to_string())),
            _ => None,
        })
        .collect()
}

#[test]
fn a_fact_revised_between_steps_shows_both_versions_under_one_line() {
    let fact = |text: &str| json!({"id":"a","level":"project","text":text});
    let recall = |facts: Vec<Value>| json!({"role":"user","text":"[ev memory] notes","memory":{"facts":facts}});
    let mut events = vec![
        ("session", json!({"id":"s","cwd":"/tmp"})),
        ("turn.start", json!({"id":"t1"})),
        ("message", recall(vec![fact("old words")])),
        ("message", json!({"role":"user","text":"go"})),
    ];
    events.extend(shell_step("c1"));
    // the same recall again changes nothing
    events.push(("message", recall(vec![fact("old words")])));
    events.extend(shell_step("c2"));
    events.push(("message", recall(vec![fact("new words")])));
    events.extend(shell_step("c3"));
    let events = number(events);
    let whole = same_every_way("revised", &events);
    let facts = fact_rows(&whole.rows);
    let texts: Vec<_> = facts.iter().map(|(_, t)| t.as_str()).collect();
    assert_eq!(texts, ["old words", "new words"]);
    // the first version keeps the row it had before the revision came
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&events[..events.len() - 3]));
    let before = fact_rows(&snap(&mut folder).rows);
    assert_eq!(before, facts[..1]);
    let heads = whole
        .rows
        .iter()
        .filter(|r| matches!(&*r.body, RowBody::Memory(_)))
        .count();
    assert_eq!(heads, 1);
}

/// One open turn of `steps` shell calls appended one event at a time,
/// with a snapshot after each, as a live window takes them; `recall`
/// says what each step recalls first. A measurement, not a gate:
/// `cargo test --release -p ev-live --test live -- --ignored --nocapture recall_steps`
#[test]
#[ignore = "a measurement; run it in Release with --nocapture"]
#[allow(clippy::cast_precision_loss)] // counts far below 2^52
fn recall_steps_cost_the_same_per_append_at_any_length() {
    use std::time::Instant;
    type Recall = fn(usize) -> Option<Value>;
    let cases: [(&str, Recall); 4] = [
        ("no recall", |_| None),
        ("same facts", |_| Some(recall(&["a", "b"], 0))),
        ("all new", |step| {
            let id = format!("f{step}");
            Some(recall(&[id.as_str()], 0))
        }),
        ("late first", |step| {
            (step == 400).then(|| recall(&["a"], 0))
        }),
    ];
    for steps in [500, 2000] {
        for (name, recall_at) in cases {
            let mut events = vec![
                ("session", json!({"id":"s","cwd":"/tmp"})),
                ("turn.start", json!({"id":"t1"})),
                ("message", json!({"role":"user","text":"go"})),
            ];
            for step in 0..steps {
                if let Some(r) = recall_at(step) {
                    events.push(("message", r));
                }
                events.extend(shell_step(&format!("c{step}")));
            }
            let events = number(events);
            let mut folder = Folder::new(Arc::from("s"));
            let started = Instant::now();
            for event in &events {
                folder.apply(vec![Signal::Event(Box::new(event.clone()))]);
                let _ = folder.snapshot(Duration::ZERO);
            }
            let per = started.elapsed().as_secs_f64() * 1e6 / events.len() as f64;
            println!("{steps:>5} steps, {name:<10}: {per:>7.2} us per append");
        }
    }
}
