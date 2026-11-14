//! Rows from real journals: the fixtures of `ev-protocol`, folded the way
//! a follow folds them.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use ev_live::{Folder, Row, RowBody, SessionSnap, Signal, ToolState, Tree};
use ev_protocol::Event;
use serde_json::json;

fn fixtures_dir() -> String {
    format!(
        "{}/../ev-protocol/tests/fixtures",
        env!("CARGO_MANIFEST_DIR")
    )
}

fn load(name: &str) -> Vec<Event> {
    let path = format!("{}/{name}.jsonl", fixtures_dir());
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{path}: {e}"))
        .lines()
        .map(|line| serde_json::from_str(line).expect("a fixture line is an event"))
        .collect()
}

fn fixture_names() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(fixtures_dir())
        .expect("fixtures")
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            name.strip_suffix(".jsonl").map(str::to_owned)
        })
        .collect();
    names.sort();
    assert!(names.len() >= 15, "found the fixtures: {names:?}");
    names
}

fn event(value: serde_json::Value) -> Signal {
    Signal::Event(Box::new(serde_json::from_value(value).expect("an event")))
}

fn signals(events: &[Event]) -> Vec<Signal> {
    events
        .iter()
        .map(|e| Signal::Event(Box::new(e.clone())))
        .collect()
}

fn fold_at_once(events: &[Event]) -> SessionSnap {
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(events));
    folder.snapshot(Duration::ZERO)
}

/// One letter per row: T turn start, U user, A assistant, K thinking,
/// X tool, S stream, E turn end, N note, G setup.
fn shape(rows: &Tree<Row>) -> String {
    rows.iter()
        .map(|row| match &*row.body {
            RowBody::Setup { .. } => 'G',
            RowBody::TurnStart { .. } => 'T',
            RowBody::User { .. } => 'U',
            RowBody::Assistant { .. } => 'A',
            RowBody::Thinking { .. } => 'K',
            RowBody::Tool { .. } => 'X',
            RowBody::Stream { .. } => 'S',
            RowBody::TurnEnd { .. } => 'E',
            RowBody::Note { .. } => 'N',
        })
        .collect()
}

fn row(snap: &SessionSnap, at: usize) -> &Row {
    snap.rows.get(at).expect("row")
}

#[test]
fn a_multi_turn_journal_becomes_its_rows() {
    let snap = fold_at_once(&load("multiturn"));
    assert_eq!(shape(&snap.rows), "TUXXUXAETUXXAETUXXAXXXAEN");
    assert_eq!(snap.seq, 40);
    assert_eq!(snap.events, 40);
    assert!(!snap.running, "every turn ended");
    assert!(snap.title.starts_with("Run the tests in this module"));
    let turns: Vec<u32> = snap
        .rows
        .iter()
        .filter_map(|r| match &*r.body {
            RowBody::TurnStart { turn } => Some(*turn),
            _ => None,
        })
        .collect();
    assert_eq!(turns, [1, 2, 3]);
    let RowBody::TurnEnd { status } = &*row(&snap, 7).body else {
        panic!("turn end");
    };
    assert_eq!(&**status, "done");
}

#[test]
fn a_tool_call_carries_its_result() {
    let snap = fold_at_once(&load("shell"));
    assert_eq!(shape(&snap.rows), "TUXAXAE");
    let tools: Vec<&RowBody> = snap
        .rows
        .iter()
        .map(|r| &*r.body)
        .filter(|b| matches!(b, RowBody::Tool { .. }))
        .collect();
    let RowBody::Tool {
        name,
        summary,
        state,
        output,
    } = tools[0]
    else {
        panic!("tool");
    };
    assert_eq!(&**name, "shell");
    assert_eq!(&**summary, "pwd; command -v luna || true; ls -a");
    assert_eq!(*state, ToolState::Done);
    assert!(
        output
            .as_deref()
            .is_some_and(|o| o.contains(".golangci.yml"))
    );
}

#[test]
fn an_approval_and_a_subagent_show_as_rows() {
    let snap = fold_at_once(&load("approval"));
    assert_eq!(shape(&snap.rows), "TUXNAE");
    let RowBody::Note { text } = &*row(&snap, 3).body else {
        panic!("approval note");
    };
    assert_eq!(&**text, "approval: subagent approved");
    let RowBody::Tool {
        name,
        state,
        output,
        ..
    } = &*row(&snap, 2).body
    else {
        panic!("subagent call");
    };
    assert_eq!((&**name, *state), ("subagent", ToolState::Done));
    assert!(
        output
            .as_deref()
            .is_some_and(|o| o.contains("c3a1ab727d78"))
    );

    let snap = fold_at_once(&load("subagent"));
    assert_eq!(shape(&snap.rows), "TUXXAE");
    let RowBody::Tool { name, summary, .. } = &*row(&snap, 3).body else {
        panic!("subagent call");
    };
    assert_eq!(&**name, "subagent");
    assert!(summary.contains("xps"), "{summary}");
}

#[test]
fn ids_are_unique_in_every_fixture() {
    for name in fixture_names() {
        let snap = fold_at_once(&load(&name));
        let ids: HashSet<_> = snap.rows.iter().map(|r| r.id).collect();
        assert_eq!(ids.len(), snap.rows.len(), "{name}: duplicate row id");
        assert!(!snap.rows.is_empty(), "{name}: no rows");
    }
}

fn same_content(a: &SessionSnap, b: &SessionSnap, name: &str) {
    assert_eq!(a.rows.len(), b.rows.len(), "{name}: row count");
    for (at, (x, y)) in a.rows.iter().zip(b.rows.iter()).enumerate() {
        // revs differ where a row was built in steps: that is their use.
        assert_eq!((x.id, x.depth), (y.id, y.depth), "{name}: row {at}");
        assert_eq!(x.body, y.body, "{name}: row {at} body");
    }
    assert_eq!(
        (a.seq, a.events, a.running),
        (b.seq, b.events, b.running),
        "{name}"
    );
    assert_eq!(a.title, b.title, "{name}");
}

#[test]
fn one_batch_and_event_by_event_give_equal_rows() {
    for name in fixture_names() {
        let events = load(&name);
        let whole = fold_at_once(&events);
        let mut folder = Folder::new(Arc::from("s"));
        let mut last = folder.snapshot(Duration::ZERO);
        for e in &events {
            folder.apply(signals(std::slice::from_ref(e)));
            last = folder.snapshot(Duration::ZERO);
        }
        same_content(&whole, &last, &name);
        // and in uneven batches.
        let mut folder = Folder::new(Arc::from("s"));
        for chunk in events.chunks(3) {
            folder.apply(signals(chunk));
            last = folder.snapshot(Duration::ZERO);
        }
        same_content(&whole, &last, &name);
    }
}

#[test]
fn consecutive_snapshots_differ_only_in_the_open_turn() {
    for name in fixture_names() {
        let mut folder = Folder::new(Arc::from("s"));
        let mut previous = folder.snapshot(Duration::ZERO);
        for e in load(&name) {
            folder.apply(vec![Signal::Event(Box::new(e))]);
            let next = folder.snapshot(Duration::ZERO);
            // rows from the last turn start of the previous snapshot may
            // change; nothing before it may.
            let open_from = (0..previous.rows.len())
                .rev()
                .find(|&at| matches!(&*row(&previous, at).body, RowBody::TurnStart { .. }))
                .unwrap_or(0);
            let mut regions = Vec::new();
            next.rows
                .diff(&previous.rows, Row::same, |c| regions.push(c));
            for region in &regions {
                assert!(
                    region.old.start >= open_from,
                    "{name}: change {region:?} reaches before the open turn at {open_from}"
                );
            }
            for at in 0..open_from {
                assert!(
                    row(&previous, at).same(row(&next, at)),
                    "{name}: row {at} was rebuilt"
                );
            }
            previous = next;
        }
    }
}

/// The first four events of a journal: session, input, turn start, prompt.
fn opening() -> Vec<Event> {
    load("multiturn")[..4].to_vec()
}

fn text_frame(offset: usize, delta: &str) -> Signal {
    event(
        json!({"seq": 0, "time": "2026-10-18T22:21:56.587848+02:00", "type": "text",
        "text": {"turn": "t", "offset": offset, "delta": delta}}),
    )
}

fn assistant(seq: u64, text: &str) -> Signal {
    event(
        json!({"seq": seq, "time": "2026-10-18T22:21:57.000000+02:00", "type": "message",
        "message": {"role": "assistant", "text": text}}),
    )
}

#[test]
fn the_stream_tail_grows_and_the_recorded_message_takes_its_id() {
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&opening()));
    let base = folder.snapshot(Duration::ZERO);
    assert_eq!(shape(&base.rows), "TU");

    folder.apply(vec![text_frame(0, "Hello")]);
    let first = folder.snapshot(Duration::ZERO);
    assert_eq!(shape(&first.rows), "TUS");
    let tail = row(&first, 2).clone();
    folder.apply(vec![text_frame(5, ", world")]);
    let grown = folder.snapshot(Duration::ZERO);
    let RowBody::Stream { text } = &*row(&grown, 2).body else {
        panic!("stream tail");
    };
    assert_eq!(&**text, "Hello, world");
    assert_eq!(
        row(&grown, 2).id,
        tail.id,
        "the tail keeps its id as it grows"
    );
    assert_eq!(
        row(&grown, 2).rev,
        tail.rev + 1,
        "growth raises the revision"
    );
    assert!(
        row(&grown, 1).same(row(&first, 1)),
        "earlier rows are untouched"
    );

    // an idle snapshot rebuilds nothing.
    let again = folder.snapshot(Duration::ZERO);
    assert!(row(&again, 2).same(row(&grown, 2)));

    folder.apply(vec![assistant(5, "Hello, world!")]);
    let done = folder.snapshot(Duration::ZERO);
    assert_eq!(shape(&done.rows), "TUA", "the stream is gone");
    let message = row(&done, 2);
    assert_eq!(
        message.id, tail.id,
        "the recorded message replaces the tail"
    );
    assert!(message.rev > row(&grown, 2).rev);
    let RowBody::Assistant { text } = &*message.body else {
        panic!("assistant");
    };
    assert_eq!(&**text, "Hello, world!");

    let mut regions = Vec::new();
    done.rows.diff(&grown.rows, Row::same, |c| regions.push(c));
    assert_eq!(regions.len(), 1);
    assert_eq!(regions[0].new, 2..3);
}

#[test]
fn a_tool_result_raises_only_its_own_row() {
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&opening()));
    folder.apply(vec![event(
        json!({"seq": 5, "time": "2026-10-18T22:21:57.000000+02:00",
        "type": "message", "message": {"role": "assistant", "tool_calls": [
            {"id": "c1", "name": "shell", "arguments": {"command": "ls"}}]}}),
    )]);
    let running = folder.snapshot(Duration::ZERO);
    assert_eq!(shape(&running.rows), "TUX");
    let RowBody::Tool { state, output, .. } = &*row(&running, 2).body else {
        panic!("tool");
    };
    assert_eq!((*state, output.is_none()), (ToolState::Running, true));

    folder.apply(vec![event(
        json!({"seq": 6, "time": "2026-10-18T22:21:58.000000+02:00",
        "type": "message", "message": {"role": "tool", "tool_call_id": "c1", "text": "a\nb"}}),
    )]);
    let done = folder.snapshot(Duration::ZERO);
    let (before, after) = (row(&running, 2), row(&done, 2));
    assert_eq!(before.id, after.id, "a result does not change the id");
    assert_eq!(after.rev, before.rev + 1);
    let RowBody::Tool {
        name,
        state,
        output,
        ..
    } = &*after.body
    else {
        panic!("tool");
    };
    assert_eq!((&**name, *state), ("shell", ToolState::Done));
    assert_eq!(output.as_deref(), Some("a\nb"));
    assert!(row(&running, 1).same(row(&done, 1)));
    let RowBody::Tool { name: old_name, .. } = &*before.body else {
        panic!("tool");
    };
    assert!(
        Arc::ptr_eq(name, old_name),
        "the name is not allocated again"
    );
}

#[test]
fn unchanged_rows_keep_their_text_allocation() {
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&load("multiturn")[..14]));
    let first = folder.snapshot(Duration::ZERO);
    folder.apply(signals(&load("multiturn")[14..16]));
    let second = folder.snapshot(Duration::ZERO);
    for at in 0..first.rows.len() - 1 {
        assert!(row(&first, at).same(row(&second, at)), "row {at}");
    }
}

#[test]
fn a_reset_starts_the_rows_over_once_the_replay_shows() {
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&load("multiturn")));
    let before = folder.snapshot(Duration::ZERO);
    assert!(before.rows.len() > 20);
    folder.apply(vec![Signal::Reset]);
    // no empty feed between the reset and the replay.
    let held = folder.snapshot(Duration::ZERO);
    assert_eq!(held.rows.len(), before.rows.len());
    assert_eq!(held.status, ev_live::Status::Replaying);
    folder.apply(signals(&load("shell")));
    let replayed = folder.snapshot(Duration::ZERO);
    assert_eq!(shape(&replayed.rows), "TUXAXAE");
    assert_eq!((replayed.seq, replayed.events), (10, 10));
}
