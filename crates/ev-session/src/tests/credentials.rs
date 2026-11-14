//! A turn whose connection has no API key ends with the connection to
//! repair, and other failures end as they did.
use super::*;

/// A session on the chat connection `local`, which has no key saved, with
/// the real provider factory.
fn keyless_session() -> (PathBuf, Manager, Arc<Session>) {
    let root = std::env::temp_dir().join(format!("ev-credentials-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let config = private_config(root.join("sessions"));
    let store = config.provider.store();
    let (mut providers, revision) = store.config().unwrap();
    providers.connections.push(ev_provider::config::Connection {
        id: "local".into(),
        name: "Local server".into(),
        adapter: "chat".into(),
        // nothing listens here: a turn that got this far would fail
        // another way.
        base_url: "http://127.0.0.1:1/v1".into(),
        models: vec!["m".into()],
    });
    store.save(&revision, providers).unwrap();
    let manager = Manager::open(config).unwrap();
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            Settings {
                provider: "local".into(),
                model: "m".into(),
                permissions: "full-access".into(),
                ..Settings::default()
            },
            None,
        )
        .unwrap();
    (root, manager, session)
}

fn turn_ends(session: &Session) -> Vec<Value> {
    session
        .events()
        .iter()
        .filter(|e| text(e, "type") == "turn.end")
        .map(|e| e["turn_end"].clone())
        .collect()
}

/// Wait until `turns` turns have ended and the session is idle.
fn ended(session: &Session, turns: usize) {
    wait(|| turn_ends(session).len() >= turns && text(&session.info(), "status") == "idle");
}

#[test]
fn a_turn_without_a_key_ends_with_its_connection() {
    let (root, manager, session) = keyless_session();
    session.submit("client", input("hello")).unwrap();
    ended(&session, 1);
    let end = &turn_ends(&session)[0];
    assert_eq!(end["status"], "error");
    assert_eq!(end["reason"], "credentials");
    assert_eq!(end["connection"], "local");
    assert_eq!(
        end["error"],
        "connection local has no API key; save one in the viewer's settings or with PUT /v1/providers/local/credentials"
    );
    // the record folds as a client reads it.
    let read: ev_protocol::TurnEnd = serde_json::from_value(end.clone()).unwrap();
    assert_eq!(read.reason, ev_protocol::EndReason::Credentials);
    assert_eq!(read.connection, "local");
    // nothing is paused: the next message runs, and fails the same way
    // until the key is saved.
    session.submit("client", input("again")).unwrap();
    ended(&session, 2);
    assert_eq!(turn_ends(&session)[1]["connection"], "local");
    // a turn that fails for another reason names no connection.
    let store = manager.config.provider.store();
    let (_, revision) = store.config().unwrap();
    store
        .set_auth(&revision, "local", "logged-out", "")
        .unwrap();
    session.submit("client", input("logged out")).unwrap();
    ended(&session, 3);
    let end = &turn_ends(&session)[2];
    assert_eq!(end["status"], "error");
    assert_eq!(end["error"], "provider is logged out; select credentials");
    assert_eq!(end["reason"], "");
    assert!(end.get("connection").is_none(), "{end}");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_journal_with_a_missing_key_end_reloads() {
    let (root, manager, session) = keyless_session();
    let id = text(&session.info(), "id").to_owned();
    session.submit("client", input("hello")).unwrap();
    ended(&session, 1);
    let before = turn_ends(&session);
    drop(session);
    manager.shutdown().unwrap();
    let manager = Manager::open(private_config(root.join("sessions"))).unwrap();
    let session = manager.get(&id).unwrap();
    assert_eq!(turn_ends(&session), before);
    assert_eq!(text(&session.info(), "status"), "idle");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_interrupted_end_does_not_inherit_a_missing_key() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    append_event(&session, "turn.start", "turn_start", json!({"id":"manual"}));
    {
        // the worker noted the key, and an interrupt ended the turn first.
        let mut owner = lock(&session.inner);
        owner.missing_key = Some("local".into());
        session
            .end_turn(&mut owner, Usage::default(), None, true)
            .unwrap();
        assert!(owner.missing_key.is_none());
    }
    let end = &turn_ends(&session)[0];
    assert_eq!(end["status"], "interrupted");
    assert_eq!(end["reason"], "");
    assert!(end.get("connection").is_none(), "{end}");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// A compaction request makes its provider first, so it meets the missing
/// key before it compacts.
#[test]
fn a_compact_request_without_a_key_ends_with_its_connection() {
    let (root, manager, session) = keyless_session();
    // a request needs four messages to compact.
    for turn in 1..=4 {
        session.submit("client", input("hello")).unwrap();
        ended(&session, turn);
    }
    session
        .submit(
            "client",
            Input {
                id: new_id(),
                mode: "queue".into(),
                compact: true,
                ..Input::default()
            },
        )
        .unwrap();
    ended(&session, 5);
    let end = &turn_ends(&session)[4];
    assert_eq!(end["status"], "error");
    assert_eq!(end["reason"], "credentials");
    assert_eq!(end["connection"], "local");
    // no compaction ran, so the session is not paused for one.
    assert!(lock(&session.inner).state.view.compaction_paused.is_none());
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
