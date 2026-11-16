//! The defaults a machine's server starts a session with, read from its
//! `/v1/info` off the UI thread and published in a slot that wakes a
//! watching UI, over the fake server's wire.

use crate::fake_server;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ev_live::{ClientConfig, ClientSource, Config, Hub, Source, Wakes};
use fake_server::FakeServer;
use serde_json::json;

fn rig() -> (FakeServer, Hub, Arc<AtomicUsize>) {
    let server = FakeServer::start("local");
    let config = ClientConfig::new("test-client").socket(server.path());
    let woken = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&woken);
    let wakes = Wakes::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
    });
    let hub = Hub::new(
        Arc::new(ClientSource::new(config)) as Arc<dyn Source>,
        wakes,
        Config {
            workers: 2,
            client: "test-client".into(),
            shutdown_grace: Duration::from_millis(500),
            ..Config::default()
        },
    );
    (server, hub, woken)
}

/// Waits for the slot to move past `seen`, as a UI waits for a wake.
fn published(hub: &Hub, seen: u64) {
    let started = Instant::now();
    while hub.server_defaults().generation() == seen {
        assert!(started.elapsed() < Duration::from_secs(10), "no answer");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_machines_defaults_are_published_and_wake_a_watching_ui() {
    let (server, hub, woken) = rig();
    server.set_defaults(
        json!({"provider": "claude", "model": "opus", "effort": "high",
        "permissions": "read-only"}),
    );
    let slot = hub.server_defaults();
    assert!(slot.load().of("local").is_none(), "nothing until asked");
    slot.watch(true);
    // a wake from the hub itself, or none: count from here
    let before = woken.load(Ordering::SeqCst);
    let _ = hub.wakes().take();
    hub.ask_server_defaults("local");
    published(&hub, 0);
    let defaults = slot.load();
    let local = defaults.of("local").expect("local answered");
    assert_eq!(
        (
            &*local.provider,
            &*local.model,
            &*local.effort,
            &*local.permissions
        ),
        ("claude", "opus", "high", "read-only")
    );
    assert!(
        woken.load(Ordering::SeqCst) > before,
        "the answer woke the UI"
    );
    hub.shutdown();
}

#[test]
fn a_machine_that_cannot_answer_says_why_and_keeps_the_others() {
    let (server, hub, _woken) = rig();
    server.set_defaults(json!({"model": "beta", "permissions": "ask"}));
    hub.ask_server_defaults("local");
    published(&hub, 0);
    let seen = hub.server_defaults().generation();
    hub.ask_server_defaults("nowhere");
    published(&hub, seen);
    let defaults = hub.server_defaults().load();
    assert!(
        defaults
            .failure("nowhere")
            .is_some_and(|why| why.contains("nowhere"))
    );
    assert_eq!(defaults.of("local").map(|s| &*s.model), Some("beta"));
    assert_eq!(defaults.failure("local"), None);
    hub.shutdown();
}
