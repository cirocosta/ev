//! Rows follow what the fold touched: edits to earlier entries, edits
//! between two publishes, ids across turns, and revisions.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use ev_live::row::Role;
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
fn a_voice_delegation_waits_then_takes_the_place_of_its_line() {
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
    // the line is the message now, in the words the main thread was given:
    // a later hearing of it neither changes them nor adds a line.
    assert_eq!(texts(&snap), [(Role::User, true, "run tests")]);
}

#[test]
fn a_voice_delegation_finds_its_line_after_the_turn_ends() {
    let utterance = |id: &str, text: &str| json!({"action":"utterance","room":"r","generation":1,"utterance_id":id,"role":"user","text":text});
    for latest in ["run tests", "never mind"] {
        let events = number(vec![
            ("session", json!({"id":"s","cwd":"/tmp"})),
            ("voice", utterance("older", "run tests")),
            ("turn.start", json!({"id":"t1"})),
            ("message", json!({"role":"assistant","text":"Ready."})),
            ("voice", utterance("latest", latest)),
            ("turn.end", json!({"id":"t1","status":"done"})),
            (
                "input",
                json!({"id":"in1","text":"voice context","mode":"steer","voice":{"request":"d1","human":"run tests","revision":1}}),
            ),
            ("turn.start", json!({"id":"t2"})),
            (
                "message",
                json!({"role":"user","text":"voice context","input":"in1"}),
            ),
        ]);
        let mut expected = vec![
            (Role::Said, false, "run tests"),
            (Role::Answer, false, "Ready."),
        ];
        let queued = same_every_way("voice input not delivered yet", &events[..7]);
        expected.push((Role::Said, false, latest));
        assert_eq!(texts(&queued), expected);
        assert_eq!(queued.pending.len(), 1);
        // never skip the most recent line to hide an older match.
        if latest == "run tests" {
            expected.pop();
        }
        expected.push((Role::User, true, "run tests"));
        let delivered = same_every_way("voice delegation across a turn end", &events);
        assert_eq!(texts(&delivered), expected, "latest line: {latest}");
    }
}

/// The words of a conversation: who has them, and whether Live Voice
/// handed them over.
fn texts(snap: &SessionSnap) -> Vec<(Role, bool, &str)> {
    snap.rows
        .iter()
        .filter_map(|row| match &*row.body {
            RowBody::Text(block) => Some((block.role, block.from_voice, &*block.text)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_call_reads_in_the_order_it_was_had_with_what_was_typed() {
    let voice = |action: &str, id: &str, role: &str, text: &str| {
        (
            "voice",
            json!({"action":action,"room":"r","generation":1,"utterance_id":id,"role":role,"text":text}),
        )
    };
    let input = |id: &str, words: &str| {
        (
            "input",
            json!({"id":id,"text":"voice context","mode":"steer","voice":{"request":id,"human":words,"revision":1}}),
        )
    };
    let user =
        |text: &str, input: &str| ("message", json!({"role":"user","text":text,"input":input}));
    let answer = |text: &str| ("message", json!({"role":"assistant","text":text}));
    let events = number(vec![
        ("session", json!({"id":"s","cwd":"/tmp"})),
        voice("start", "", "", ""),
        voice("utterance", "1", "user", " Hey, do you hear me"),
        voice("utterance", "2", "assistant", " Yep.\n\n"),
        voice("utterance", "3", "user", " Run it"),
        input("in1", " Run it"),
        ("turn.start", json!({"id":"t1"})),
        user("voice context", "in1"),
        voice("utterance", "4", "assistant", "On it."),
        // asked while the turn runs: it waits, and other things happen
        voice("utterance", "5", "user", " and lint it"),
        input("in2", " and lint it"),
        voice("utterance", "6", "assistant", "Sure."),
        ("input", json!({"id":"in3","text":"typed","mode":"steer"})),
        user("voice context", "in2"),
        user("typed", "in3"),
        user("typed too", ""),
        answer("Both pass."),
        ("turn.end", json!({"id":"t1","status":"done"})),
        voice("end", "", "", ""),
        // one with nothing in it
        voice("start", "", "", ""),
        voice("end", "", "", ""),
    ]);
    let snap = same_every_way("a call", &events);
    assert_eq!(
        texts(&snap),
        [
            (Role::Said, false, "Hey, do you hear me"),
            (Role::Voice, false, "Yep."),
            (Role::User, true, "Run it"),
            (Role::Voice, false, "On it."),
            (Role::User, true, "and lint it"),
            (Role::Voice, false, "Sure."),
            (Role::User, false, "typed"),
            (Role::User, false, "typed too"),
            (Role::Answer, false, "Both pass."),
        ]
    );
    let marks: Vec<_> = snap
        .rows
        .iter()
        .filter_map(|row| match &*row.body {
            RowBody::Note(note) => Some(&*note.text),
            _ => None,
        })
        .collect();
    assert_eq!(marks, ["Live voice", "Live voice ended · 17s"]);

    // until the main thread has it, what was asked is a line as it was said
    let waiting = same_every_way("a call with a request that waits", &events[..12]);
    assert_eq!(waiting.pending.len(), 1);
    assert!(texts(&waiting).contains(&(Role::Said, false, "and lint it")));
}

#[test]
fn discarding_a_voice_input_leaves_no_row() {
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
    assert_eq!(texts(&replay), []);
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
            RowBody::Tool(t) => t.reason.as_deref().map(str::to_owned),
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
    assert_eq!(approvals(&whole.rows), ["Denied: runs ls"]);
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&events[..events.len() - 1]));
    let before = snap(&mut folder);
    assert_eq!(
        approvals(&before.rows),
        ["Approval requested (historical): runs ls"]
    );
    let id = before
        .rows
        .iter()
        .find(|r| matches!(&*r.body, RowBody::Tool(t) if t.reason.is_some()))
        .map(|r| (r.id, r.rev))
        .expect("approval row");
    folder.apply(signals(&events[events.len() - 1..]));
    let after = snap(&mut folder);
    let now = after
        .rows
        .iter()
        .find(|r| matches!(&*r.body, RowBody::Tool(t) if t.reason.is_some()))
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
    let reasons: Vec<_> = shown
        .rows
        .iter()
        .filter_map(|row| match &*row.body {
            RowBody::Tool(tool) => Some(tool.reason.as_deref()),
            _ => None,
        })
        .collect();
    assert_eq!(
        reasons,
        [
            None,
            Some("Approval requested (historical): runs a long command")
        ]
    );
    assert!(
        !shown
            .rows
            .iter()
            .any(|row| matches!(&*row.body, RowBody::Approval(_)))
    );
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
fn a_thought_too_short_to_show_does_not_split_a_run_of_calls() {
    let thought = |segment: &str| {
        let told = json!({"op":"delta","turn":"t1","segment":segment,"delta":" "});
        let end = json!({"op":"end","turn":"t1","segment":segment,"duration_ms":10,"truncated":false,"interrupted":false});
        [("thinking", told), ("thinking", end)]
    };
    let mut events = vec![
        ("session", json!({"id":"s","cwd":"/tmp"})),
        ("turn.start", json!({"id":"t1"})),
        ("message", json!({"role":"user","text":"go"})),
    ];
    events.extend(shell_step("c1"));
    events.extend(thought("s1"));
    events.extend(shell_step("c2"));
    events.extend(thought("s2"));
    events.extend(shell_step("c3"));
    events.push(("turn.end", json!({"id":"t1","status":"done"})));
    let whole = same_every_way("short thoughts", &number(events));
    let labels: Vec<_> = whole
        .rows
        .iter()
        .filter_map(|r| match &*r.body {
            RowBody::Group(head) => Some(head.label.to_string()),
            _ => None,
        })
        .collect();
    let mut dump = String::new();
    ev_live::row::dump(&whole.rows, &mut dump);
    assert_eq!(labels, ["Ran 3 commands"], "{dump}");
    assert!(
        !whole
            .rows
            .iter()
            .any(|r| matches!(&*r.body, RowBody::Thinking(_)))
    );
}
