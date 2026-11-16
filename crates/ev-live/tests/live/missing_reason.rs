//! missing is a connection state with an optional original refusal, never a close.

use std::sync::Arc;
use std::time::Duration;

use ev_live::{Folder, SessionSnap, Signal, Status, status::Tone};
use serde_json::json;

fn initial(closed: bool) -> Folder {
    let mut folder = Folder::new("0123456789abcdef0123456789abcdef".into());
    let mut values = vec![
        json!({"seq":1,"time":"2026-10-18T10:00:00Z","type":"session",
        "session":{"id":"0123456789abcdef0123456789abcdef","cwd":"/w","settings":{"model":"m","permissions":"ask"}}}),
    ];
    if closed {
        values.push(json!({"seq":2,"time":"2026-10-18T10:00:01Z","type":"close"}));
    }
    let mut state = ev_protocol::State::default();
    for value in &values {
        state
            .apply(&serde_json::from_value(value.clone()).expect("event"))
            .expect("admitted");
    }
    folder.apply([Signal::Connected]);
    folder.apply(
        values
            .into_iter()
            .map(|value| Signal::Event(Box::new(serde_json::from_value(value).expect("event")))),
    );
    folder.apply([live()]);
    folder
}

fn live() -> Signal {
    Signal::Event(Box::new(
        serde_json::from_value(
            json!({"seq":0,"time":"2026-10-18T10:00:03Z","type":"live","live":{}}),
        )
        .expect("live"),
    ))
}

fn snap(folder: &mut Folder) -> SessionSnap {
    folder.snapshot(Duration::ZERO)
}

#[test]
fn reason_changes_are_urgent_and_keep_open_and_closed_journal_facts() {
    for closed in [false, true] {
        let mut folder = initial(closed);
        let before = snap(&mut folder);
        let first: Arc<str> = "first refusal (404)".into();
        folder.apply([Signal::MissingReason(Arc::clone(&first))]);
        assert!(folder.urgent());
        let one = snap(&mut folder);
        let Status::MissingReason(why) = &one.status else {
            panic!("reason missing");
        };
        assert!(Arc::ptr_eq(why, &first));
        folder.apply([Signal::MissingReason("changed refusal (404)".into())]);
        assert!(folder.urgent());
        let two = snap(&mut folder);
        assert!(Arc::ptr_eq(&one.facts, &two.facts));
        assert!(Arc::ptr_eq(&one.activity, &two.activity));
        assert_eq!(
            (two.closed, two.seq, two.reset_epoch),
            (closed, before.seq, before.reset_epoch)
        );
        assert!(two.rows.iter().zip(&before.rows).all(|(a, b)| a.same(b)));
        assert_eq!(two.rows.len(), before.rows.len());
        let line =
            two.state_line(chrono::DateTime::parse_from_rfc3339("2026-10-18T10:00:04Z").unwrap());
        assert_eq!(
            (line.tone, line.word, line.detail.as_str()),
            (Tone::Failed, "Stopped", "changed refusal (404)")
        );
    }
}

#[test]
fn legacy_missing_is_stopped_without_an_invented_reason_and_transitions_clear_reasons() {
    for closed in [false, true] {
        let mut folder = initial(closed);
        let now = chrono::DateTime::parse_from_rfc3339("2026-10-18T10:00:04Z").unwrap();
        folder.apply([
            Signal::MissingReason("old refusal (404)".into()),
            Signal::Missing,
        ]);
        let missing = snap(&mut folder);
        let line = missing.state_line(now);
        assert_eq!(
            (line.tone, line.word, line.detail.as_str()),
            (Tone::Failed, "Stopped", "")
        );
        assert_eq!(missing.closed, closed);
        folder.apply([
            Signal::MissingReason("old refusal (404)".into()),
            Signal::Connected,
        ]);
        let connected = snap(&mut folder);
        assert_eq!(connected.status, Status::Replaying);
        assert_eq!(connected.state_line(now).detail, "");
        assert_eq!(connected.closed, closed);
        folder.apply([Signal::MissingReason("old refusal (404)".into()), live()]);
        let recovered = snap(&mut folder);
        assert_eq!(recovered.status, Status::Live);
        assert_eq!(recovered.closed, closed);
        if closed {
            assert_eq!(recovered.state_line(now).word, "Archived");
        }
        folder.apply([
            Signal::MissingReason("old refusal (404)".into()),
            Signal::Reset,
        ]);
        let reset = snap(&mut folder);
        assert_eq!(reset.status, Status::Replaying);
        assert_eq!(reset.state_line(now).detail, "");
    }
}

#[test]
fn a_reason_keeps_its_full_unicode_and_multiline_text() {
    let mut folder = initial(false);
    let why: Arc<str> = format!("session introuvable\n{}", "réessayer 漢字 ".repeat(1024)).into();
    folder.apply([Signal::MissingReason(Arc::clone(&why))]);
    let snapshot = snap(&mut folder);
    let line =
        snapshot.state_line(chrono::DateTime::parse_from_rfc3339("2026-10-18T10:00:04Z").unwrap());
    assert_eq!(line.detail.as_str(), &*why);
}
