//! Starting a session: the request the new-session pages make, over the
//! fake server's wire.

use crate::fake_server;

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use ev_live::{
    ClientConfig, ClientSource, Config, Create, Hub, RequestError, SessionKey, Source, Wakes,
};
use fake_server::{FakeServer, session};

fn rig() -> (FakeServer, Hub) {
    let server = FakeServer::start("local");
    let mut config = ClientConfig::new("test-client").socket(server.path());
    config.list_interval = Duration::from_millis(40);
    config.discover_interval = Duration::from_millis(200);
    let hub = Hub::new(
        Arc::new(ClientSource::new(config)) as Arc<dyn Source>,
        Wakes::new(|| {}),
        Config {
            workers: 2,
            client: "test-client".into(),
            shutdown_grace: Duration::from_millis(500),
            ..Config::default()
        },
    );
    (server, hub)
}

fn create(
    hub: &Hub,
    machine: &str,
    create: Create,
) -> Result<ev_live::CreatedSession, RequestError> {
    let (tx, rx) = mpsc::channel();
    let caller = std::thread::current().id();
    hub.create_session(machine, None, create, move |answer| {
        assert_ne!(std::thread::current().id(), caller, "never the caller's");
        let _ = tx.send(answer);
    });
    rx.recv_timeout(Duration::from_secs(10)).expect("an answer")
}

#[test]
fn a_directory_session_is_posted_with_its_id_and_comes_back_as_a_key() {
    let (server, hub) = rig();
    let mut answer = session("abc", "", "idle", "2026-10-18T10:00:00Z");
    answer["cwd"] = "/work/repo".into();
    answer["incarnation"] = "created-incarnation".into();
    server.set_route("POST", "/v1/sessions", 200, answer);
    let request = Create {
        id: "abc".into(),
        cwd: "/work/repo".into(),
        model: "beta".into(),
        ..Create::default()
    };
    let key = create(&hub, "local", request).expect("the session");
    assert_eq!(key.key, SessionKey::new("local", "abc"));
    assert_eq!(key.incarnation.as_deref(), Some("created-incarnation"));
    let seen = server.seen_where("POST", "/v1/sessions");
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].body["id"], "abc");
    assert_eq!(seen[0].body["cwd"], "/work/repo");
    assert_eq!(seen[0].body["model"], "beta");
    assert!(seen[0].body.get("general").is_none(), "false is left out");
    assert!(
        seen[0].body.get("effort").is_none(),
        "empty keeps the default"
    );
    hub.shutdown();
}

#[test]
fn a_general_session_with_a_directory_is_refused_before_the_wire() {
    let (server, hub) = rig();
    let request = Create {
        id: "abc".into(),
        cwd: "/work".into(),
        general: true,
        ..Create::default()
    };
    let error = create(&hub, "local", request).unwrap_err();
    assert!(
        error.to_string().contains("cannot specify a directory"),
        "{error}"
    );
    assert!(server.seen_where("POST", "/v1/sessions").is_empty());
    hub.shutdown();
}

#[test]
fn a_refusal_carries_the_servers_words_and_an_unknown_machine_says_so() {
    let (server, hub) = rig();
    server.set_route("POST", "/v1/sessions", 400, "no such directory".into());
    let request = Create {
        id: "abc".into(),
        cwd: "/nope".into(),
        ..Create::default()
    };
    let error = create(&hub, "local", request.clone()).unwrap_err();
    assert!(error.to_string().contains("no such directory"), "{error}");
    let error = create(&hub, "nowhere", request).unwrap_err();
    assert!(error.to_string().contains("nowhere"), "{error}");
    hub.shutdown();
}

#[test]
fn a_lost_answer_is_uncertain_and_asking_again_under_the_id_answers_the_session() {
    let (server, hub) = rig();
    // the server reads the request and the answer never comes back
    server.set_route("POST", "/v1/sessions", 0, serde_json::Value::Null);
    let request = Create {
        id: "abc".into(),
        general: true,
        ..Create::default()
    };
    let error = create(&hub, "local", request.clone()).unwrap_err();
    assert!(error.is_uncertain(), "it may have been made: {error:?}");
    // the server made it: asking again under the same id answers it
    let mut answer = session("abc", "", "idle", "2026-10-18T10:00:00Z");
    answer["general"] = true.into();
    server.set_route("POST", "/v1/sessions", 200, answer);
    let key = create(&hub, "local", request).expect("the same session");
    assert_eq!(key.key, SessionKey::new("local", "abc"));
    let ids: Vec<_> = server
        .seen_where("POST", "/v1/sessions")
        .iter()
        .map(|seen| seen.body["id"].clone())
        .collect();
    assert!(
        !ids.is_empty() && ids.iter().all(|id| id == "abc"),
        "one id, however often it was asked: {ids:?}"
    );
    hub.shutdown();
}
