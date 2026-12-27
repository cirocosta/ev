//! A child session's rows inside the parent's: opened under its `Child`
//! row, updated while open, closed, nested, shared by colliding ids, and
//! kept across a reset of the parent.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use ev_live::{ChildAction, Folder, Row, RowBody, RowId, SessionKey, SessionSnap, Signal, Tree};
use ev_protocol::{Event, child_id};
use serde_json::{Value, json};

fn raw(seq: u64, kind: &str, payload: Value) -> Event {
    let mut event =
        json!({"seq":seq,"time":format!("2026-11-01T12:00:{:02}Z", seq % 60),"type":kind});
    event[kind.replace('.', "_")] = payload;
    serde_json::from_value(event).expect("event")
}

fn signals(events: &[Event]) -> Vec<Signal> {
    events
        .iter()
        .map(|e| Signal::Event(Box::new(e.clone())))
        .collect()
}

fn snap(folder: &mut Folder) -> Arc<SessionSnap> {
    Arc::new(folder.snapshot(Duration::ZERO))
}

/// A parent session with one subagent call per `calls` entry, each with
/// its child delegated, in one open turn.
fn parent_events(parent: &str, calls: &[&str]) -> Vec<Event> {
    let mut events = vec![
        raw(1, "session", json!({"id": parent, "cwd": "/w"})),
        raw(2, "turn.start", json!({"id": "t1"})),
    ];
    for call in calls {
        let child = child_id(parent, call);
        events.push(raw(
            0,
            "message",
            json!({"role":"assistant","tool_calls":[{"id":call,"name":"subagent",
                "arguments":{"task":format!("task of {call}")}}]}),
        ));
        events.push(raw(
            0,
            "delegation",
            json!({"action":"start","child":child,"call":call,"task":"work",
                "permissions":"ask","status":"running"}),
        ));
        events.push(raw(
            0,
            "message",
            json!({"role":"tool","tool_call_id":call,"text":"handle"}),
        ));
    }
    number(events)
}

/// Gives events the sequence numbers a journal would.
fn number(events: Vec<Event>) -> Vec<Event> {
    events
        .into_iter()
        .zip(1u64..)
        .map(|(mut event, seq)| {
            event.seq = seq;
            event
        })
        .collect()
}

/// A child session: its first prompt, then `steps` answers.
fn child_events(id: &str, parent: &str, call: &str, steps: &[&str]) -> Vec<Event> {
    let mut events = vec![
        raw(
            1,
            "session",
            json!({"id": id, "cwd": "/w", "parent": {"session": parent, "call": call}}),
        ),
        raw(2, "turn.start", json!({"id": "ct1"})),
        raw(
            3,
            "message",
            json!({"role":"user","text":"the child's task"}),
        ),
    ];
    for step in steps {
        events.push(raw(0, "message", json!({"role":"assistant","text":step})));
    }
    number(events)
}

fn folder(session: &str, events: &[Event]) -> Folder {
    let mut folder = Folder::for_session(&SessionKey::new("m", session), "".into());
    folder.apply(signals(events));
    folder
}

fn child_row(snap: &SessionSnap, nth: usize) -> RowId {
    snap.rows
        .iter()
        .filter(|row| matches!(&*row.body, RowBody::Child(_)))
        .nth(nth)
        .map(|row| row.id)
        .expect("a Child row")
}

fn ids(rows: &Tree<Row>) -> Vec<RowId> {
    rows.iter().map(|row| row.id).collect()
}

fn shape(rows: &Tree<Row>) -> Vec<(RowId, u8, u32)> {
    rows.iter()
        .map(|row| (row.id, row.depth, row.rev))
        .collect()
}

fn dumped(rows: &Tree<Row>) -> String {
    let mut out = String::new();
    ev_live::dump(rows, &mut out);
    out
}

fn texts(rows: &Tree<Row>) -> Vec<String> {
    rows.iter()
        .filter_map(|row| match &*row.body {
            RowBody::Text(block) => Some(block.text.to_string()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_child_opens_under_its_row_updates_and_closes() {
    let parent_id = "p";
    let mut parent = folder(parent_id, &parent_events(parent_id, &["call"]));
    let key = SessionKey::new("m", &child_id(parent_id, "call"));
    let closed = snap(&mut parent);
    let call = child_row(&closed, 0);
    let at = closed.rows.iter().position(|r| r.id == call).unwrap();
    let before = ids(&closed.rows);

    let mut child = folder(&key.id, &child_events(&key.id, parent_id, "call", &["one"]));
    let first = snap(&mut child);
    assert!(first.rows.len() >= 3);

    parent.inline_child(call, true);
    assert_eq!(parent.take_actions(), [ChildAction::Follow(key.clone())]);
    parent.child_snapshot(&key, &first);
    let open = snap(&mut parent);
    // the child's rows come right after the Child row, in order, one
    // level deeper, with their revisions and fresh ids.
    assert_eq!(open.rows.len(), closed.rows.len() + first.rows.len());
    let inside: Vec<Row> = open
        .rows
        .range(at + 1..at + 1 + first.rows.len())
        .cloned()
        .collect();
    let depth = closed.rows.get(at).unwrap().depth;
    for (shown, own) in inside.iter().zip(&first.rows) {
        assert_eq!(shown.depth, own.depth + depth + 1);
        assert_eq!(shown.rev, own.rev, "revisions are the child's");
        if let RowBody::Text(own) = &*own.body
            && own.journal_seq.is_some()
        {
            // a place in the child's journal means nothing in the parent's.
            let mut expected = own.clone();
            expected.journal_seq = None;
            assert_eq!(*shown.body, RowBody::Text(expected));
        } else {
            assert!(Arc::ptr_eq(&shown.body, &own.body), "bodies are shared");
        }
        assert_ne!(shown.id, own.id);
    }
    assert_eq!(ev_live::row::duplicate_id(&open.rows), None);
    // the parent's own rows are what they were, around the child's.
    let mut without = ids(&open.rows);
    without.drain(at + 1..at + 1 + first.rows.len());
    assert_eq!(without, before);
    assert_eq!(texts(&open.rows).iter().filter(|t| *t == "one").count(), 1);

    // successive publications without row edits must leave the displayed
    // tree intact and the next real edit relative to the latest publication.
    let mut last = open;
    for generation in first.generation + 1..=first.generation + 2 {
        let unchanged = snap(&mut child);
        assert_eq!(unchanged.generation, generation);
        assert!(!unchanged.full && unchanged.changes.is_empty());
        parent.child_snapshot(&key, &unchanged);
        let shown = snap(&mut parent);
        assert!(!shown.full && shown.changes.is_empty());
        assert_eq!(shape(&shown.rows), shape(&last.rows));
        last = shown;
    }

    // one event of the child changes the rows by that event, and the
    // published regions cover exactly it.
    child.apply(signals(&number_after(&first, &["two"])));
    let second = snap(&mut child);
    parent.child_snapshot(&key, &second);
    let updated = snap(&mut parent);
    assert!(!updated.full);
    assert_eq!(
        texts(&updated.rows).iter().filter(|t| *t == "two").count(),
        1
    );
    let mut regions = Vec::new();
    updated.changes_since(last.generation, &last.rows, &mut regions);
    let changed: usize = regions.iter().map(|c| c.old.len() + c.new.len()).sum();
    assert!((1..=4).contains(&changed), "{regions:?}");
    for region in &regions {
        assert!(region.new.start > at, "inside the child, after its row");
    }
    // the same regions come from a diff, and the parent's rows before the
    // child are the same allocations.
    let mut diffed = Vec::new();
    updated.rows.diff(&last.rows, Row::same, |c| diffed.push(c));
    assert_eq!(regions, diffed);

    // closing takes the rows out; the child still runs, so it is followed
    // on.
    parent.inline_child(call, false);
    let hidden = snap(&mut parent);
    assert_eq!(ids(&hidden.rows), before);
    assert_eq!(parent.take_actions(), []);
    // once it stops, nothing needs it.
    child.apply(signals(&[raw(
        second.seq + 1,
        "turn.end",
        json!({"id":"ct1","status":"done"}),
    )]));
    let stopped = snap(&mut child);
    assert!(!stopped.running);
    parent.child_snapshot(&key, &stopped);
    assert_eq!(parent.take_actions(), [ChildAction::Release(key)]);
}

/// Events that follow the journal `snap` shows, with the next numbers.
fn number_after(snap: &SessionSnap, steps: &[&str]) -> Vec<Event> {
    steps
        .iter()
        .zip(snap.seq + 1..)
        .map(|(step, seq)| raw(seq, "message", json!({"role":"assistant","text":step})))
        .collect()
}

#[test]
fn a_child_that_is_done_is_released_when_closed() {
    let parent_id = "p";
    let mut parent = folder(parent_id, &parent_events(parent_id, &["call"]));
    let key = SessionKey::new("m", &child_id(parent_id, "call"));
    let call = child_row(&snap(&mut parent), 0);
    let mut events = child_events(&key.id, parent_id, "call", &["one"]);
    events.push(raw(0, "turn.end", json!({"id":"ct1","status":"done"})));
    let mut child = folder(&key.id, &number(events));
    let done = snap(&mut child);
    parent.inline_child(call, true);
    parent.child_snapshot(&key, &done);
    let _ = parent.take_actions();
    snap(&mut parent);
    parent.inline_child(call, false);
    assert_eq!(parent.take_actions(), [ChildAction::Release(key)]);
    assert!(!parent.shows_children());
}

#[test]
fn a_parent_event_before_the_child_moves_the_child_with_its_row() {
    let parent_id = "p";
    let mut events = parent_events(parent_id, &["c1", "c2"]);
    let mut parent = folder(parent_id, &events);
    let key = SessionKey::new("m", &child_id(parent_id, "c2"));
    let call = child_row(&snap(&mut parent), 1);
    let mut child = folder(
        &key.id,
        &child_events(&key.id, parent_id, "c2", &["a", "b"]),
    );
    let shown = snap(&mut child);
    parent.inline_child(call, true);
    let _ = parent.take_actions();
    parent.child_snapshot(&key, &shown);
    let open = snap(&mut parent);

    // the first call's delegation reports a long result: rows are added
    // before the second call's row.
    let long = (0..30)
        .map(|n| format!("line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let update = raw(
        events.len() as u64 + 1,
        "delegation",
        json!({"action":"update","child":child_id(parent_id, "c1"),"status":"running","text":long}),
    );
    events.push(update.clone());
    parent.apply(signals(&[update]));
    let moved = snap(&mut parent);
    assert!(moved.rows.len() > open.rows.len());
    assert!(!moved.full);

    // the combined rows are those a fresh parent builds with the same
    // child open.
    let mut fresh = folder(parent_id, &events);
    let fresh_snap = snap(&mut fresh);
    fresh.inline_child(child_row(&fresh_snap, 1), true);
    let _ = fresh.take_actions();
    fresh.child_snapshot(&key, &shown);
    let fresh_snap = snap(&mut fresh);
    assert_eq!(
        moved
            .rows
            .iter()
            .map(|r| (r.id, r.depth))
            .collect::<Vec<_>>(),
        fresh_snap
            .rows
            .iter()
            .map(|r| (r.id, r.depth))
            .collect::<Vec<_>>()
    );
    assert_eq!(dumped(&moved.rows), dumped(&fresh_snap.rows));
    // and the regions are right: they turn the old rows into the new.
    let mut regions = Vec::new();
    moved.changes_since(open.generation, &open.rows, &mut regions);
    let mut patched: Vec<RowId> = ids(&open.rows);
    let new_ids = ids(&moved.rows);
    for region in regions.iter().rev() {
        patched.splice(
            region.old.clone(),
            new_ids[region.new.clone()].iter().copied(),
        );
    }
    assert_eq!(patched, new_ids);
}

#[test]
fn two_children_with_the_same_raw_ids_do_not_collide() {
    let parent_id = "p";
    let mut parent = folder(parent_id, &parent_events(parent_id, &["c1", "c2"]));
    let opened = snap(&mut parent);
    let (call1, call2) = (child_row(&opened, 0), child_row(&opened, 1));
    let (key1, key2) = (
        SessionKey::new("m", &child_id(parent_id, "c1")),
        SessionKey::new("m", &child_id(parent_id, "c2")),
    );
    // both children are the same journal under the same session id: every
    // row has the same raw id in both.
    let events = child_events("same", parent_id, "x", &["answer"]);
    let mut a = folder("same", &events);
    let mut b = folder("same", &events);
    let (sa, sb) = (snap(&mut a), snap(&mut b));
    assert_eq!(ids(&sa.rows), ids(&sb.rows));
    // the parent has the same session id too.
    assert_eq!(
        ids(&sa.rows).len(),
        HashSet::<RowId>::from_iter(ids(&sa.rows)).len()
    );
    parent.inline_child(call1, true);
    parent.inline_child(call2, true);
    let _ = parent.take_actions();
    parent.child_snapshot(&key1, &sa);
    parent.child_snapshot(&key2, &sb);
    let both = snap(&mut parent);
    assert_eq!(both.rows.len(), opened.rows.len() + 2 * sa.rows.len());
    assert_eq!(ev_live::row::duplicate_id(&both.rows), None);
    // the child's raw ids appear nowhere.
    let raw_ids: HashSet<RowId> = ids(&sa.rows).into_iter().collect();
    assert!(ids(&both.rows).iter().all(|id| !raw_ids.contains(id)));

    // one child changes: only its rows do.
    a.apply(signals(&number_after(&sa, &["more"])));
    parent.child_snapshot(&key1, &snap(&mut a));
    let next = snap(&mut parent);
    assert_eq!(next.rows.len(), both.rows.len() + 1);
    assert_eq!(ev_live::row::duplicate_id(&next.rows), None);
    let mut regions = Vec::new();
    next.changes_since(both.generation, &both.rows, &mut regions);
    let (start, end) = (regions[0].new.start, regions.last().unwrap().new.end);
    assert!(end - start <= 3, "{regions:?}");
}

#[test]
fn a_child_opens_inside_a_child() {
    let (root, mid_call) = ("p", "m1");
    let mut parent = folder(root, &parent_events(root, &[mid_call]));
    let mid_key = SessionKey::new("m", &child_id(root, mid_call));
    let call = child_row(&snap(&mut parent), 0);

    // the middle session delegates too.
    let mut mid_journal = parent_events(&mid_key.id, &["g1"]);
    let grand_key = SessionKey::new("m", &child_id(&mid_key.id, "g1"));
    let mut mid = folder(&mid_key.id, &mid_journal);
    let mid_first = snap(&mut mid);
    parent.inline_child(call, true);
    let _ = parent.take_actions();
    parent.child_snapshot(&mid_key, &mid_first);
    let one_level = snap(&mut parent);
    let nested = one_level
        .rows
        .iter()
        .filter(|r| matches!(&*r.body, RowBody::Child(_)))
        .nth(1)
        .expect("the middle session's own Child row, inside the parent's rows");
    assert!(nested.depth > one_level.rows.iter().find(|r| r.id == call).unwrap().depth);

    // opening it, by the id the parent's snapshot shows, asks the middle
    // session, by its own id of the row.
    parent.inline_child(nested.id, true);
    let actions = parent.take_actions();
    let own = child_row(&mid_first, 0);
    assert_eq!(
        actions,
        [ChildAction::Forward {
            session: mid_key.clone(),
            call: own,
            open: true
        }]
    );
    mid.inline_child(own, true);
    assert_eq!(mid.take_actions(), [ChildAction::Follow(grand_key.clone())]);
    let mut grand = folder(
        &grand_key.id,
        &child_events(&grand_key.id, &mid_key.id, "g1", &["deep"]),
    );
    mid.child_snapshot(&grand_key, &snap(&mut grand));
    let mid_open = snap(&mut mid);
    assert!(mid_open.rows.len() > mid_first.rows.len());
    parent.child_snapshot(&mid_key, &mid_open);
    let two_levels = snap(&mut parent);
    assert_eq!(
        two_levels.rows.len(),
        one_level.rows.len() + (mid_open.rows.len() - mid_first.rows.len())
    );
    assert_eq!(
        texts(&two_levels.rows)
            .iter()
            .filter(|t| *t == "deep")
            .count(),
        1
    );
    assert_eq!(ev_live::row::duplicate_id(&two_levels.rows), None);
    // the grandchild's rows are deeper than the middle child's.
    let deep = two_levels
        .rows
        .iter()
        .find(|r| matches!(&*r.body, RowBody::Text(b) if &*b.text == "deep"))
        .unwrap();
    assert!(deep.depth > nested.depth);

    // an update deep inside costs a region deep inside.
    let grand_now = snap(&mut grand);
    grand.apply(signals(&number_after(&grand_now, &["deeper"])));
    mid.child_snapshot(&grand_key, &snap(&mut grand));
    let mid_next = snap(&mut mid);
    parent.child_snapshot(&mid_key, &mid_next);
    let three = snap(&mut parent);
    assert_eq!(three.rows.len(), two_levels.rows.len() + 1);
    mid_journal.clear();
}

#[test]
fn a_reset_of_the_parent_keeps_its_open_child() {
    let parent_id = "p";
    let events = parent_events(parent_id, &["call"]);
    let mut parent = folder(parent_id, &events);
    let key = SessionKey::new("m", &child_id(parent_id, "call"));
    let call = child_row(&snap(&mut parent), 0);
    let mut child = folder(&key.id, &child_events(&key.id, parent_id, "call", &["one"]));
    let shown = snap(&mut child);
    parent.inline_child(call, true);
    let _ = parent.take_actions();
    parent.child_snapshot(&key, &shown);
    let open = snap(&mut parent);

    // the server no longer has our events: a reset, and a replay.
    parent.apply(vec![Signal::Reset]);
    let replaying = snap(&mut parent);
    assert_eq!(
        ids(&replaying.rows),
        ids(&open.rows),
        "the rows stay while it replays"
    );
    // the replay shows part of the journal first, without the call.
    parent.apply(signals(&events[..2]));
    let partial = snap(&mut parent);
    assert!(!partial.rows.iter().any(|r| r.id == call));
    assert!(parent.take_actions().is_empty(), "the follow is held");
    // then the rest: the child's rows are back under their row.
    parent.apply(signals(&events[2..]));
    let again = snap(&mut parent);
    assert_eq!(ids(&again.rows), ids(&open.rows));
    assert_eq!(
        shape(&again.rows)
            .iter()
            .map(|(id, depth, _)| (*id, *depth))
            .collect::<Vec<_>>(),
        shape(&open.rows)
            .iter()
            .map(|(id, depth, _)| (*id, *depth))
            .collect::<Vec<_>>()
    );
    assert!(again.reset_epoch > open.reset_epoch);
    // and the child still updates it.
    child.apply(signals(&number_after(&shown, &["two"])));
    parent.child_snapshot(&key, &snap(&mut child));
    assert_eq!(
        texts(&snap(&mut parent).rows)
            .iter()
            .filter(|t| *t == "two")
            .count(),
        1
    );
}

fn fixture(name: &str) -> Vec<Event> {
    let path = format!(
        "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{path}: {e}"))
        .lines()
        .map(|line| serde_json::from_str(line).expect("event"))
        .collect()
}

/// The rows of a recorded parent session with the recorded child session
/// open under its call, read against the two journals:
/// `tests/golden/inline.txt`. `EV_LIVE_BLESS=1` rewrites it.
#[test]
fn golden_of_a_recorded_child_inside_its_parent() {
    let mut parent = Folder::for_session(&SessionKey::new("xps", "parent"), "".into());
    parent.apply(signals(&fixture("subagent")));
    let closed = snap(&mut parent);
    let call = child_row(&closed, 0);
    let mut child = Folder::for_session(&SessionKey::new("xps", "child"), "".into());
    child.apply(signals(&fixture("child")));
    let shown = snap(&mut child);
    parent.inline_child(call, true);
    let actions = parent.take_actions();
    assert_eq!(actions.len(), 1);
    let ChildAction::Follow(key) = &actions[0] else {
        panic!("{actions:?}");
    };
    parent.child_snapshot(key, &shown);
    let open = snap(&mut parent);
    assert_eq!(open.rows.len(), closed.rows.len() + shown.rows.len());
    let got = dumped(&open.rows);
    let path = format!("{}/tests/golden/inline.txt", env!("CARGO_MANIFEST_DIR"));
    if std::env::var_os("EV_LIVE_BLESS").is_some() {
        std::fs::write(&path, &got).expect("write the golden");
    }
    let want = std::fs::read_to_string(&path).expect("the golden");
    assert_eq!(got, want, "re-bless with EV_LIVE_BLESS=1 and read the diff");
}

#[test]
fn releasing_the_parent_releases_every_child() {
    let parent_id = "p";
    let mut parent = folder(parent_id, &parent_events(parent_id, &["c1", "c2"]));
    let opened = snap(&mut parent);
    parent.inline_child(child_row(&opened, 0), true);
    parent.inline_child(child_row(&opened, 1), true);
    assert_eq!(parent.take_actions().len(), 2);
    parent.release_children();
    assert_eq!(parent.take_actions().len(), 2);
    assert_eq!(ids(&snap(&mut parent).rows), ids(&opened.rows));
    // a call that names no Child row changes nothing.
    parent.inline_child(RowId(7), true);
    assert_eq!(parent.take_actions(), []);
}

#[test]
fn child_snapshots_follow_the_first_slot_in_current_row_order() {
    let prefix = parent_events("p", &[]);
    let key = SessionKey::new("m", "shared");
    // distinct call rows may follow the same session. put both near the
    // tail so repeated deliveries exercise the indexed path as well.
    let calls = |reverse| {
        let mut calls: Vec<_> = (0..64).map(|i| json!({"id":format!("pad{i}"),"name":"subagent","arguments":{"session":format!("other{i}")}})).collect();
        let pair = if reverse { ["b", "a"] } else { ["a", "b"] };
        for (i, id) in pair.into_iter().enumerate() {
            calls.insert(
                if reverse { 32 + i } else { 64 + i },
                json!({"id":id,"name":"subagent","arguments":{"session":"shared"}}),
            );
        }
        raw(3, "message", json!({"role":"assistant","tool_calls":calls}))
    };
    let mut parent = folder("p", &prefix);
    parent.apply(signals(&[calls(false)]));
    let closed = snap(&mut parent);
    let rows: Vec<_> = closed
        .rows
        .iter()
        .filter(|r| matches!(&*r.body, RowBody::Child(_)))
        .map(|r| r.id)
        .collect();
    assert_eq!(rows.len(), 66);
    let (a, b) = (rows[64], rows[65]);
    assert_ne!(a, b);
    for &call in rows.iter().rev() {
        parent.inline_child(call, true);
    }
    assert_eq!(parent.take_actions().len(), rows.len());
    let mut child = folder("shared", &child_events("shared", "p", "a", &[]));
    let latest = snap(&mut child);
    let deliver = |p: &mut Folder, s: &Arc<SessionSnap>| {
        for _ in 0..32 {
            p.child_snapshot(&key, s);
        }
    };
    let owner = |p: &mut Folder, marker: &str| {
        let shown = snap(p);
        let mut call = None;
        let mut hits = Vec::new();
        for row in &shown.rows {
            match &*row.body {
                RowBody::Child(_) => call = Some(row.id),
                RowBody::Text(t) if &*t.text == marker => hits.push(call.unwrap()),
                _ => {}
            }
        }
        assert_eq!(hits.len(), 1, "{marker}");
        hits[0]
    };
    deliver(&mut parent, &latest);
    assert_eq!(owner(&mut parent, "the child's task"), a);
    parent.inline_child(a, false);
    assert!(parent.take_actions().is_empty());
    drop(snap(&mut parent));
    child.apply(signals(&number_after(&latest, &["while closed"])));
    let updated = snap(&mut child);
    deliver(&mut parent, &updated);
    assert!(!parent.has_pending());
    parent.inline_child(a, true);
    assert_eq!(owner(&mut parent, "while closed"), a);

    parent.apply([Signal::Reset]);
    assert_eq!(owner(&mut parent, "while closed"), a);
    parent.apply(signals(&prefix));
    assert!(
        !snap(&mut parent)
            .rows
            .iter()
            .any(|r| r.id == a || r.id == b)
    );
    parent.apply(signals(&[calls(true)]));
    let replayed = snap(&mut parent);
    assert_eq!((child_row(&replayed, 32), child_row(&replayed, 33)), (b, a));
    child.apply(signals(&number_after(&updated, &["after reorder"])));
    let moved = snap(&mut child);
    deliver(&mut parent, &moved);
    assert_eq!(owner(&mut parent, "after reorder"), b);

    // a closed running first slot consumes the final delivery, then
    // the next delivery belongs to the duplicate which shifted into it.
    parent.inline_child(b, false);
    let mut done = snap(&mut child);
    Arc::get_mut(&mut done).unwrap().running = false;
    parent.child_snapshot(&key, &done);
    assert_eq!(parent.take_actions(), [ChildAction::Release(key.clone())]);
    deliver(&mut parent, &done);
    assert_eq!(owner(&mut parent, "after reorder"), a);
    parent.inline_child(a, false);
    assert_eq!(parent.take_actions(), [ChildAction::Release(key.clone())]);
    parent.inline_child(b, true);
    deliver(&mut parent, &done);
    assert_eq!(owner(&mut parent, "after reorder"), b);
    parent.release_children();
    drop(snap(&mut parent));
    parent.child_snapshot(&key, &done);
    assert!(!parent.has_pending());
}
