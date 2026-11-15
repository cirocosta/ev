//! `SessionSnap::latest_user_row`: the first row of the newest user
//! message, kept as the rows derive so that the application places the
//! reader without walking the feed.

use std::sync::Arc;
use std::time::Duration;

use ev_live::{Folder, Row, RowBody, RowId, SessionSnap, Signal, Status};
use ev_protocol::{Entry, Event, Item, Transcript};
use serde_json::{Value, json};

fn read(path: &str) -> Vec<Event> {
    std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{path}: {e}"))
        .lines()
        .map(|line| serde_json::from_str(line).expect("a fixture line is an event"))
        .collect()
}

/// Every fixture of the protocol and of this crate.
fn journals() -> Vec<(String, Vec<Event>)> {
    let root = env!("CARGO_MANIFEST_DIR");
    let mut found = Vec::new();
    for dir in [
        format!("{root}/../ev-protocol/tests/fixtures"),
        format!("{root}/tests/fixtures"),
    ] {
        for entry in std::fs::read_dir(dir).expect("fixtures") {
            let path = entry.expect("entry").path();
            if path.extension().is_some_and(|e| e == "jsonl") {
                let name = path
                    .file_stem()
                    .expect("a name")
                    .to_string_lossy()
                    .to_string();
                found.push((name, read(&path.display().to_string())));
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

fn signal(event: &Event) -> Vec<Signal> {
    vec![Signal::Event(Box::new(event.clone()))]
}

fn snap(folder: &mut Folder) -> SessionSnap {
    folder.snapshot(Duration::ZERO)
}

fn at(snap: &SessionSnap, id: RowId) -> usize {
    snap.rows
        .iter()
        .position(|row| row.id == id)
        .expect("the row exists")
}

/// What the newest user message that has rows says first: its text, or
/// the name of its first attachment.
fn newest_user(events: &[Event]) -> Option<(String, bool)> {
    let transcript = Transcript::from_events(events);
    transcript
        .entries
        .iter()
        .flat_map(|entry| match entry {
            Entry::Turn(turn) => turn.items.iter().collect::<Vec<_>>(),
            _ => Vec::new(),
        })
        .filter_map(|item| match item {
            Item::User {
                text, attachments, ..
            } => {
                if text.is_empty() {
                    attachments.first().map(|a| (a.name.clone(), true))
                } else {
                    Some((text.clone(), false))
                }
            }
            _ => None,
        })
        .next_back()
}

#[test]
fn it_is_the_first_row_of_the_newest_user_message_in_every_fixture() {
    for (name, events) in journals() {
        let mut folder = Folder::new(Arc::from("s"));
        for (seen, event) in events.iter().enumerate() {
            folder.apply(signal(event));
            let now = snap(&mut folder);
            let expected = newest_user(&events[..=seen]);
            let Some(id) = now.latest_user_row else {
                assert!(expected.is_none(), "{name} at {seen}: a user message shows");
                continue;
            };
            let (first, attachment) = expected.expect("a user message");
            let row = now.rows.get(at(&now, id)).expect("a row");
            match &*row.body {
                RowBody::Text(block) if !attachment => {
                    assert!(
                        first
                            .trim_start()
                            .starts_with(block.text.lines().next().unwrap_or("")),
                        "{name} at {seen}: {first:?} does not start with {:?}",
                        block.text
                    );
                }
                RowBody::Attachments(a) if attachment => {
                    assert_eq!(a.items[0].name.as_ref(), first, "{name} at {seen}");
                }
                other => panic!("{name} at {seen}: the first row is {other:?}"),
            }
        }
    }
}

/// A newest user message is the one the rows end with: no user row comes
/// after the row `latest_user_row` names, and the row before it is not
/// the same message's.
#[test]
fn nothing_user_comes_after_it() {
    for (name, events) in journals() {
        let mut folder = Folder::new(Arc::from("s"));
        folder.apply(events.iter().flat_map(signal).collect::<Vec<_>>());
        let end = snap(&mut folder);
        let Some(id) = end.latest_user_row else {
            continue;
        };
        let from = at(&end, id);
        let rows: Vec<&Row> = end.rows.iter().collect();
        let own = rows[from..]
            .iter()
            .take_while(
                |r| matches!(&*r.body, RowBody::Text(b) if b.role == ev_live::row::Role::User),
            )
            .count()
            .max(1);
        for row in &rows[from + own..] {
            assert!(
                !matches!(&*row.body, RowBody::Text(b) if b.role == ev_live::row::Role::User),
                "{name}: a user row after the newest message"
            );
        }
    }
}

fn push(folder: &mut Folder, seq: u64, kind: &str, payload: &Value) {
    let mut event =
        json!({"seq": seq, "time": format!("2026-11-01T12:00:{:02}Z", seq % 60), "type": kind});
    event[kind.replace('.', "_")] = payload.clone();
    folder.apply(vec![Signal::Event(Box::new(
        serde_json::from_value(event).expect("event"),
    ))]);
}

#[test]
fn it_survives_rows_moving_under_groups_and_follows_a_newer_message() {
    let mut folder = Folder::new(Arc::from("s"));
    push(&mut folder, 1, "session", &json!({"id": "s", "cwd": "/w"}));
    push(&mut folder, 2, "turn.start", &json!({"id": "t1"}));
    push(
        &mut folder,
        3,
        "message",
        &json!({"role": "user", "text": "first", "input": ""}),
    );
    let opened = snap(&mut folder);
    let first = opened.latest_user_row.expect("the prompt");
    let first_at = at(&opened, first);

    // calls that form a group, grow it, and an answer: the rows after the
    // message move, the message's row and the field do not.
    let mut seq = 3;
    for n in 0..4 {
        seq += 1;
        push(
            &mut folder,
            seq,
            "message",
            &json!({"role": "assistant", "tool_calls": [{"id": format!("c{n}"), "name": "shell", "arguments": {"command": format!("echo {n}")}}]}),
        );
        seq += 1;
        push(
            &mut folder,
            seq,
            "message",
            &json!({"role": "tool", "tool_call_id": format!("c{n}"), "text": "ok"}),
        );
        let now = snap(&mut folder);
        assert_eq!(now.latest_user_row, Some(first));
        assert_eq!(
            at(&now, first),
            first_at,
            "the message's row is where it was"
        );
    }

    // a message inside the turn (a steer) is the newest from then on.
    seq += 1;
    push(
        &mut folder,
        seq,
        "message",
        &json!({"role": "user", "text": "steer\nsecond line", "input": ""}),
    );
    let steered = snap(&mut folder);
    let second = steered.latest_user_row.expect("the steer");
    assert_ne!(second, first);
    assert!(at(&steered, second) > at(&steered, first));
    // the first of its two rows, if the text makes two.
    assert!(matches!(
        &*steered.rows.get(at(&steered, second)).expect("row").body,
        RowBody::Text(block) if block.text.starts_with("steer")
    ));

    // more calls after it move nothing of it.
    seq += 1;
    push(
        &mut folder,
        seq,
        "message",
        &json!({"role": "assistant", "tool_calls": [{"id": "z", "name": "shell", "arguments": {"command": "ls"}}]}),
    );
    let later = snap(&mut folder);
    assert_eq!(later.latest_user_row, Some(second));
}

#[test]
fn it_resets_with_the_rows() {
    let mut folder = Folder::new(Arc::from("s"));
    let root = env!("CARGO_MANIFEST_DIR");
    let journal = read(&format!(
        "{root}/../ev-protocol/tests/fixtures/multiturn.jsonl"
    ));
    folder.apply(journal.iter().flat_map(signal).collect::<Vec<_>>());
    let before = snap(&mut folder);
    assert!(before.latest_user_row.is_some());

    // a reset keeps showing the old rows, and the id that places them.
    folder.apply(vec![Signal::Reset]);
    let held = snap(&mut folder);
    assert_eq!(held.status, Status::Replaying);
    assert_eq!(held.latest_user_row, before.latest_user_row);

    // the replay shows a session with no message yet: nothing to place.
    push(&mut folder, 1, "session", &json!({"id": "s", "cwd": "/w"}));
    let fresh = snap(&mut folder);
    assert_eq!(fresh.latest_user_row, None);

    // and then its first message.
    push(&mut folder, 2, "turn.start", &json!({"id": "t1"}));
    push(
        &mut folder,
        3,
        "message",
        &json!({"role": "user", "text": "again", "input": ""}),
    );
    let again = snap(&mut folder);
    assert!(again.latest_user_row.is_some());
    assert_ne!(again.latest_user_row, before.latest_user_row);
}
