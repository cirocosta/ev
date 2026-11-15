//! A machine's provider configuration through the hub: read, write the
//! defaults or the connections over the revision that was read, set a
//! login. Against the synthetic source (the rules of a server, in memory)
//! and against the production source on the wire.

#[path = "support/fake_server.rs"]
mod fake_server;

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use ev_live::{
    ClientConfig, ClientSource, Config, Firehose, Hub, Params, ProviderError, ProviderRequest,
    Providers, Source, Wakes,
};
use ev_protocol::providers::AuthSource;
use fake_server::FakeServer;
use serde_json::json;

type Answer = Result<Arc<Providers>, ProviderError>;

fn hub(source: Arc<dyn Source>) -> Hub {
    Hub::new(
        source,
        Wakes::new(|| {}),
        Config {
            workers: 2,
            client: "test-client".into(),
            shutdown_grace: Duration::from_millis(500),
            ..Config::default()
        },
    )
}

/// Runs a call whose `done` reports on a runtime thread, never the
/// caller's.
fn call(ask: impl FnOnce(Box<dyn FnOnce(Answer) + Send>)) -> Answer {
    let (tx, rx) = mpsc::channel();
    let caller = std::thread::current().id();
    ask(Box::new(move |answer| {
        assert_ne!(std::thread::current().id(), caller);
        let _ = tx.send(answer);
    }));
    rx.recv_timeout(Duration::from_secs(10)).expect("an answer")
}

fn firehose() -> Hub {
    hub(Arc::new(Firehose::new(Params {
        sessions: 3,
        ..Params::default()
    })))
}

#[test]
fn the_local_machine_is_managed_and_a_write_needs_the_revision_that_was_read() {
    let hub = firehose();
    let read = call(|done| hub.provider_settings("alpha", done)).expect("read");
    assert!(read.local && read.snapshot.can_manage);
    let revision = read.snapshot.revision.clone();
    let mut config = read.snapshot.config.clone();
    config.defaults.work.model = "gpt-6".into();

    let saved = call(|done| hub.put_provider_settings("alpha", &revision, config.clone(), done))
        .expect("saved");
    assert_eq!(saved.snapshot.config.defaults.work.model, "gpt-6");
    assert_ne!(saved.snapshot.revision, revision);

    // the same revision again is a conflict, and says so
    let error = call(|done| hub.put_provider_settings("alpha", &revision, config, done))
        .expect_err("conflict");
    assert!(error.conflict, "{error}");
}

#[test]
fn a_remote_machine_takes_defaults_and_refuses_connections_and_logins() {
    let hub = firehose();
    let read = call(|done| hub.provider_settings("beta", done)).expect("read");
    assert!(!read.local && !read.snapshot.can_manage && read.snapshot.can_set_defaults);
    let revision = read.snapshot.revision.clone();

    let refused = call(|done| {
        hub.put_provider_settings("beta", &revision, read.snapshot.config.clone(), done);
    })
    .expect_err("connections are the owner's");
    assert!(!refused.conflict);
    let refused = call(|done| {
        hub.set_provider_auth(
            "beta",
            &revision,
            "router",
            AuthSource::Key,
            "secret".into(),
            done,
        );
    })
    .expect_err("logins are the owner's");
    assert!(!refused.conflict);

    let mut defaults = read.snapshot.config.defaults.clone();
    defaults.background.enabled = false;
    let saved = call(|done| hub.put_provider_defaults("beta", &revision, defaults, done))
        .expect("defaults");
    assert!(!saved.snapshot.config.defaults.background.enabled);
}

#[test]
fn a_login_is_set_without_the_key_coming_back() {
    let hub = firehose();
    let read = call(|done| hub.provider_settings("alpha", done)).expect("read");
    let revision = read.snapshot.revision.clone();
    let saved = call(|done| {
        hub.set_provider_auth(
            "alpha",
            &revision,
            "router",
            AuthSource::Key,
            "sk-not-for-logs".into(),
            done,
        );
    })
    .expect("login");
    let router = saved
        .snapshot
        .providers
        .iter()
        .find(|p| p.id == "router")
        .expect("router");
    assert!(router.auth_configured);
    assert!(!format!("{saved:?}").contains("sk-not-for-logs"));

    // and a request never prints it
    let request = ProviderRequest::Auth {
        revision: "r1".into(),
        id: "router".into(),
        source: AuthSource::Key,
        key: "sk-not-for-logs".into(),
    };
    assert!(!format!("{request:?}").contains("sk-not-for-logs"));
}

fn wire() -> (FakeServer, Hub) {
    let server = FakeServer::start("local");
    let mut config = ClientConfig::new("test-client").socket(server.path());
    config.list_interval = Duration::from_millis(40);
    config.discover_interval = Duration::from_millis(200);
    let hub = hub(Arc::new(ClientSource::new(config)));
    (server, hub)
}

fn snapshot(revision: &str, can_manage: bool) -> serde_json::Value {
    json!({"revision": revision, "can_manage": can_manage, "can_set_defaults": true,
        "config": {"connections": [{"id": "codex", "name": "Codex", "adapter": "codex"}],
            "defaults": {"work": {"connection": "codex", "model": "gpt-5", "enabled": true}}},
        "effective": {}, "providers": [], "adapters": [], "overrides": []})
}

#[test]
fn on_the_wire_the_calls_use_the_servers_routes_and_say_which_machine_is_local() {
    let (server, hub) = wire();
    server.set_route("GET", "/v1/providers/settings", 200, snapshot("r7", true));
    server.set_route("PUT", "/v1/providers/defaults", 200, snapshot("r8", true));
    server.set_route("PUT", "/v1/providers/settings", 200, snapshot("r9", true));
    server.set_route(
        "PUT",
        "/v1/providers/router/credentials",
        200,
        snapshot("r10", true),
    );
    let read = call(|done| hub.provider_settings("local", done)).expect("read");
    assert_eq!(read.snapshot.revision, "r7");
    assert!(read.local, "the machine the local server names");

    let defaults = read.snapshot.config.defaults.clone();
    call(|done| hub.put_provider_defaults("local", "r7", defaults, done)).expect("defaults");
    let config = read.snapshot.config.clone();
    call(|done| hub.put_provider_settings("local", "r8", config, done)).expect("settings");
    call(|done| hub.set_provider_auth("local", "r9", "router", AuthSource::Key, "k".into(), done))
        .expect("auth");

    let puts = server.seen_where("PUT", "/v1/providers");
    let sent: Vec<_> = puts
        .iter()
        .map(|s| (s.path.as_str(), s.body["revision"].as_str().unwrap_or("")))
        .collect();
    assert_eq!(
        sent,
        [
            ("/v1/providers/defaults", "r7"),
            ("/v1/providers/settings", "r8"),
            ("/v1/providers/router/credentials", "r9"),
        ]
    );
    assert_eq!(puts[2].body["source"], "key");
    assert!(puts[0].body.get("config").is_none(), "defaults only");
}

#[test]
fn on_the_wire_a_conflict_is_told_from_other_refusals() {
    let (server, hub) = wire();
    server.set_route(
        "PUT",
        "/v1/providers/defaults",
        409,
        json!({"error": "configuration changed", "code": "conflict"}),
    );
    let error = call(|done| {
        hub.put_provider_defaults(
            "local",
            "r1",
            ev_protocol::providers::Defaults::default(),
            done,
        );
    })
    .expect_err("conflict");
    assert!(error.conflict);
    assert_eq!(&*error.message, "configuration changed");

    server.set_route(
        "PUT",
        "/v1/providers/defaults",
        403,
        json!({"error": "not allowed", "code": "forbidden"}),
    );
    let error = call(|done| {
        hub.put_provider_defaults(
            "local",
            "r1",
            ev_protocol::providers::Defaults::default(),
            done,
        );
    })
    .expect_err("refused");
    assert!(!error.conflict);
    assert!(!error.uncertain, "the server said no: nothing was changed");
    assert_eq!(&*error.message, "not allowed");

    let error = call(|done| hub.provider_settings("nowhere", done)).expect_err("unknown machine");
    assert!(error.message.contains("nowhere"), "{error}");
}

#[test]
fn on_the_wire_a_write_that_may_have_happened_says_so() {
    let (server, hub) = wire();
    let defaults = || ev_protocol::providers::Defaults::default();

    // the server read the request and the connection went away: the
    // write may have been applied
    server.set_drop_puts(true);
    let error =
        call(|done| hub.put_provider_defaults("local", "r1", defaults(), done)).expect_err("cut");
    assert!(error.uncertain, "{error}");
    assert!(!error.conflict);
    let error = call(|done| {
        hub.set_provider_auth(
            "local",
            "r1",
            "router",
            AuthSource::LoggedOut,
            String::new(),
            done,
        );
    })
    .expect_err("cut");
    assert!(error.uncertain, "a login that may be gone: {error}");
    server.set_drop_puts(false);

    // the server answered 200 and the reply is no snapshot
    server.set_route(
        "PUT",
        "/v1/providers/defaults",
        200,
        json!(["not", "a", "snapshot"]),
    );
    let error = call(|done| hub.put_provider_defaults("local", "r1", defaults(), done))
        .expect_err("undecodable");
    assert!(error.uncertain, "{error}");

    // a read changes nothing, so no failure of it is uncertain
    server.set_route(
        "GET",
        "/v1/providers/settings",
        200,
        json!(["not", "a", "snapshot"]),
    );
    let error = call(|done| hub.provider_settings("local", done)).expect_err("undecodable");
    assert!(!error.uncertain, "{error}");
}
