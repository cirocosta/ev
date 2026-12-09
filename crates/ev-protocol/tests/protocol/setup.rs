use ev_protocol::{Entry, Event, Transcript};
use serde_json::json;

fn event(seq: u64, kind: &str, payload: serde_json::Value) -> Event {
    let mut value = json!({"seq":seq,"time":format!("2026-10-18T12:00:{seq:02}Z"),"type":kind});
    let field = if kind == "turn.start" {
        "turn_start"
    } else {
        kind
    };
    value[field] = payload;
    serde_json::from_value(value).unwrap()
}

fn session(managed: bool) -> Event {
    let mut payload = json!({"id":"session","cwd":"/work"});
    if managed {
        payload["workspace"] = json!({"repository":"repo","base_ref":"refs/heads/main","path":"/work","branch":"ev/task/session","id":"session","alias":"origin","endpoint":"local","endpoint_hash":"hash","request_hash":"hash"});
    }
    event(1, "session", payload)
}

#[test]
fn managed_setup_tracks_base_failure_and_retry_ready() {
    let mut transcript = Transcript::default();
    let start = session(true);
    transcript.push(&start);
    let Entry::Setup(setup) = &transcript.entries[0] else {
        panic!("setup entry")
    };
    assert_eq!(setup.start, start.time);
    assert_eq!(setup.end, None);
    assert_eq!(setup.repository, "repo");
    assert_eq!(setup.base_ref, "refs/heads/main");
    assert_eq!(setup.path, "/work");
    assert_eq!(setup.branch, "ev/task/session");
    assert_eq!(setup.commit, "");
    assert!(!setup.failed);
    assert_eq!(setup.error, None);

    transcript.push(&event(
        2,
        "workspace_base",
        json!({"commit":"abc","recipe_key":"recipe"}),
    ));
    let Entry::Setup(setup) = &transcript.entries[0] else {
        panic!("setup entry")
    };
    assert_eq!(setup.commit, "abc");
    let failed = event(
        3,
        "workspace_error",
        json!({"phase":"copy","message":"failed"}),
    );
    transcript.push(&failed);
    let Entry::Setup(setup) = &transcript.entries[0] else {
        panic!("setup entry")
    };
    assert!(setup.failed);
    assert_eq!(setup.error.as_ref().unwrap().phase, "copy");
    assert_eq!(setup.error.as_ref().unwrap().message, "failed");
    assert_eq!(setup.end, Some(failed.time));

    let ready = event(
        4,
        "workspace_ready",
        json!({"id":"session","path":"/work","branch":"ev/task/session","commit":"abc","instructions":"SECRET","skills":[{"body":"SECRET"}]}),
    );
    transcript.push_owned(Box::new(ready.clone()));
    assert_eq!(transcript.entries.len(), 1);
    let Entry::Setup(setup) = &transcript.entries[0] else {
        panic!("setup entry")
    };
    assert!(!setup.failed);
    assert_eq!(setup.error, None);
    assert_eq!(setup.end, Some(ready.time));
    assert_eq!(setup.instructions, "SECRET");
    assert_eq!(transcript.turns().count(), 0);
}

#[test]
fn provisioning_error_code_survives_typed_decoding() {
    let error = json!({
        "phase": "composing", "message": "no free slots", "code": "pool_capacity",
    });
    let failed = event(2, "workspace_error", error.clone());
    let event_error = failed.workspace_error.unwrap();
    assert_eq!(event_error.code.as_deref(), Some("pool_capacity"));
    let summary: ev_protocol::WorkspaceState =
        serde_json::from_value(json!({"ready":false, "error":error})).unwrap();
    assert_eq!(summary.error.as_ref(), Some(event_error.as_ref()));
    assert_eq!(serde_json::to_value(summary.error).unwrap(), error);
}

#[test]
fn ready_setup_keeps_skill_metadata_without_loading_bodies() {
    let events = [
        session(true),
        event(
            2,
            "workspace_ready",
            json!({
                "id":"session", "path":"/work", "branch":"ev/task/session", "commit":"abc",
                "instructions":"PRIVATE_INSTRUCTIONS",
                "skills":[
                    {"name":"databricks-query", "description":"Query customer data", "path":"/work/.claude/skills/databricks-query/SKILL.md", "body":"PRIVATE_BODY"},
                    {"name":"review", "description":"Review changes", "path":"/home/user/.ev/skills/review/SKILL.md"}
                ]
            }),
        ),
    ];
    let replay = Transcript::from_events(&events);
    let mut owned = Transcript::default();
    for event in &events {
        owned.push_owned(Box::new(event.clone()));
    }
    assert_eq!(replay.entries, owned.entries);
    let Entry::Setup(setup) = &replay.entries[0] else {
        panic!("setup entry")
    };
    assert_eq!(setup.skills.len(), 2);
    assert_eq!(setup.skills[0].name, "databricks-query");
    assert_eq!(setup.skills[0].description, "Query customer data");
    assert_eq!(
        setup.skills[0].path,
        "/work/.claude/skills/databricks-query/SKILL.md"
    );
    let metadata = format!("{setup:?}");
    assert!(
        metadata.contains("databricks-query"),
        "recorded catalog must be visible"
    );
    assert!(metadata.contains("Query customer data"));
    assert!(metadata.contains("/home/user/.ev/skills/review/SKILL.md"));
    assert_eq!(setup.instructions, "PRIVATE_INSTRUCTIONS");
    assert!(!metadata.contains("PRIVATE_BODY"));
}

#[test]
fn catalog_comes_from_the_session_or_the_ready_workspace() {
    let skill = json!({"name":"review", "description":"Review changes", "path":"/home/u/.ev/skills/review/SKILL.md"});
    let plain = event(
        1,
        "session",
        json!({"id":"session","cwd":"/repo/sub","skills":[skill]}),
    );
    let transcript = Transcript::from_events(&[plain]);
    let (root, skills) = transcript.skills();
    assert_eq!(root, "/repo/sub");
    assert_eq!(skills.len(), 1);
    assert_eq!(skills[0].name, "review");
    let discovered = event(
        1,
        "session",
        json!({"id":"session","cwd":"/repo/sub","discovery":{"owner":"o","root":"/repo","repository":"r"},"skills":[skill]}),
    );
    assert_eq!(Transcript::from_events(&[discovered]).skills().0, "/repo");

    let mut managed = Transcript::from_events(&[session(true)]);
    assert!(managed.skills().1.is_empty(), "no catalog before readiness");
    managed.push(&event(2, "workspace_base", json!({"commit":"abc"})));
    managed.push(&event(
        3,
        "workspace_ready",
        json!({"id":"session","path":"/work","branch":"ev/task/session","commit":"abc","skills":[skill]}),
    ));
    let (root, skills) = managed.skills();
    assert_eq!(root, "/work");
    assert_eq!(skills.len(), 1);
}

#[test]
fn ordinary_session_has_no_setup() {
    let transcript = Transcript::from_events(&[session(false)]);
    assert_eq!(transcript.entries.len(), 0);
}

#[test]
fn live_workspace_frames_do_not_finish_setup() {
    let mut transcript = Transcript::from_events(&[session(true)]);
    transcript.push(&event(
        0,
        "workspace_ready",
        json!({"id":"session","path":"/work","branch":"ev/task/session","commit":"abc", "skills":[{"name":"transient", "path":"/work/.claude/skills/transient/SKILL.md"}]}),
    ));
    let Entry::Setup(setup) = &transcript.entries[0] else {
        panic!("setup entry")
    };
    assert_eq!(setup.end, None);
    assert_eq!(setup.skills, []);
}

#[test]
fn ready_setup_precedes_turns_and_replay_matches_incremental_fold() {
    let events = vec![
        session(true),
        event(2, "workspace_base", json!({"commit":"abc"})),
        event(
            3,
            "workspace_ready",
            json!({"id":"session","path":"/work","branch":"ev/task/session","commit":"abc"}),
        ),
        event(4, "turn.start", json!({"id":"turn"})),
    ];
    let replay = Transcript::from_events(&events);
    let mut owned = Transcript::default();
    for event in &events {
        owned.push_owned(Box::new(event.clone()));
    }
    assert_eq!(replay.entries, owned.entries);
    assert_eq!(replay.entries.len(), 2);
    let Entry::Setup(setup) = &replay.entries[0] else {
        panic!("setup entry")
    };
    assert_eq!(setup.end, Some(events[2].time));
    assert!(setup.skills.is_empty(), "older logs may omit the catalog");
    assert!(!setup.failed);
    assert_eq!(setup.error, None);
    assert_eq!(replay.turns().count(), 1);
    assert!(matches!(&replay.entries[1], Entry::Turn(_)));
}

#[test]
fn base_selection_after_failure_reopens_setup_until_ready() {
    let mut transcript = Transcript::from_events(&[
        session(true),
        event(
            2,
            "workspace_error",
            json!({"phase":"resolve","message":"base unavailable"}),
        ),
    ]);
    transcript.push(&event(3, "workspace_base", json!({"commit":"abc"})));
    let Entry::Setup(setup) = &transcript.entries[0] else {
        panic!("setup entry")
    };
    assert!(!setup.failed);
    assert_eq!(setup.error, None);
    assert_eq!(setup.end, None);
    assert_eq!(setup.commit, "abc");

    let ready = event(
        4,
        "workspace_ready",
        json!({"id":"session","path":"/work","branch":"ev/task/session","commit":"abc"}),
    );
    transcript.push(&ready);
    let Entry::Setup(setup) = &transcript.entries[0] else {
        panic!("setup entry")
    };
    assert!(!setup.failed);
    assert_eq!(setup.error, None);
    assert_eq!(setup.end, Some(ready.time));
}

#[test]
fn replay_preserves_persisted_setup_failure_details() {
    let events = [
        session(true),
        event(
            2,
            "workspace_error",
            json!({"phase":"resolve","message":"base unavailable"}),
        ),
    ];
    let replay = Transcript::from_events(&events);
    let mut owned = Transcript::default();
    for event in &events {
        owned.push_owned(Box::new(event.clone()));
    }
    assert_eq!(replay.entries, owned.entries);
    let Entry::Setup(setup) = &replay.entries[0] else {
        panic!("setup entry")
    };
    assert!(setup.failed);
    assert_eq!(setup.end, Some(events[1].time));
    let error = setup.error.as_ref().expect("persisted failure details");
    assert_eq!(error.phase, "resolve");
    assert_eq!(error.message, "base unavailable");
}

#[test]
fn volume_setup_shows_inputs_and_failure() {
    let mut transcript = Transcript::default();
    transcript.push(&event(
        1,
        "session",
        json!({"id":"session","cwd":"/volumes/live/h/data","volume":{"handle":"h","inputs":[
            {"name":"api","repository":"/repo","commit":"abc","branch":"main"},
            {"name":"notes","volume":"v","path":"report"}
        ]}}),
    ));
    let Entry::Setup(setup) = &transcript.entries[0] else {
        panic!("setup entry")
    };
    assert_eq!(
        setup.repository,
        "api=git:/repo#main, notes=volume:v/report"
    );
    assert_eq!(setup.commit, "api@abc");
    assert_eq!(setup.branch, "ev/task/session");
    assert_eq!(setup.path, "/volumes/live/h/data");
    transcript.push(&event(
        2,
        "workspace_error",
        json!({"phase":"composing","message":"an input volume was destroyed"}),
    ));
    let Entry::Setup(setup) = &transcript.entries[0] else {
        panic!("setup entry")
    };
    assert!(setup.failed);
    transcript.push(&event(
        3,
        "workspace_ready",
        json!({"id":"session","path":"/volumes/live/h/data"}),
    ));
    let Entry::Setup(setup) = &transcript.entries[0] else {
        panic!("setup entry")
    };
    assert!(!setup.failed);
    assert_eq!(setup.commit, "api@abc");
}
