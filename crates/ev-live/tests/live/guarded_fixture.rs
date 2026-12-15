//! Shared guarded session fixture for live command tests.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_live::{
    ClientConfig, ClientSource, Config, Hub, Outcome, RequestId, SessionKey, Source, Status, Wakes,
};
use serde_json::json;

use crate::fake_server::FakeServer;

pub(super) fn wait_for(what: &str, mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out: {what}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

pub(super) fn rig() -> (FakeServer, Hub, SessionKey) {
    let (server, hub, key, _) = rig_with_slot(Config::default().retain_closed);
    (server, hub, key)
}

pub(super) fn rig_with_slot(
    retain_closed: usize,
) -> (
    FakeServer,
    Hub,
    SessionKey,
    ev_live::Slot<ev_live::SessionSnap>,
) {
    let server = FakeServer::start("local");
    server.set_capabilities(&[ev_protocol::SESSION_INPUTS_CAPABILITY]);
    server.set_journal(
        "s1",
        vec![
            json!({"seq": 1, "time": "2026-10-18T10:00:00Z", "type": "session",
                "session": {"id": "s1", "cwd": "/w", "incarnation": "first"}})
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
            retain_closed,
            client: "test-client".into(),
            shutdown_grace: Duration::from_millis(500),
            ..Config::default()
        },
    );
    let key = SessionKey::new("local", "s1");
    let slot = hub.open(key.clone());
    wait_for("the session is live", || slot.load().status == Status::Live);
    (server, hub, key, slot)
}

pub(super) fn outcome(hub: &Hub, key: &SessionKey, id: RequestId) -> Outcome {
    let requests = hub.requests();
    wait_for("an outcome", || {
        requests
            .load()
            .outcome(key, id)
            .is_some_and(|o| *o != Outcome::Pending)
    });
    requests.load().outcome(key, id).cloned().unwrap()
}
