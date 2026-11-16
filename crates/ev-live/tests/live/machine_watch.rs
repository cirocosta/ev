//! A machine page's poll on the wire: the watch asks the server's
//! `/v1/info` for the host and `/v1/server/machine` for what runs on
//! it, and publishes the rows' words and the charts' points.

use crate::fake_server;

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use ev_live::{ClientConfig, ClientSource, Config, Hub, MachineHealth, Source, Wakes};
use fake_server::FakeServer;
use serde_json::json;

#[test]
fn the_watch_publishes_the_host_and_what_runs_on_the_machine() {
    let server = FakeServer::start("local");
    server.set_route(
        "GET",
        "/v1/info",
        200,
        json!({"api": ev_protocol::API, "name": "local", "build": "2026.11.1", "defaults": {},
            "sessions_directory": "/tmp/ev-sessions",
            "host": {"os": "linux", "arch": "amd64", "cpus": 4, "load1": 1.0,
                "mem_total": 8u64 << 30, "mem_available": 2u64 << 30, "shells": 1}}),
    );
    server.set_route(
        "GET",
        "/v1/server/machine",
        200,
        json!({"sessions": [{"id": "s1", "title": "Build", "cwd": "/w", "status": "running",
            "shells": [{"id": "sh1", "command": "cargo build", "pid": 7, "running": true}]}],
            "projects": [{"dir": "/w", "sessions": 1, "git": {"branch": "main", "dirty": 2}}]}),
    );
    let mut config = ClientConfig::new("test-client").socket(server.path());
    config.list_interval = Duration::from_millis(40);
    config.discover_interval = Duration::from_millis(200);
    let (tx, rx) = mpsc::channel();
    let wakes = Wakes::new(move || {
        let _ = tx.send(());
    });
    let hub = Hub::new(
        Arc::new(ClientSource::new(config)) as Arc<dyn Source>,
        wakes.clone(),
        Config {
            workers: 2,
            client: "test-client".into(),
            shutdown_grace: Duration::from_millis(500),
            ..Config::default()
        },
    );
    let watch = hub.watch_machine("local");
    let snap: Arc<MachineHealth> = loop {
        let snap = watch.slot().load();
        if snap.polled {
            break snap;
        }
        rx.recv_timeout(Duration::from_secs(10)).expect("a publish");
        wakes.take();
    };
    assert_eq!(snap.error, None);
    assert_eq!(snap.load.value.as_ref(), "1.0 of 4 CPUs");
    assert_eq!(snap.memory.value.as_ref(), "6.0 of 8.0 GB");
    assert_eq!(snap.build.as_ref(), "Server build 2026.11.1");
    assert_eq!(snap.load.points.len(), 1);
    let report = snap.report.as_ref().expect("the machine's report");
    let sessions = report.sessions.as_deref().unwrap_or_default();
    assert_eq!(sessions[0].shells.as_deref().map(<[_]>::len), Some(1));
    assert!(!server.seen_where("GET", "/v1/server/machine").is_empty());
    drop(watch);
    hub.shutdown();
}
