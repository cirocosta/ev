use serde_json::{Value, json};

use super::*;
use crate::Event;

fn transcript(events: Vec<(&str, Value)>) -> Transcript {
    let log: Vec<Event> = events
        .into_iter()
        .enumerate()
        .map(|(i, (kind, payload))| {
            let mut event = json!({"seq":i+1, "time":"2026-11-21T12:00:00Z", "type":kind});
            event[kind.replace('.', "_")] = payload;
            serde_json::from_value(event).unwrap()
        })
        .collect();
    Transcript::from_events(&log)
}

#[test]
fn snapshot_uses_only_approved_text_and_guest_owned_coordinates() {
    let log = transcript(vec![
        (
            "session",
            json!({"id":"owner-session", "cwd":"/owner/private"}),
        ),
        ("turn.start", json!({"id":"owner-turn"})),
        (
            "message",
            json!({"role":"assistant","text":"private answer before human"}),
        ),
        (
            "input",
            json!({"id":"owner-approved","text":"Approved ♥","mode":"queue"}),
        ),
        (
            "message",
            json!({"role":"user","input":"owner-approved", "text":"rewritten private context","attachments":[{"ref":"private-blob","name":"private.png"}]}),
        ),
        (
            "message",
            json!({"role":"assistant","text":"Visible reply.","tool_calls":[
                {"id":"owner-tool","name":"read_file","arguments":{"path":"/owner/secret"}}
            ]}),
        ),
        (
            "message",
            json!({"role":"tool","tool_call_id":"owner-tool","text":"private tool result"}),
        ),
        (
            "message",
            json!({"role":"assistant","interrupted":true,"text":"private interrupted answer"}),
        ),
        (
            "input",
            json!({"id":"owner-generated","text":"private generated input","mode":"steer","from":"goal"}),
        ),
        (
            "message",
            json!({"role":"user","input":"owner-generated","text":"private generated input"}),
        ),
        (
            "message",
            json!({"role":"assistant","text":"private answer after unapproved input"}),
        ),
    ]);
    assert!(
        log.turns()
            .flat_map(|t| &t.items)
            .any(|i| matches!(i, Item::Tool(_)))
    );
    assert!(
        log.turns()
            .flat_map(|t| &t.items)
            .any(|i| matches!(i, Item::User { input, .. } if input=="owner-generated"))
    );
    let snapshot = snapshot_v1(&log, "share_a", |input| {
        (input == "owner-approved").then_some("Approved ♥")
    })
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&snapshot).unwrap(),
        json!({
            "v":1,"type":"snapshot","generation":"share_a","cursor":"2","before":null,
            "rows":[
                {"id":"m_1","order":"1","rev":"1","turn":"t_1","kind":"message","role":"human","text":"Approved ♥"},
                {"id":"m_2","order":"2","rev":"1","turn":"t_1","kind":"message","role":"assistant","text":"Visible reply."},
            ],
        })
    );
    assert_eq!(
        snapshot,
        include_bytes!("../../tests/fixtures/guest-snapshot-v1.json").as_slice(),
    );
    let serialized = std::str::from_utf8(&snapshot).unwrap();
    for forbidden in [
        "owner-",
        "/owner/",
        "private",
        "attachments",
        "tool_calls",
        "marks",
    ] {
        assert!(!serialized.contains(forbidden), "{forbidden}");
    }
}

#[test]
fn no_provenance_means_no_rows_and_bad_generation_is_refused() {
    let owner = transcript(vec![
        ("session", json!({"id":"owner-session"})),
        ("turn.start", json!({"id":"owner-turn"})),
        (
            "message",
            json!({"role":"user","text":"private server context without an input"}),
        ),
        (
            "message",
            json!({"role":"assistant","text":"private response"}),
        ),
    ]);
    let frame = snapshot_v1(&owner, "s", |_| Some("not eligible for an empty input ID")).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&frame).unwrap()["rows"],
        json!([])
    );
    let exact_id = "a".repeat(MAX_ID);
    assert!(snapshot_v1(&owner, &exact_id, |_| None).is_ok());
    let oversized_id = "a".repeat(MAX_ID + 1);
    for bad in [
        "",
        "has/slash",
        "snowman☃",
        "_starts_with_symbol",
        &oversized_id,
    ] {
        assert_eq!(
            snapshot_v1(&owner, bad, |_| None).unwrap_err(),
            ProjectionError::InvalidGeneration
        );
    }
}

#[test]
fn child_sessions_and_oversized_text_fail_closed() {
    let child = transcript(vec![(
        "session",
        json!({
            "id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "parent":{"session":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","call":"owner-tool"}
        }),
    )]);
    assert_eq!(
        snapshot_v1(&child, "s", |_| None).unwrap_err(),
        ProjectionError::PrivateSession
    );
    let owner = transcript(vec![
        ("session", json!({"id":"owner-session"})),
        ("turn.start", json!({"id":"owner-turn"})),
        (
            "input",
            json!({"id":"owner-approved","text":"text","mode":"queue"}),
        ),
        (
            "message",
            json!({"role":"user","input":"owner-approved","text":"text"}),
        ),
    ]);
    let oversized = "x".repeat(MAX_ROW_TEXT + 1);
    assert_eq!(
        snapshot_v1(&owner, "s", |_| Some(&oversized)).unwrap_err(),
        ProjectionError::TooLarge,
    );
}

#[test]
fn budget_counts_escaped_wire_bytes_not_just_decoded_text() {
    let text = "\0".repeat(MAX_ROW_TEXT);
    let base = [
        ("session", json!({"id":"owner-session"})),
        ("turn.start", json!({"id":"owner-turn"})),
        (
            "input",
            json!({"id":"owner-approved","text":"text","mode":"queue"}),
        ),
        (
            "message",
            json!({"role":"user","input":"owner-approved","text":"text"}),
        ),
    ];
    let single = transcript(base.clone().into());
    let accepted = snapshot_v1(&single, "s", |_| Some(&text)).unwrap();
    assert!(accepted.len() <= MAX_FRAME);
    assert_eq!(
        serde_json::from_slice::<Value>(&accepted).unwrap()["rows"][0]["text"],
        text
    );
    let two = transcript(
        base.into_iter()
            .chain([("message", json!({"role":"assistant","text":text}))])
            .collect(),
    );
    assert_eq!(
        snapshot_v1(&two, "s", |_| Some(&text)).unwrap_err(),
        ProjectionError::TooLarge
    );
}

#[test]
fn snapshot_respects_the_decoder_row_limit() {
    let base = [
        ("session", json!({"id":"owner-session"})),
        ("turn.start", json!({"id":"owner-turn"})),
        (
            "input",
            json!({"id":"owner-approved","text":"text","mode":"queue"}),
        ),
        (
            "message",
            json!({"role":"user","input":"owner-approved","text":"text"}),
        ),
    ];
    let make = |extra| {
        transcript(
            base.clone()
                .into_iter()
                .chain((0..extra).map(|_| ("message", json!({"role":"assistant","text":"short"}))))
                .collect(),
        )
    };
    let last = make(MAX_ROWS - 1);
    let accepted = snapshot_v1(&last, "s", |_| Some("text")).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&accepted).unwrap()["rows"]
            .as_array()
            .unwrap()
            .len(),
        MAX_ROWS
    );
    let oversized = make(MAX_ROWS);
    assert_eq!(
        snapshot_v1(&oversized, "s", |_| Some("text")).unwrap_err(),
        ProjectionError::TooLarge
    );
}
