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

#[test]
fn working_reply_cannot_cross_a_registry_route_replacement() {
    use ev_live::SessionKey;
    use std::time::Duration;

    let local = FakeServer::start("local");
    let a = FakeServer::start("ssh:remote");
    let b = FakeServer::start("ssh:remote");
    let file = "/v1/sessions/s1/file";
    a.set_route(
        "GET",
        file,
        200,
        json!({"path":"a.txt","content":"A","version":"v1","git_head":"old inline HEAD"}),
    );
    b.set_route(
        "GET",
        file,
        200,
        json!({"path":"a.txt","content":"B","version":"v2","head_version":"token"}),
    );
    local.set_machines(vec![
        machine("local", true, None),
        machine("ssh:remote", false, Some(a.path())),
    ]);
    let source = ClientSource::new(ClientConfig::new("refresh-test").socket(local.path()));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let key = SessionKey::new("ssh:remote", "s1");
        let refresh = || source.refresh_machine(Arc::clone(&key.machine));
        refresh().await.unwrap();
        let old_route = source.registered_route(&key.machine).unwrap();
        let pinned = source.open_file_routed(key.clone(), "a.txt".into(), old_route);
        for moved in [false, true] {
            let gate = a.hold_next_route(file);
            let read = tokio::spawn(source.open_file(key.clone(), "a.txt".into()));
            tokio::time::timeout(Duration::from_secs(5), gate.entered).await.unwrap().unwrap();
            if moved {
                local.set_machines(vec![machine("local", true, None), machine("ssh:remote", false, Some(b.path()))]);
            }
            refresh().await.unwrap();
            gate.release.send(()).unwrap();
            let answer = read.await.unwrap();
            if moved {
                assert!(matches!(answer, Err(ref error) if error.to_string().contains("connection changed")), "retired route delivered working text");
            } else {
                let (working, head) = answer.unwrap();
                assert_eq!(working.content, "A");
                assert_eq!(working.git_head.as_deref(), Some("old inline HEAD"));
                assert!(head.is_none());
            }
        }
        assert!(matches!(pinned.await, Err(error) if error.to_string().contains("nothing was sent")));
        let (working, head) = source.open_file(key, "a.txt".into()).await.unwrap();
        assert_eq!(working.content, "B");
        assert!(head.is_some());
    });
    assert_eq!(a.seen_where("GET", file).len(), 2);
    assert_eq!(b.seen_where("GET", file).len(), 1);
}
