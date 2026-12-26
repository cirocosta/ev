//! A session with sources from its first event to its first turn: the
//! message it was started with and the line under it keep their places,
//! and folding one event at a time gives the rows of folding all at once.

use std::sync::Arc;
use std::time::Duration;

use ev_live::row::{Row, RowBody, SetupState};
use ev_live::{Fold, Folder, SessionSnap, Signal, Tree};
use serde_json::{Value, json};

fn event(seq: usize, kind: &str, payload: &Value) -> Signal {
    let time = format!("2026-12-21T14:41:{:02}Z", 10 + seq);
    let value = json!({"seq": seq, "time": time, "type": kind, kind.replace('.', "_"): payload});
    Signal::Event(Box::new(serde_json::from_value(value).expect("an event")))
}

fn journal(rest: &[(&str, Value)]) -> Vec<Signal> {
    let source = json!({"name":"ev","repository":"https://github.com/a/ev","branch":"main"});
    let header = json!({"id":"s","cwd":"/v/data","volume":{"handle":"v",
        "request_hash":"h","requested":[source],"inputs":[]}});
    let mut all = vec![event(1, "session", &header)];
    all.extend(
        rest.iter()
            .enumerate()
            .map(|(at, (kind, payload))| event(at + 2, kind, payload)),
    );
    all
}

fn snap(events: Vec<Signal>) -> SessionSnap {
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(events);
    folder.snapshot(Duration::ZERO)
}

/// What each row says, with its depth.
fn says(rows: &Tree<Row>) -> Vec<(u8, String)> {
    rows.iter()
        .map(|row| {
            let text = match &*row.body {
                RowBody::Setup(line) => line.sources.as_ref().unwrap().text.to_string(),
                RowBody::Text(block) => format!("\"{}\"", block.text),
                RowBody::Turn(_) => "turn".into(),
                other => format!("{other:?}"),
            };
            (row.depth, text)
        })
        .collect()
}

fn line(snap: &SessionSnap) -> &Row {
    snap.rows
        .iter()
        .find(|row| matches!(*row.body, RowBody::Setup(_)))
        .expect("a setup row")
}

#[test]
fn the_first_message_and_its_line_keep_their_places() {
    let commit = "bdcfcb7bd".repeat(5)[..40].to_owned();
    let sources = json!({"inputs":[{"name":"ev","repository":"https://github.com/a/ev",
        "branch":"main","commit":commit}]});
    let steps = [
        (
            "input",
            json!({"id":"one","mode":"queue","text":"count the files"}),
        ),
        (
            "input",
            json!({"id":"two","mode":"queue","text":"then the tests"}),
        ),
        ("workspace_sources", sources),
        ("workspace_ready", json!({"path":"/v/data"})),
        ("turn.start", json!({"id":"t"})),
        (
            "message",
            json!({"role":"user","text":"count the files","input":"one"}),
        ),
    ];
    let message = (1, "\"count the files\"".to_owned());
    let under = |text: &str| (1, text.to_owned());
    let turn = (0, "turn".to_owned());
    let thinking = "Thinking(ThinkingHead { state: Live, placeholder: true, duration_ms: None, truncated: false, \
                    label: \"Thinking...\", preview: None })";
    let fetching = "Fetching main from GitHub";
    let ready = "ev \u{b7} main @ bdcfcb7";
    let expected = [
        vec![under(fetching)],
        vec![message.clone(), under(fetching)],
        vec![message.clone(), under(fetching)],
        vec![message.clone(), under("Checking out bdcfcb7")],
        vec![message.clone(), under(ready)],
        vec![message.clone(), under(ready), turn.clone(), under(thinking)],
        vec![turn, message, under(ready), under(thinking)],
    ];
    let mut folder = Folder::new(Arc::from("s"));
    let mut events = journal(&steps).into_iter();
    for (at, want) in expected.iter().enumerate() {
        folder.apply(vec![events.next().unwrap()]);
        let live = folder.snapshot(Duration::ZERO);
        assert_eq!(&says(&live.rows), want, "after event {}", at + 1);
        let whole = snap(journal(&steps[..at]));
        assert_eq!(
            says(&whole.rows),
            says(&live.rows),
            "after event {}",
            at + 1
        );
        let waiting: Vec<_> = live.pending.iter().map(|p| (&*p.id, p.opening)).collect();
        let want: &[(&str, bool)] = match at {
            0 => &[],
            1 => &[("one", true)],
            6 => &[("two", false)],
            _ => &[("one", true), ("two", false)],
        };
        assert_eq!(waiting, want, "after event {}", at + 1);
        if at == 6 {
            let row = line(&live);
            assert_eq!(row.fold, Fold::Closed, "opens to its paths and times");
            let RowBody::Setup(setup) = &*row.body else {
                unreachable!()
            };
            let detail = &setup.sources.as_ref().unwrap().detail;
            assert!(detail.contains(&commit) && detail.contains("/v/data"));
            assert!(
                detail.contains("Fetched in 3.0s, checked out in 1.0s"),
                "{detail}"
            );
        }
    }
}

#[test]
fn a_failed_source_keeps_the_message_and_a_retry_starts_its_clock_again() {
    let input = ("input", json!({"id":"one","mode":"queue","text":"go"}));
    let error = (
        "workspace_error",
        json!({"phase":"sources","message":"no such branch"}),
    );
    let failed = snap(journal(&[input.clone(), error.clone()]));
    assert_eq!(says(&failed.rows)[1].1, "Could not fetch main from GitHub");
    let RowBody::Setup(setup) = &*line(&failed).body else {
        unreachable!()
    };
    assert_eq!(setup.state, SetupState::Failed);
    assert_eq!(setup.error.as_deref(), Some("no such branch"));

    let again = snap(journal(&[input, error, ("workspace_retry", json!({}))]));
    let RowBody::Setup(setup) = &*line(&again).body else {
        unreachable!()
    };
    assert_eq!(setup.state, SetupState::Pending);
    let since = setup.sources.as_ref().unwrap().since;
    assert_eq!(since.format("%H:%M:%S").to_string(), "14:41:14");
    assert_eq!(says(&again.rows)[0].1, "\"go\"");
}
