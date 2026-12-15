//! `Transcript::take_touched` against a deep copy: after each fold,
//! everything that differs from the copy must be named by a record.

use ev_protocol::{Entry, Event, Item, Note, Touched, Transcript, child_id};
use serde_json::{Value, json};

fn raw(seq: u64, kind: &str, payload: Value) -> Event {
    let mut event =
        json!({"seq":seq,"time":format!("2026-11-01T12:00:{:02}Z", seq % 60),"type":kind});
    event[kind.replace('.', "_")] = payload;
    serde_json::from_value(event).expect("event")
}

/// A turn without its items, to tell a changed header from a changed
/// item.
fn header(entry: &Entry) -> Entry {
    match entry {
        Entry::Turn(turn) => {
            let mut turn = turn.clone();
            turn.items.clear();
            Entry::Turn(turn)
        }
        other => other.clone(),
    }
}

fn items(entry: &Entry) -> &[Item] {
    match entry {
        Entry::Turn(turn) => &turn.items,
        _ => &[],
    }
}

/// Panics unless every difference between `before` and `after` is named.
/// An existing entry's items must be named one by one; only a new entry
/// is covered as a whole.
fn assert_covered(before: &[Entry], after: &[Entry], touched: &[Touched], context: &str) {
    if touched.iter().any(Touched::is_all) {
        return;
    }
    let has = |entry: usize, item: Option<usize>| {
        touched.iter().any(|t| t.entry == entry && t.item == item)
    };
    for at in 0..before.len().max(after.len()) {
        let (Some(old), Some(new)) = (before.get(at), after.get(at)) else {
            assert!(
                has(at, None),
                "{context}: entry {at} added or removed, not touched"
            );
            continue;
        };
        if header(old) != header(new) {
            assert!(
                has(at, None),
                "{context}: entry {at} header changed, not touched"
            );
        }
        let (old_items, new_items) = (items(old), items(new));
        for item in 0..old_items.len().max(new_items.len()) {
            if old_items.get(item) != new_items.get(item) {
                assert!(
                    has(at, Some(item)),
                    "{context}: item {item} of entry {at} changed, not touched\n{touched:?}"
                );
            }
        }
    }
}

/// Folds `events` one by one with tracking on, checks each fold against
/// a deep copy, and returns every record seen. A second transcript folds
/// the same events with tracking off.
fn check(name: &str, events: &[Event], owned: bool) -> Vec<Touched> {
    let mut tracked = Transcript::default();
    tracked.track_changes(true);
    let mut plain = Transcript::default();
    let mut all = Vec::new();
    for event in events {
        let before = tracked.entries.clone();
        if owned {
            tracked.push_owned(Box::new(event.clone()));
            plain.push_owned(Box::new(event.clone()));
        } else {
            tracked.push(event);
            plain.push(event);
        }
        let mut touched = Vec::new();
        tracked.take_touched(&mut touched);
        assert_covered(
            &before,
            &tracked.entries,
            &touched,
            &format!("{name} seq {}", event.seq),
        );
        all.extend(touched);
        let mut none = Vec::new();
        plain.take_touched(&mut none);
        assert!(
            none.is_empty(),
            "{name}: tracking is off, so nothing is recorded"
        );
    }
    assert_eq!(tracked, plain, "{name}: tracking is not content");
    let mut rest = Vec::new();
    tracked.take_touched(&mut rest);
    assert!(rest.is_empty(), "{name}: take_touched moves the records");
    all
}

fn fixtures() -> Vec<(String, Vec<Event>)> {
    let dir = format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR"));
    let mut out = Vec::new();
    for file in std::fs::read_dir(dir).expect("fixtures") {
        let path = file.expect("entry").path();
        if path.extension().is_none_or(|e| e != "jsonl") {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("read");
        let events = text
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
    assert!(out.len() >= 15, "the fixtures are there");
    out
}

#[test]
fn every_fixture_is_covered() {
    for (name, events) in fixtures() {
        let borrowed = check(&name, &events, false);
        let owned = check(&name, &events, true);
        assert_eq!(
            borrowed, owned,
            "{name}: borrowed and owned folds touch alike"
        );
        assert!(!borrowed.is_empty(), "{name}: something was touched");
    }
}

fn number(events: Vec<(&str, Value)>) -> Vec<Event> {
    events
        .into_iter()
        .zip(1u64..)
        .map(|((kind, payload), seq)| raw(seq, kind, payload))
        .collect()
}

fn no_errors(events: &[Event]) {
    let t = Transcript::from_events(events);
    for entry in &t.entries {
        match entry {
            Entry::Note(Note::Error(e)) => panic!("synthetic journal refused: {e:?}"),
            Entry::Turn(turn) => {
                for item in &turn.items {
                    if let Item::Note(Note::Error(e)) = item {
                        panic!("synthetic journal refused: {e:?}");
                    }
                }
            }
            _ => {}
        }
    }
}

fn subagent(call: &str) -> Value {
    json!({"role":"assistant","tool_calls":[{"id":call,"name":"subagent","arguments":{"task":"work"}}]})
}

/// Two turns of subagent calls, then delegation updates and a spawn
/// result that rewrite the calls of earlier turns.
fn delegations() -> Vec<Event> {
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
            json!({"action":"update","child":c1,"status":"running","text":"half"}),
        ),
        (
            "delegation",
            json!({"action":"update","child":c1,"status":"done","text":"result one"}),
        ),
        ("turn.end", json!({"id":"t2","status":"done"})),
        ("turn.start", json!({"id":"t3"})),
        (
            "delegation",
            json!({"action":"update","child":c2,"status":"error","text":"broke"}),
        ),
        (
            "message",
            json!({"role":"user","delegation":c1,"text":format!("Subagent {c1} on this machine (done):\nresult one")}),
        ),
        ("turn.end", json!({"id":"t3","status":"done"})),
    ])
}

#[test]
fn delegation_overlays_touch_earlier_turns() {
    let events = delegations();
    no_errors(&events);
    let touched = check("delegations", &events, false);
    assert!(
        touched.iter().any(|t| t.entry == 1 && t.item == Some(0)),
        "an update rewrites the spawn of the first turn: {touched:?}"
    );
    check("delegations owned", &events, true);
}

/// A mail receipt between turns, its delivery in the next turn (which
/// updates the earlier note), and one inside a turn.
fn mail() -> Vec<Event> {
    let me = "a".repeat(32);
    let peer = "b".repeat(32);
    let mail = |key: &str| {
        let id = ev_protocol::peer::mail_id(&peer, key, &me);
        json!({"id":id,"key":key,"from":{"session":peer},"to":{"session":me},"text":format!("hello {key}")})
    };
    let (first, second) = (mail("k1"), mail("k2"));
    number(vec![
        ("session", json!({"id":me,"cwd":"/tmp"})),
        ("mail", first.clone()),
        ("turn.start", json!({"id":"t1"})),
        (
            "message",
            json!({"role":"user","mail":first["id"],"text":"hello k1"}),
        ),
        ("mail", second.clone()),
        (
            "message",
            json!({"role":"user","mail":second["id"],"text":"hello k2"}),
        ),
        ("turn.end", json!({"id":"t1","status":"done"})),
    ])
}

#[test]
fn mail_deliveries_touch_the_receipt_note() {
    let events = mail();
    no_errors(&events);
    let touched = check("mail", &events, false);
    assert!(
        touched.iter().any(|t| t.entry == 1 && t.item == Some(0)),
        "the delivery marks the note inside the turn: {touched:?}"
    );
    check("mail owned", &events, true);
}

#[test]
fn a_mail_note_between_turns_is_touched_by_a_later_delivery() {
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
    no_errors(&events);
    let touched = check("late delivery", &events, false);
    // the note is entry 0 (the session event adds no entry); the delivery
    // arrives while entry 1 is open and updates entry 0.
    let at: Vec<_> = touched.iter().filter(|t| t.entry == 0).collect();
    assert!(at.len() >= 2, "created, then marked delivered: {touched:?}");
}

fn thinking() -> Vec<Event> {
    let delta = |segment: &str, text: &str| json!({"op":"delta","turn":"t1","segment":segment,"delta":text});
    number(vec![
        ("session", json!({"id":"s","cwd":"/tmp"})),
        ("turn.start", json!({"id":"t1"})),
        ("thinking", delta("s0", "let me ")),
        ("thinking", delta("s0", "think")),
        (
            "thinking",
            json!({"op":"end","turn":"t1","segment":"s0","duration_ms":5,"truncated":false,"interrupted":false}),
        ),
        ("message", json!({"role":"assistant","text":"hi"})),
        ("thinking", delta("s1", "more")),
        ("turn.end", json!({"id":"t1","status":"done"})),
    ])
}

#[test]
fn thinking_deltas_and_an_interrupted_turn_end_are_covered() {
    let events = thinking();
    no_errors(&events);
    let touched = check("thinking", &events, false);
    assert!(
        touched.contains(&Touched {
            entry: 0,
            item: Some(0)
        }),
        "{touched:?}"
    );
    check("thinking owned", &events, true);
}

fn decisions() -> Vec<Event> {
    number(vec![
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
        (
            "message",
            json!({"role":"assistant","tool_calls":[{"id":"c2","name":"ask","arguments":{}}]}),
        ),
        (
            "question",
            json!({"id":"q1","call_id":"c2","questions":[{"question":"which?","options":[{"title":"a"}]}]}),
        ),
        ("decision", json!({"approval":"a1","approved":true})),
        (
            "answer",
            json!({"question":"q1","answers":[{"options":[0]}]}),
        ),
        (
            "message",
            json!({"role":"tool","tool_call_id":"c1","text":"out"}),
        ),
        (
            "message",
            json!({"role":"tool","tool_call_id":"c2","text":"answered"}),
        ),
        ("turn.end", json!({"id":"t1","status":"done"})),
    ])
}

#[test]
fn decisions_and_answers_touch_their_items() {
    let events = decisions();
    no_errors(&events);
    let touched = check("decisions", &events, false);
    // the approval is item 1, after the call that precedes it.
    assert!(
        touched
            .iter()
            .filter(|t| t.entry == 0 && t.item == Some(1))
            .count()
            >= 2,
        "{touched:?}"
    );
    check("decisions owned", &events, true);
}

/// A fork receipt that anchors in an earlier turn, voice lines, a voice
/// restart that drops the last note, and a close.
fn assorted() -> Vec<Event> {
    number(vec![
        ("session", json!({"id":"a".repeat(32),"cwd":"/tmp"})),
        ("turn.start", json!({"id":"first"})),
        ("message", json!({"role":"user","text":"original question"})),
        (
            "message",
            json!({"role":"assistant","text":"original answer"}),
        ),
        ("turn.end", json!({"id":"first","status":"done"})),
        ("turn.start", json!({"id":"second"})),
        ("message", json!({"role":"user","text":"continue here"})),
        (
            "fork.created",
            json!({"session":"b".repeat(32),"seq":3,"title":"Fork of Original"}),
        ),
        ("voice", json!({"action":"start","by":"ev-view-1"})),
        (
            "voice",
            json!({"action":"utterance","role":"user","text":"hello"}),
        ),
        ("voice", json!({"action":"end"})),
        ("voice", json!({"action":"start","by":"ev-view-1"})),
        ("turn.end", json!({"id":"second","status":"done"})),
        ("close", json!({})),
    ])
}

#[test]
fn forks_voice_and_the_rest_are_covered() {
    let events = assorted();
    no_errors(&events);
    let touched = check("assorted", &events, false);
    assert!(
        touched.iter().any(|t| t.entry == 0 && t.item == Some(2)),
        "the fork note lands in the first turn: {touched:?}"
    );
    check("assorted owned", &events, true);
}

#[test]
fn spoken_lines_and_clearing_are_tracked() {
    let mut t = Transcript::default();
    t.track_changes(true);
    for event in number(vec![
        ("session", json!({"id":"s","cwd":"/tmp"})),
        ("turn.start", json!({"id":"t1"})),
    ]) {
        t.push(&event);
    }
    let mut out = Vec::new();
    t.take_touched(&mut out);
    out.clear();
    let before = t.entries.clone();
    t.spoken(chrono::Utc::now().fixed_offset(), "user", "hi there");
    t.take_touched(&mut out);
    assert_covered(&before, &t.entries, &out, "spoken");
    out.clear();
    let before = t.entries.clone();
    t.push(&raw(
        3,
        "voice",
        json!({"action":"utterance","role":"user","text":"hi there"}),
    ));
    t.take_touched(&mut out);
    assert_covered(&before, &t.entries, &out, "confirmed");
    assert!(
        out.contains(&Touched {
            entry: 0,
            item: Some(0)
        }),
        "the confirmed note is marked: {out:?}"
    );
    out.clear();
    t.clear();
    t.take_touched(&mut out);
    assert_eq!(out, [Touched::ALL]);
    assert_eq!(t.entries.len(), 0);
    t.push(&raw(1, "turn.start", json!({"id":"t1"})));
    out.clear();
    t.take_touched(&mut out);
    assert_eq!(
        out.last(),
        Some(&Touched {
            entry: 0,
            item: None
        }),
        "tracking survives a clear"
    );
}

#[test]
fn tracking_is_not_content() {
    let events = thinking();
    let mut tracked = Transcript::default();
    tracked.track_changes(true);
    for event in &events[..4] {
        tracked.push(event);
    }
    let mut copy = tracked.clone();
    assert_eq!(copy, tracked);
    copy.push(&events[4]);
    let mut out = Vec::new();
    copy.take_touched(&mut out);
    assert!(out.is_empty(), "a clone does not track");
    let mut plain = Transcript::default();
    for event in &events[..4] {
        plain.push(event);
    }
    assert_eq!(plain, tracked, "equal content is equal whatever is tracked");
    tracked.take_touched(&mut out);
    assert_ne!(out.len(), 0);
    tracked.track_changes(false);
    tracked.push(&events[4]);
    out.clear();
    tracked.take_touched(&mut out);
    assert!(out.is_empty(), "turning tracking off stops recording");
}

/// Folds `events` with tracking on and returns what each fold touched.
fn touched_by_each(t: &mut Transcript, events: &[Event]) -> Vec<Vec<Touched>> {
    t.track_changes(true);
    events
        .iter()
        .map(|event| {
            t.push(event);
            let mut out = Vec::new();
            t.take_touched(&mut out);
            out
        })
        .collect()
}

/// The result of item `item` of the first turn.
fn spawn_result(t: &Transcript, item: usize) -> &ev_protocol::ToolResult {
    let Entry::Turn(turn) = &t.entries[0] else {
        panic!("entry 0 is the turn")
    };
    let Item::Tool(tool) = &turn.items[item] else {
        panic!("item {item} is a call")
    };
    tool.result.as_ref().expect("the spawn shows its child")
}

/// Child A ends, then child B starts in the same open turn, at distinct
/// times.
fn a_then_b() -> Vec<Event> {
    let (a, b) = (child_id("parent", "a"), child_id("parent", "b"));
    let start = |call: &str, child: &str| json!({"action":"start","child":child,"call":call,"task":"work","permissions":"ask","status":"starting"});
    number(vec![
        ("session", json!({"id":"parent","cwd":"/tmp"})),
        ("turn.start", json!({"id":"t1"})),
        (
            "message",
            json!({"role":"assistant","tool_calls":[
                {"id":"a","name":"subagent","arguments":{"task":"work"}},
                {"id":"b","name":"subagent","arguments":{"task":"work"}},
            ]}),
        ),
        ("delegation", start("a", &a)),
        (
            "delegation",
            json!({"action":"update","child":a,"status":"done","text":"ra"}),
        ),
        ("delegation", start("b", &b)),
        (
            "message",
            json!({"role":"tool","tool_call_id":"b","text":"handle"}),
        ),
    ])
}

#[test]
fn a_later_child_leaves_an_ended_child_alone() {
    let a = child_id("parent", "a");
    let mut events = a_then_b();
    // delivering the report of an unpaused child changes nothing shown.
    let next = events.len() as u64 + 1;
    events.push(raw(
        next,
        "message",
        json!({"role":"user","delegation":a,"text":format!("Subagent {a} on this machine (done):\nra")}),
    ));
    no_errors(&events);
    let mut t = Transcript::default();
    let touched = touched_by_each(&mut t, &events);
    let ended = events[4].time;
    assert_eq!(spawn_result(&t, 0).text, "done\n\nra");
    assert_eq!(spawn_result(&t, 0).time, ended, "A ends when it ended");
    let a = Touched {
        entry: 0,
        item: Some(0),
    };
    for (event, touched) in events.iter().zip(&touched).skip(5) {
        assert!(
            !touched.contains(&a),
            "seq {} does not touch A: {touched:?}",
            event.seq
        );
    }
}

#[test]
fn resume_and_delivery_relabel_a_paused_child_in_place() {
    let a = child_id("parent", "a");
    let mut events = a_then_b();
    let next = events.len() as u64 + 1;
    for (seq, (kind, payload)) in (next..).zip([
        ("delegation", json!({"action":"pause"})),
        ("input", json!({"id":"in1","text":"go on","mode":"queue"})),
        ("delegation", json!({"action":"pause"})),
        (
            "message",
            json!({"role":"user","delegation":a,"text":format!("Subagent {a} on this machine (done):\nra")}),
        ),
    ]) {
        events.push(raw(seq, kind, payload));
    }
    no_errors(&events);
    let ended = events[4].time;
    let a_row = Touched {
        entry: 0,
        item: Some(0),
    };
    let mut t = Transcript::default();
    let touched = touched_by_each(&mut t, &events[..8]);
    assert_eq!(spawn_result(&t, 0).text, "done (paused)\n\nra");
    assert!(touched[7].contains(&a_row), "the pause relabels A");
    assert_eq!(spawn_result(&t, 0).time, ended, "the pause keeps A's end");
    // the pause between them folds before the delivery.
    let mut next = 8;
    for (at, label) in [(8, "resume"), (10, "delivery")] {
        touched_by_each(&mut t, &events[next..at]);
        next = at + 1;
        let touched = touched_by_each(&mut t, &events[at..=at]);
        assert_eq!(spawn_result(&t, 0).text, "done\n\nra", "{label}");
        assert_eq!(spawn_result(&t, 0).time, ended, "{label} keeps A's end");
        assert!(touched[0].contains(&a_row), "{label} touches A");
    }
}
