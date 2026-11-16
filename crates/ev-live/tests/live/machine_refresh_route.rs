//! Explicit refresh resolves the selected machine's current endpoint
//! through ordinary discovery, without consulting provider login routes.

use std::sync::Arc;

use ev_live::{ClientConfig, ClientSource, Source};
use serde_json::json;

use crate::fake_server::{FakeServer, machine};

#[test]
fn explicit_refresh_moves_the_machine_route_before_health_is_requested() {
    let local = FakeServer::start("local");
    let old = FakeServer::start("ssh:remote");
    let new = FakeServer::start("ssh:remote");
    for (server, build) in [(&old, "old"), (&new, "new")] {
        server.set_route(
            "GET",
            "/v1/info",
            200,
            json!({
                "api": ev_protocol::API, "name": "ssh:remote", "build": build, "defaults": {}
            }),
        );
    }
    local.set_machines(vec![
        machine("local", true, None),
        machine("ssh:remote", false, Some(old.path())),
    ]);
    let source = ClientSource::new(ClientConfig::new("refresh-test").socket(local.path()));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let remote: Arc<str> = "ssh:remote".into();
        source
            .refresh_machine(Arc::clone(&remote))
            .await
            .expect("first discovery");
        assert_eq!(
            source
                .info(Arc::clone(&remote))
                .await
                .expect("old info")
                .build,
            "old"
        );
        local.set_machines(vec![
            machine("local", true, None),
            machine("ssh:remote", false, Some(new.path())),
        ]);
        source
            .refresh_machine(Arc::clone(&remote))
            .await
            .expect("new discovery");
        assert_eq!(
            source
                .info(Arc::clone(&remote))
                .await
                .expect("new info")
                .build,
            "new"
        );
        // a repeated discovery failure must fail each explicit check,
        // even when the directory already received the same error
        local.set_down(true);
        assert!(source.refresh_machine(Arc::clone(&remote)).await.is_err());
        assert!(source.refresh_machine(remote).await.is_err());
    });
    assert_eq!(local.seen_where("GET", "/v1/machines").len(), 2);
    for server in [&local, &old, &new] {
        assert!(
            server.seen().iter().all(|request| request.method == "GET"
                && matches!(request.path.as_str(), "/v1/info" | "/v1/machines")),
            "refresh only discovers and reads health"
        );
    }
}
