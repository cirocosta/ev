use std::cell::RefCell;

use super::*;
use crate::sessions::{Machine, Summary};

const FIXTURES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../ev-protocol/tests/fixtures/"
);

fn fixture(name: &str) -> String {
    format!("{FIXTURES}{name}")
}

fn events(name: &str) -> Vec<Event> {
    std::fs::read_to_string(fixture(name))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn live_frame() -> Event {
    serde_json::from_value(serde_json::json!({
        "seq": 0, "time": "2026-10-18T16:46:00+02:00",
        "type": "live", "live": {"text": ""}
    }))
    .unwrap()
}

#[test]
fn a_fixture_dumps_header_turns_and_rows() {
    let text = file(Path::new(&fixture("shell.jsonl")), false).unwrap();
    let mut lines = text.lines();
    assert!(lines.next().unwrap().starts_with("f7f1ab15bd3f  "));
    assert!(lines.next().unwrap().contains(" rows · "));
    assert!(text.contains("\n-- turn 1\n"), "{text}");
    assert!(text.contains("you: "), "{text}");
    assert!(text.contains("-- turn 1 ended: "), "{text}");
}

#[test]
fn errors_name_the_file_and_the_line() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("nope.jsonl");
    let error = file(&missing, false).unwrap_err();
    assert!(
        error.starts_with("open ") && error.contains("nope.jsonl"),
        "{error}"
    );
    let bad = dir.path().join("bad.jsonl");
    std::fs::write(&bad, "not json\n").unwrap();
    let error = file(&bad, false).unwrap_err();
    assert!(error.contains("bad.jsonl:1: "), "{error}");
}

#[test]
fn blank_lines_and_an_empty_file_are_fine() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("empty.jsonl");
    std::fs::write(&path, "\n\n").unwrap();
    let text = file(&path, false).unwrap();
    assert!(text.contains("0 rows · 0 events"), "{text}");
}

#[test]
fn text_is_one_short_line_unless_full() {
    assert_eq!(text_of("  a\n  b\t c  ", false), "a b c");
    assert_eq!(text_of("  a\n  b  ", true), "a\n  b");
    let long = "x".repeat(300);
    let short = text_of(&long, false);
    assert_eq!(short.len(), SHORT + 3);
    assert!(short.ends_with("..."));
    assert_eq!(text_of(&long, true), long);
    let wide = "界".repeat(300);
    assert_eq!(text_of(&wide, false).chars().count(), SHORT + 3);
}

#[test]
fn full_keeps_multiline_text_and_never_prints_reasoning() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("j.jsonl");
    let lines = [
        r#"{"seq":1,"time":"2026-06-01T12:00:00Z","type":"session","session":{"id":"s","cwd":"/w","instructions":"PRIVATE_INSTRUCTIONS"}}"#,
        r#"{"seq":2,"time":"2026-06-01T12:00:00Z","type":"turn.start","turn_start":{"id":"t"}}"#,
        r#"{"seq":3,"time":"2026-06-01T12:00:00Z","type":"message","message":{"role":"user","text":"first\nsecond"}}"#,
        r#"{"seq":4,"time":"2026-06-01T12:00:00Z","type":"message","message":{"role":"assistant","text":"answer\nmore","reasoning":"PRIVATE_REASONING","replay":"PRIVATE_REPLAY"}}"#,
        r#"{"seq":5,"time":"2026-06-01T12:00:00Z","type":"turn.end","turn_end":{"id":"t","status":"completed"}}"#,
    ];
    std::fs::write(&path, lines.join("\n")).unwrap();
    let short = file(&path, false).unwrap();
    assert!(short.contains("you: first second\n"), "{short}");
    let full = file(&path, true).unwrap();
    assert!(full.contains("you: first\n  second\n"), "{full}");
    assert!(full.contains("ev: answer\n  more\n"), "{full}");
    for text in [&short, &full] {
        assert!(!text.contains("PRIVATE"), "{text}");
    }
}

/// Replays a fixture as a server does, then the live frame.
struct Replay {
    signals: RefCell<Option<Vec<ClientSignal>>>,
}

impl Machine for Replay {
    fn name(&self) -> &'static str {
        "mac"
    }

    fn list(&self) -> Result<Vec<Summary>, String> {
        let id = "f7f1ab15bd3fbe1110dc62eba53be6a6";
        Ok(vec![Summary {
            id: id.into(),
            status: "idle".into(),
            updated: chrono::DateTime::parse_from_rfc3339("2026-10-18T16:46:00+02:00").unwrap(),
            cwd: "/w".into(),
            title: String::new(),
            parent: None,
        }])
    }

    fn follow(
        &self,
        _: &str,
        _: Duration,
        handle: &mut dyn FnMut(ClientSignal) -> ControlFlow<()>,
    ) -> Result<(), String> {
        for signal in self.signals.borrow_mut().take().unwrap_or_default() {
            if handle(signal).is_break() {
                break;
            }
        }
        Ok(())
    }
}

struct One(RefCell<Option<Vec<ClientSignal>>>);

impl Directory for One {
    fn machines(&self) -> Result<Vec<Box<dyn Machine>>, String> {
        Ok(vec![Box::new(Replay {
            signals: RefCell::new(self.0.borrow_mut().take()),
        })])
    }
}

fn replay(extra: impl IntoIterator<Item = ClientSignal>) -> One {
    let mut signals = vec![ClientSignal::Connected];
    let all = events("shell.jsonl");
    signals.extend(all.into_iter().map(|e| ClientSignal::Event(Box::new(e))));
    signals.push(ClientSignal::Event(Box::new(live_frame())));
    // anything after the live frame must not be read.
    signals.extend(extra);
    One(RefCell::new(Some(signals)))
}

#[test]
fn live_reads_to_the_live_frame_and_matches_the_file() {
    let after = ClientSignal::Lost("after the replay".into());
    let text = live(&replay([after]), "f7f1", false).unwrap();
    let from_file = file(Path::new(&fixture("shell.jsonl")), false).unwrap();
    // the live frame is an event of the replay, so only its count differs.
    let rows = |t: &str| t.lines().skip(3).map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(rows(&text), rows(&from_file));
}

#[test]
fn live_refuses_a_partial_replay() {
    let signals = vec![
        ClientSignal::Connected,
        ClientSignal::Lost("connection reset".into()),
    ];
    let error = live(&One(RefCell::new(Some(signals))), "f7f1", false).unwrap_err();
    assert_eq!(error, "mac: connection lost: connection reset");
    let error = live(
        &One(RefCell::new(Some(vec![ClientSignal::Connected]))),
        "f7f1",
        false,
    )
    .unwrap_err();
    assert!(error.contains("replay did not end"), "{error}");
    let error = live(&replay([]), "zzzz", false).unwrap_err();
    assert_eq!(error, "no session \"zzzz\" on any machine");
}
