//! The composer's pickers: the models a machine offers, cached briefly,
//! and `Command::Configure`, which obeys the rules of every command.

#[path = "support/fake_server.rs"]
mod fake_server;

use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ev_live::{
    ClientConfig, ClientSource, Command, Config, Hub, Models, Outcome, RequestError, SessionKey,
    Source, Status, Wakes,
};
use fake_server::{FakeServer, Fault};
use serde_json::json;

fn wait_for(what: &str, mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out: {what}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn rig() -> (FakeServer, Hub) {
    let server = FakeServer::start("local");
    server.set_journal(
        "s1",
        vec![
            json!({"seq": 1, "time": "2026-10-18T10:00:00Z", "type": "session",
                "session": {"id": "s1", "cwd": "/w"}})
            .to_string(),
        ],
    );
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

fn models(hub: &Hub, machine: &str) -> Result<Arc<Models>, RequestError> {
    let (tx, rx) = mpsc::channel();
    let caller = std::thread::current().id();
    hub.models(machine, move |answer| {
        assert_ne!(std::thread::current().id(), caller, "never the caller's");
        let _ = tx.send(answer);
    });
    rx.recv_timeout(Duration::from_secs(10)).expect("an answer")
}

#[test]
fn models_come_from_the_machine_and_are_asked_once_in_a_short_while() {
    let (server, hub) = rig();
    let first = models(&hub, "local").expect("the models");
    assert_eq!(first.models, ["alpha", "beta"]);
    assert_eq!(first.efforts, ["low", "high"]);
    // a second ask inside the cache's life reaches no server.
    server.set_models(json!({"models": ["gamma"], "efforts": []}));
    let second = models(&hub, "local").expect("the cached models");
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(server.seen_where("GET", "/v1/models").len(), 1);
    hub.shutdown();
}

#[test]
fn a_machine_that_is_not_known_says_so_and_a_failure_is_not_kept() {
    let (server, hub) = rig();
    let error = models(&hub, "nowhere").unwrap_err();
    assert!(error.to_string().contains("nowhere"), "{error}");
    server.set_down(true);
    assert!(models(&hub, "local").is_err());
    server.set_down(false);
    let models = models(&hub, "local").expect("asked again after the failure");
    assert_eq!(models.models, ["alpha", "beta"]);
    hub.shutdown();
}

fn open(hub: &Hub) -> SessionKey {
    let key = SessionKey::new("local", "s1");
    let slot = hub.open(key.clone());
    wait_for("the session is live", || slot.load().status == Status::Live);
    key
}

fn outcome(hub: &Hub, key: &SessionKey, id: ev_live::RequestId) -> Outcome {
    let requests = hub.requests();
    wait_for("an outcome", || {
        requests
            .load()
            .outcome(key, id)
            .is_some_and(|o| *o != Outcome::Pending)
    });
    requests.load().outcome(key, id).cloned().unwrap()
}

fn configure() -> Command {
    Command::Configure {
        provider: String::new(),
        model: "beta".into(),
        effort: "high".into(),
    }
}

#[test]
fn a_configure_reaches_the_server_with_the_fields_chosen() {
    let (server, hub) = rig();
    let key = open(&hub);
    let id = hub.request(&key, configure());
    assert_eq!(outcome(&hub, &key, id), Outcome::Accepted);
    let commands = server.commands("s1");
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0]["type"], "settings.change");
    assert_eq!(commands[0]["model"], "beta");
    assert_eq!(commands[0]["effort"], "high");
    assert!(commands[0].get("provider").is_none(), "empty keeps");
    hub.shutdown();
}

#[test]
fn another_clients_control_fails_a_configure_and_nothing_is_claimed() {
    let (server, hub) = rig();
    let key = open(&hub);
    server.set_controller("s1", "someone-else");
    let id = hub.request(&key, configure());
    let Outcome::Failed(error) = outcome(&hub, &key, id) else {
        panic!("refused");
    };
    assert!(error.is_not_controller());
    assert_eq!(server.controller("s1"), "someone-else");
    assert!(
        server
            .commands("s1")
            .iter()
            .all(|c| c["type"] != "control.claim"),
        "no claim was sent"
    );
    // a refusal of another kind is the server's words.
    server.set_controller("s1", "");
    server.fault([Fault::Refuse(400, "invalid")]);
    let id = hub.request(&key, configure());
    assert!(matches!(outcome(&hub, &key, id), Outcome::Failed(_)));
    hub.shutdown();
}
