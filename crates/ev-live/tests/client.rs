//! The production source against a fake ev server: follows, the
//! directory, commands, and shutdown, through a real hub. Time here is
//! real: sockets need it, and intervals are shortened instead.
//!
//! This is its own test target, not a module of the combined binary:
//! its load test bounds a lag and holds the process alone, because a
//! lag bound means nothing while other tests take the cores.

#[path = "support/fake_server.rs"]
mod fake_server;

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_live::{
    ClientConfig, ClientSource, Command, Config, DirectorySnap, DocumentImageRequest, ForkImage,
    ForkInput, ForkRequest, Hub, MachineStatus, RequestError, RequestId, SessionKey, SessionSnap,
    Slot, Source, Status, Wakes,
};
use fake_server::{Attempt, FakeServer, Fault, fixture, machine, session};
use parking_lot::Mutex;
use tokio_util::sync::CancellationToken;

/// The tests that load every core run one at a time, so a lag bound
/// means something.
static HEAVY: Mutex<()> = Mutex::new(());

fn wait_for(what: &str, limit: Duration, mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(start.elapsed() < limit, "timed out after {limit:?}: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

const WAIT: Duration = Duration::from_secs(10);

#[track_caller]
fn assert_no_commands(server: &FakeServer, session: &str) {
    assert_eq!(server.commands(session), Vec::<serde_json::Value>::new());
}

fn idle_journal(incarnation: &str) -> Vec<String> {
    let mut history = fixture("idle");
    let mut first: serde_json::Value = serde_json::from_str(&history[0]).unwrap();
    first["session"]["incarnation"] = incarnation.into();
    history[0] = first.to_string();
    history
}

#[test]
fn file_watch_refuses_an_old_server_on_the_same_endpoint() {
    let server = FakeServer::start("alpha");
    server.set_file("s1", "notes.md", "original", "v1");
    let hub = Hub::new(
        Arc::new(ClientSource::new(config(&server))),
        Wakes::new(|| {}),
        Config::default(),
    );
    let watch = hub.file_requests().watch_file(
        SessionKey::new("alpha", "s1"),
        "notes.md".into(),
        "initial".into(),
        None,
        None,
    );
    wait_for("initial file", WAIT, || watch.slot().load().version == "v1");
    server.set_route(
        "GET",
        "/v1/info",
        200,
        serde_json::json!({"api":ev_protocol::API,"name":"alpha"}),
    );
    server.set_route(
        "GET",
        "/v1/sessions/s1/file",
        200,
        serde_json::json!({"path":"notes.md","content":"legacy change","version":"v2","head_version":"v2"}),
    );
    wait_for("old server is detected", Duration::from_secs(3), || {
        matches!(
            watch.slot().load().error,
            Some(ev_live::FileReadError::UpdateRequired)
        )
    });
    assert_eq!(
        watch.slot().load().file.as_ref().unwrap().content,
        "original"
    );
    let checks = server.seen_where("GET", "/v1/sessions/s1/file").len();
    std::thread::sleep(Duration::from_millis(900));
    assert_eq!(
        server.seen_where("GET", "/v1/sessions/s1/file").len(),
        checks
    );
    drop(watch);
    hub.shutdown();
}

/// A server that does not know the field refuses the whole write.
#[test]
fn a_pull_write_names_its_viewer_only_to_a_server_that_takes_it() {
    use ev_live::github_pulls::{Reply, Request};
    use ev_protocol::github_pulls::{PullChange, PullWrite};

    for (capabilities, expected) in [
        (vec![], serde_json::Value::Null),
        (
            vec![ev_protocol::PULL_WRITE_VIEWER_CAPABILITY],
            serde_json::json!("maya"),
        ),
    ] {
        let server = FakeServer::start("alpha");
        server.set_capabilities(&capabilities);
        server.set_git_hub_repository(serde_json::json!({
            "kind": "git_hub_repository",
            "value": {"web_url": "https://github.com", "owner": "example", "name": "ev"}
        }));
        let id = "a".repeat(32);
        server.set_route(
            "POST",
            "/v1/github/repos/example/ev/operations",
            200,
            serde_json::json!({"id": id, "phase": "applied"}),
        );
        let hub = Hub::new(
            Arc::new(ClientSource::new(config(&server))),
            Wakes::new(|| {}),
            Config::default(),
        );
        let ask = |request| {
            let (tx, rx) = std::sync::mpsc::channel();
            hub.github_pulls("alpha".into(), request, move |reply| {
                let _ = tx.send(reply);
            });
            rx.recv_timeout(WAIT).unwrap().unwrap()
        };
        let resolved = ask(Request::Resolve("/srv/ev".into()));
        let Reply::Resolved(scope) = &*resolved else {
            panic!("the repository resolves");
        };
        let write = PullWrite {
            id: id.clone(),
            number: 42,
            expected_login: Some("maya".into()),
            change: PullChange::Comment { body: "hi".into() },
        };
        ask(Request::Write(scope.clone(), write));
        let sent = server.seen_where("POST", "/v1/github/repos/example/ev/operations");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].body["expected_login"], expected);
        assert_eq!(sent[0].body["body"], "hi");
        hub.shutdown();
    }
}

#[test]
fn file_watch_refuses_an_unmarked_first_read_without_a_route_token() {
    let server = FakeServer::start("alpha");
    server.set_route(
        "GET",
        "/v1/sessions/s1/file",
        200,
        serde_json::json!({"path":"notes.md","content":"legacy","version":"v2","head_version":"v2"}),
    );
    let hub = Hub::new(
        Arc::new(ClientSource::new(config(&server))),
        Wakes::new(|| {}),
        Config::default(),
    );
    let watch = hub.file_requests().watch_file(
        SessionKey::new("alpha", "s1"),
        "notes.md".into(),
        String::new(),
        None,
        None,
    );
    wait_for("unmarked first read", WAIT, || {
        matches!(
            watch.slot().load().error,
            Some(ev_live::FileReadError::UpdateRequired)
        )
    });
    assert!(watch.slot().load().file.is_none());
    drop(watch);
    hub.shutdown();
}

#[test]
fn file_watch_stops_on_old_route_and_resumes_on_a_current_route() {
    let (local, local_addr) = FakeServer::start_loopback("alpha");
    let (first, first_addr) = FakeServer::start_loopback("beta");
    let (old, old_addr) = FakeServer::start_loopback("beta");
    let (last, last_addr) = FakeServer::start_loopback("beta");
    for server in [&first, &last] {
        server.set_route("GET", "/v1/info", 200, serde_json::json!({
            "api": ev_protocol::API, "name": "beta", "capabilities": ["conditional-file-read-v1"]
        }));
    }
    old.set_route(
        "GET",
        "/v1/info",
        200,
        serde_json::json!({"api": ev_protocol::API, "name": "beta"}),
    );
    first.set_file("s1", "notes.md", "first", "v1");
    old.set_route(
        "GET",
        "/v1/sessions/s1/file",
        200,
        serde_json::json!({
            "path": "notes.md", "content": "old", "version": "old"
        }),
    );
    last.set_file("s1", "notes.md", "last", "v2");
    let peers = |address: std::net::SocketAddr| {
        let mut remote = machine("beta", false, None);
        remote["url"] = serde_json::json!(format!("http://{address}"));
        vec![machine("alpha", true, None), remote]
    };
    local.set_machines(peers(first_addr));
    let mut config = ClientConfig::new("file-route-test");
    config.local = ev_client::Endpoint::Tcp(local_addr.to_string());
    config.discover_interval = Duration::from_millis(20);
    let hub = Hub::new(
        Arc::new(ClientSource::new(config)),
        Wakes::new(|| {}),
        Config::default(),
    );
    let watch = hub.file_requests().watch_file(
        SessionKey::new("beta", "s1"),
        "notes.md".into(),
        "initial".into(),
        None,
        None,
    );
    wait_for("first file", WAIT, || {
        watch
            .slot()
            .load()
            .file
            .as_ref()
            .is_some_and(|file| file.content == "first")
    });
    local.set_machines(peers(old_addr));
    wait_for("old route requires update", Duration::from_secs(5), || {
        watch
            .slot()
            .load()
            .error
            .as_ref()
            .is_some_and(|e| e.to_string().to_lowercase().contains("update"))
    });
    assert_eq!(watch.slot().load().file.as_ref().unwrap().content, "first");
    std::thread::sleep(Duration::from_millis(2300));
    assert!(old.seen_where("GET", "/v1/sessions/s1/file").is_empty());
    assert_eq!(old.seen_where("GET", "/v1/info").len(), 1);
    local.set_machines(peers(last_addr));
    wait_for("current route recovers", WAIT, || {
        watch
            .slot()
            .load()
            .file
            .as_ref()
            .is_some_and(|file| file.content == "last")
            && watch.slot().load().error.is_none()
    });
    drop(watch);
    hub.shutdown();
}

/// The sidebar follows the registered endpoint, not an old HTTP poll.
#[test]
fn a_retargeted_catalogue_wakes_and_disarms_the_old_listing() {
    use ev_live::DirectoryUpdate;

    let (local, local_addr) = FakeServer::start_loopback("alpha");
    let (old, old_addr) = FakeServer::start_loopback("beta");
    let (new, new_addr) = FakeServer::start_loopback("beta");
    let peers = |address: std::net::SocketAddr| {
        let mut remote = machine("beta", false, None);
        remote["url"] = serde_json::json!(format!("http://{address}"));
        vec![machine("alpha", true, None), remote]
    };
    local.set_machines(peers(old_addr));
    let row = |title: &str| session(&id(1), title, "idle", "2026-10-18T10:00:00Z");
    old.set_sessions(&[row("Warm old")]);
    new.set_sessions(&[row("Intermediate")]);
    new.set_sessions(&[row("Replacement")]);
    let mut config = ClientConfig::new("catalogue-route-test");
    config.local = ev_client::Endpoint::Tcp(local_addr.to_string());
    config.discover_interval = Duration::from_millis(20);
    config.list_interval = Duration::from_secs(30);
    let source = ClientSource::new(config);
    let cancel = CancellationToken::new();
    let (send, mut receive) = tokio::sync::mpsc::channel(8);
    local.block_on(async {
        async fn next_peer(
            receive: &mut tokio::sync::mpsc::Receiver<DirectoryUpdate>,
        ) -> DirectoryUpdate {
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let update = receive.recv().await.expect("source watch");
                    match &update {
                        DirectoryUpdate::Listing { machine, .. }
                        | DirectoryUpdate::Machine { machine, .. }
                            if machine.as_ref() == "beta" =>
                        {
                            return update;
                        }
                        _ => {}
                    }
                }
            })
            .await
            .expect("replacement must not wait for the old route or next poll")
        }
        let watch = tokio::spawn(source.watch(cancel.clone(), send));
        let expect_listing = |update, title: &str| {
            let DirectoryUpdate::Listing { sessions, .. } = update else {
                panic!("expected a list from beta, got {update:?}");
            };
            assert_eq!(sessions.len(), 1);
            assert_eq!(sessions[0].title.as_ref(), title);
        };
        expect_listing(next_peer(&mut receive).await, "Warm old");
        old.set_sessions(&[row("Stale answer")]);
        let held = old.hold_next_listing();
        source.refresh();
        tokio::time::timeout(Duration::from_secs(3), held.entered)
            .await
            .unwrap()
            .unwrap();
        assert!(
            old.seen_where("GET", "/v1/sessions")[1]
                .if_none_match
                .is_some()
        );
        local.set_machines(peers(new_addr));
        expect_listing(next_peer(&mut receive).await, "Replacement");
        let _ = held.release.send(());
        source.refresh();
        tokio::time::timeout(Duration::from_secs(3), async {
            while new.seen_where("GET", "/v1/sessions").len() < 2 {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .unwrap();
        let new_requests = new.seen_where("GET", "/v1/sessions");
        assert_eq!(new_requests[0].if_none_match, None);
        assert_eq!(new_requests[1].if_none_match.as_deref(), Some("\"3\""));
        assert!(
            tokio::time::timeout(Duration::from_millis(50), next_peer(&mut receive))
                .await
                .is_err()
        );
        cancel.cancel();
        watch.await.unwrap();
    });
}

#[test]
fn an_outstanding_folder_read_follows_a_same_name_endpoint_replacement() {
    let (local, addr) = FakeServer::start_loopback("alpha");
    let (old, old_addr) = FakeServer::start_loopback("beta");
    let (new, new_addr) = FakeServer::start_loopback("beta");
    let peers = |address: std::net::SocketAddr| {
        let mut remote = machine("beta", false, None);
        remote["url"] = serde_json::json!(format!("http://{address}"));
        vec![machine("alpha", true, None), remote]
    };
    let session = id(1);
    let listing = |name| {
        serde_json::json!({
            "path": "", "entries": [{"name": name, "directory": false}], "truncated": false
        })
    };
    old.set_dir(&session, "", listing("old.txt"));
    new.set_dir(&session, "", listing("new.txt"));
    local.set_machines(peers(old_addr));
    let mut config = config(&local);
    config.local = ev_client::Endpoint::Tcp(addr.to_string());
    let rig = rig(config);
    let key = key("beta", &session);
    let mut held = old.hold_next_dir(&session, "");
    let (send, receive) = std::sync::mpsc::channel();
    // One callback models the read joined by any ordinary path request.
    rig.hub.list_dir(&key, "", move |answer| {
        let _ = send.send(answer);
    });
    wait_for("old folder request is held", WAIT, || {
        held.entered.try_recv().is_ok()
    });
    local.set_machines(peers(new_addr));
    let reply = receive
        .recv_timeout(Duration::from_secs(3))
        .expect("replacement must answer before releasing the old request")
        .expect("new endpoint folder");
    assert_eq!(reply.entries[0].name, "new.txt");
    assert!(held.release.send(()).is_ok(), "old response was still held");
    let path = format!("/v1/sessions/{session}/files");
    assert_eq!(old.seen_where("GET", &path).len(), 1);
    assert_eq!(new.seen_where("GET", &path).len(), 1);
    assert!(matches!(
        receive.recv_timeout(Duration::from_millis(100)),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected),
    ));
    rig.hub.shutdown();
}

#[test]
fn a_queued_folder_completion_cannot_be_adopted_after_retarget() {
    let (local, addr) = FakeServer::start_loopback("alpha");
    let (old, old_addr) = FakeServer::start_loopback("beta");
    let (new, new_addr) = FakeServer::start_loopback("beta");
    let peers = |address: std::net::SocketAddr| {
        let mut remote = machine("beta", false, None);
        remote["url"] = serde_json::json!(format!("http://{address}"));
        vec![machine("alpha", true, None), remote]
    };
    let session = id(1);
    let listing = |name| {
        serde_json::json!({
            "path": "", "entries": [{"name": name, "directory": false}], "truncated": false
        })
    };
    old.set_dir(&session, "", listing("old.txt"));
    new.set_dir(&session, "", listing("new.txt"));
    local.set_machines(peers(old_addr));
    let mut config = config(&local);
    config.local = ev_client::Endpoint::Tcp(addr.to_string());
    let rig = rig(config);
    let key = key("beta", &session);
    let read = || {
        let (send, receive) = std::sync::mpsc::channel();
        rig.hub
            .list_dir_routed(&key, "", Arc::default(), move |answer| {
                let _ = send.send(answer);
            });
        receive.recv_timeout(WAIT).unwrap()
    };
    // A completed response sits in the consumer's mailbox until explicit
    // discovery has installed the replacement. No timers in this ordering.
    let old_mail = read();
    let url = format!("/v1/sessions/{session}/files");
    assert_eq!(old.seen_where("GET", &url).len(), 1);
    local.set_machines(peers(new_addr));
    local
        .block_on(rig.source.refresh_machine("beta".into()))
        .unwrap();
    assert!(
        old_mail.take_current().is_none(),
        "late A must not be painted"
    );
    let replacement = read().take_current().unwrap().unwrap();
    assert_eq!(replacement.entries[0].name, "new.txt");
    assert_eq!(new.seen_where("GET", &url).len(), 1);
    rig.hub.shutdown();
}

#[test]
fn a_refresh_while_waiting_for_the_file_lane_is_covered_by_the_first_get() {
    use std::sync::atomic::{AtomicU64, Ordering};

    let local = FakeServer::start("alpha");
    let rig = rig(config(&local));
    let session = id(1);
    let key = key("alpha", &session);
    let mut held = Vec::new();
    // Fill the background lane without using the two interactive slots.
    for n in 0..ev_live::FILE_REQUESTS - 2 {
        let path = format!("held-{n}");
        let mut gate = local.hold_next_dir(&session, &path);
        rig.hub.list_dir(&key, &path, |_| {});
        wait_for("background slot held", WAIT, || {
            gate.entered.try_recv().is_ok()
        });
        held.push(gate);
    }
    local.set_dir(
        &session,
        "queued",
        serde_json::json!({
            "path": "queued", "entries": [], "truncated": false
        }),
    );
    let generation = Arc::new(AtomicU64::new(0));
    let (send, receive) = std::sync::mpsc::channel();
    rig.hub
        .list_dir_routed(&key, "queued", generation.clone(), move |answer| {
            let _ = send.send(answer);
        });
    generation.fetch_add(1, Ordering::Relaxed);
    held.pop().unwrap().release.send(()).unwrap();
    let reply = receive.recv_timeout(WAIT).unwrap();
    assert_eq!(reply.dispatched_refresh(), Some(1));
    assert_eq!(reply.take_current().unwrap().unwrap().path, "queued");
    let url = format!("/v1/sessions/{session}/files");
    assert_eq!(local.seen_where("GET", &url).len(), held.len() + 2);
    for gate in held {
        gate.release.send(()).unwrap();
    }
    rig.hub.shutdown();
}

#[test]
fn deferred_status_never_retargets_or_outlives_its_listing_route() {
    let (local, addr) = FakeServer::start_loopback("alpha");
    let (a, a_addr) = FakeServer::start_loopback("beta");
    let (b, b_addr) = FakeServer::start_loopback("beta");
    let advertise = |address: std::net::SocketAddr| {
        let mut remote = machine("beta", false, None);
        remote["url"] = serde_json::json!(format!("http://{address}"));
        local.set_machines(vec![machine("alpha", true, None), remote]);
    };
    let session = id(1);
    a.set_dir(
        &session,
        "",
        serde_json::json!({
            "path": "", "entries": [{"name": "a.txt", "directory": false}],
            "truncated": false, "git_deferred": true
        }),
    );
    a.set_dir_status(
        &session,
        "",
        serde_json::json!({"path": "", "entries": {"a.txt": "M"}}),
    );
    b.set_dir_status(
        &session,
        "",
        serde_json::json!({"path": "", "entries": {"a.txt": "D"}}),
    );
    advertise(a_addr);
    let mut config = config(&local);
    config.local = ev_client::Endpoint::Tcp(addr.to_string());
    let rig = rig(config);
    let key = key("beta", &session);
    let (send, receive) = std::sync::mpsc::channel();
    rig.hub
        .list_dir_routed(&key, "", Arc::default(), move |answer| {
            let _ = send.send(answer);
        });
    let listing = receive.recv_timeout(WAIT).unwrap();
    let route = listing.route().unwrap();
    assert!(listing.take_current().unwrap().unwrap().git_deferred);
    let status = || {
        let (send, receive) = std::sync::mpsc::channel();
        rig.hub
            .file_status_for_listing(&key, "", Some(route.clone()), move |answer| {
                let _ = send.send(answer);
            });
        receive.recv_timeout(WAIT).unwrap()
    };
    assert_eq!(
        status().take_current().unwrap().unwrap().entries["a.txt"],
        "M"
    );
    let queued = status();
    advertise(b_addr);
    local
        .block_on(rig.source.refresh_machine("beta".into()))
        .unwrap();
    assert!(
        queued.take_current().is_none(),
        "obsolete status was already queued"
    );
    assert!(
        status().take_current().is_none(),
        "obsolete request must not reroute"
    );
    let url = format!("/v1/sessions/{session}/files/status");
    assert_eq!(a.seen_where("GET", &url).len(), 2);
    assert!(b.seen_where("GET", &url).is_empty());
    rig.hub.shutdown();
}

#[test]
fn phone_pairing_uses_only_the_selected_machines_route() {
    let local = FakeServer::start("alpha");
    let ssh = FakeServer::start("ssh:beta");
    let (http, address) = FakeServer::start_loopback("gamma");
    let url = format!("http://{address}");
    let mut remote = machine("gamma", false, None);
    remote["url"] = serde_json::json!(url);
    local.set_machines(vec![
        machine("alpha", true, None),
        machine("ssh:beta", false, Some(ssh.path())),
        remote,
    ]);
    local.set_route(
        "GET",
        "/v1/pairing",
        200,
        serde_json::json!({"address":"http://192.0.2.1:7449", "token":"local-test-token"}),
    );
    let source = ClientSource::new(config(&local));
    local.block_on(async {
        let target = source.phone_pairing("alpha".into()).await.unwrap().unwrap();
        assert_eq!(target.address, "http://192.0.2.1:7449");
        assert_eq!(target.token, "local-test-token");
        let target = source.phone_pairing("gamma".into()).await.unwrap().unwrap();
        assert_eq!(target.address, url);
        assert_eq!(target.token, "");
        assert!(
            source
                .phone_pairing("ssh:beta".into())
                .await
                .unwrap()
                .is_none()
        );
    });
    assert_eq!(local.seen_where("GET", "/v1/pairing").len(), 1);
    assert!(http.seen_where("GET", "/v1/pairing").is_empty());
    assert!(ssh.seen_where("GET", "/v1/pairing").is_empty());
}

fn read_pinned_image(
    images: &ev_live::DocumentImages,
    request: &DocumentImageRequest,
    route: ev_live::DirectoryRoute,
) -> Result<Arc<[u8]>, RequestError> {
    let (send, receive) = std::sync::mpsc::channel();
    images.try_load_on(
        request.clone(),
        Some(route),
        CancellationToken::new(),
        move |answer| {
            let _ = send.send(answer);
        },
    );
    receive.recv_timeout(WAIT).unwrap()
}

#[test]
fn document_images_refuse_unverified_or_obsolete_routes() {
    let alpha = FakeServer::start("alpha");
    let old = FakeServer::start("ssh:beta");
    let new = FakeServer::start("ssh:beta");
    let session = id(1);
    let path = "docs/assets/scene + #1.png";
    let root = "/workspaces/alpha + beta";
    old.set_image(&session, path, Some(root), b"old bytes");
    new.set_image(&session, path, Some(root), b"new bytes");
    let peers = |server: &FakeServer| {
        vec![
            machine("alpha", true, None),
            machine("ssh:beta", false, Some(server.path())),
        ]
    };
    alpha.set_machines(peers(&old));
    let mut config = config(&alpha);
    config.forget_after = Duration::from_millis(300);
    let rig = rig(config);
    let images = rig.hub.document_images();
    let request = DocumentImageRequest {
        session: key("ssh:beta", &session),
        root: root.into(),
        document: "docs/readme.md".into(),
        path: path.into(),
    };
    let load = |request, cancel| {
        let (send, receive) = std::sync::mpsc::channel();
        images.load(request, cancel, move |answer| {
            let _ = send.send(answer);
        });
        receive
    };
    let read = |request| load(request, CancellationToken::new());
    let changed = RequestError::new("The machine connection changed");

    let mut held = old.hold_next_image(&session, path);
    let pending = read(request.clone());
    wait_for("the old raster read is held", WAIT, || {
        held.entered.try_recv().is_ok()
    });
    alpha.set_machines(peers(&new));
    assert_eq!(pending.recv_timeout(WAIT).unwrap(), Err(changed.clone()));
    let _ = held.release.send(());

    let bytes = read(request.clone()).recv_timeout(WAIT).unwrap().unwrap();
    assert_eq!(bytes.as_ref(), b"new bytes");
    let mut held = new.hold_next_image(&session, path);
    let cancel = CancellationToken::new();
    let pending = load(request.clone(), cancel.clone());
    wait_for("the cancellable read is held", WAIT, || {
        held.entered.try_recv().is_ok()
    });
    cancel.cancel();
    assert_eq!(
        pending.recv_timeout(WAIT),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
    );
    let _ = held.release.send(());

    new.set_image(&session, path, None, b"old server bytes");
    assert_eq!(
        read(request.clone()).recv_timeout(WAIT).unwrap(),
        Err(RequestError::new("The image is unavailable"))
    );
    assert!(
        new.seen_where("GET", &format!("/v1/sessions/{session}/image"))
            .is_empty(),
        "an older server never receives a legacy image read"
    );

    let pin = || rig.hub.document_image_route("ssh:beta").unwrap();
    let read_pinned = |route| read_pinned_image(&images, &request, route);
    let old_registration = pin();
    new.set_image(&session, path, Some(root), b"stale bytes");
    let mut held = new.hold_next_image(&session, path);
    let pending = read(request.clone());
    wait_for("the second raster read is held", WAIT, || {
        held.entered.try_recv().is_ok()
    });
    alpha.set_machines(vec![machine("alpha", true, None)]);
    let registered = || {
        rig.source
            .peers()
            .is_some_and(|names| names.iter().any(|name| &**name == "ssh:beta"))
    };
    wait_for("the second route is gone", WAIT, || !registered());
    alpha.set_machines(peers(&new));
    new.set_image(&session, path, Some(root), b"new registration bytes");
    wait_for("the same endpoint is registered again", WAIT, registered);
    // the former registration cannot respond even if the endpoint and
    // its beacon generation were reused, or newer replies arrive first.
    assert_eq!(pending.recv_timeout(WAIT).unwrap(), Err(changed.clone()));
    let image_url = format!("/v1/sessions/{session}/document/image");
    let reads = new.seen_where("GET", &image_url).len();
    assert_eq!(read_pinned(old_registration), Err(changed));
    assert_eq!(new.seen_where("GET", &image_url).len(), reads);
    let bytes = read_pinned(pin()).unwrap();
    assert_eq!(bytes.as_ref(), b"new registration bytes");
    assert_eq!(new.seen_where("GET", &image_url).len(), reads + 1);
    let _ = held.release.send(());
    rig.hub.shutdown();
}

fn config(server: &FakeServer) -> ClientConfig {
    let mut config = ClientConfig::new("test-client").socket(server.path());
    config.list_interval = Duration::from_millis(40);
    config.discover_interval = Duration::from_millis(200);
    config
}

struct Rig {
    source: Arc<ClientSource>,
    hub: Hub,
}

fn rig(config: ClientConfig) -> Rig {
    let source = Arc::new(ClientSource::new(config));
    let hub = Hub::new(
        Arc::clone(&source) as Arc<dyn Source>,
        Wakes::new(|| {}),
        Config {
            workers: 2,
            client: "test-client".into(),
            shutdown_grace: Duration::from_millis(500),
            retain_closed: 0,
            ..Config::default()
        },
    );
    Rig { source, hub }
}

fn key(machine: &str, id: &str) -> SessionKey {
    SessionKey::new(machine, id)
}

fn live(slot: &Slot<SessionSnap>) -> Arc<SessionSnap> {
    let start = Instant::now();
    while slot.load().status != Status::Live {
        let snap = slot.load();
        assert!(
            start.elapsed() < WAIT,
            "the follow did not reach live: {:?}, seq {}, {} rows",
            snap.status,
            snap.seq,
            snap.rows.len()
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    slot.load()
}

/// What rows say, apart from their ids and revisions.
fn bodies(snap: &SessionSnap) -> Vec<String> {
    snap.rows
        .iter()
        .map(|row| format!("{:?}", row.body))
        .collect()
}

/// The fixture's visible rows replay unchanged, but file actions must use
/// the currently routed machine, not the reference follow's route.
fn assert_replayed_file_route(moved: &SessionSnap, reference: &SessionSnap, session: &SessionKey) {
    use ev_live::RowBody;
    use ev_live::row::model::FileTarget;
    let files = |snap: &SessionSnap| -> Vec<FileTarget> {
        snap.rows
            .iter()
            .filter_map(|row| match &*row.body {
                RowBody::Tool(tool) => tool.file_target.as_deref().cloned(),
                _ => None,
            })
            .collect()
    };
    let reference_files = files(reference);
    assert_eq!(reference_files.len(), 1, "fixture has one recorded file");
    let original = &reference_files[0];
    // Fake endpoints serve a shared journal header independently of their
    // URL IDs. The recorded file identity stays the same across replay.
    let header: serde_json::Value = serde_json::from_str(&fixture("idle")[0]).unwrap();
    let recorded_id = header["session"]["id"].as_str().unwrap();
    assert_eq!(original.session, key("alpha", recorded_id));
    let mut expected = original.clone();
    expected.session.machine = Arc::clone(&session.machine);
    assert_eq!(
        files(moved),
        [expected.clone()],
        "file action follows the new machine"
    );
    let original = format!("{original:?}");
    let expected = format!("{expected:?}");
    let expected_rows: Vec<_> = bodies(reference)
        .into_iter()
        .map(|row| row.replace(&original, &expected))
        .collect();
    assert_eq!(bodies(moved), expected_rows, "all other row contents match");
}

fn error_notes(snap: &SessionSnap) -> usize {
    bodies(snap)
        .iter()
        .filter(|body| body.contains("Could not read event "))
        .count()
}

fn last_seq(lines: &[String]) -> u64 {
    let last: serde_json::Value = serde_json::from_str(lines.last().expect("a line")).unwrap();
    last["seq"].as_u64().unwrap()
}

fn id(n: usize) -> String {
    format!("{n:032x}")
}

#[test]
fn fork_routes_to_source_machine_and_can_create_an_idle_target() {
    let local = FakeServer::start("alpha");
    let remote = FakeServer::start("ssh:beta");
    remote.set_capabilities(&[ev_protocol::SESSION_INPUTS_CAPABILITY]);
    local.set_machines(vec![
        machine("alpha", true, None),
        machine("ssh:beta", false, Some(remote.path())),
    ]);
    let source = key("ssh:beta", &id(1));
    let target = id(2);
    let route = format!("/v1/sessions/{}/forks", source.id);
    let rig = rig(config(&local));
    let request = ForkRequest {
        target: target.clone(),
        seq: 37,
        created: false,
        source_incarnation: Some("source-life".into()),
        source_binding: None,
        incarnation: Some("fork-life".into()),
        input: None,
    };
    let send = || {
        let (tx, rx) = std::sync::mpsc::channel();
        rig.hub.fork(&source, request.clone(), move |answer| {
            tx.send(answer).unwrap();
        });
        rx.recv_timeout(WAIT).unwrap()
    };
    remote.set_route(
        "POST",
        &route,
        400,
        serde_json::json!({"code":"invalid","error":"bad cut"}),
    );
    assert_eq!(send(), Err(RequestError::new("bad cut")));
    remote.set_route("POST", &route, 0, serde_json::Value::Null);
    assert!(send().unwrap_err().is_uncertain());
    remote.set_route(
        "POST",
        &route,
        200,
        session(&target, "fork", "idle", "2026-10-18T12:00:00Z"),
    );
    let result = send().unwrap();
    assert_eq!(result.target, key("ssh:beta", &target));
    assert_eq!(result.first_input, Ok(()));
    assert!(local.seen_where("POST", "/v1/sessions/").is_empty());
    let posts = remote.seen_where("POST", "/v1/sessions/");
    assert_eq!(posts.len(), 3);
    for post in posts {
        assert_eq!(post.path, route);
        assert_eq!(
            post.body,
            serde_json::json!({"id": target, "seq": 37, "expected_incarnation": "source-life"})
        );
    }
}

#[test]
fn fork_reports_uncertain_first_input_and_retries_once_with_the_frozen_identity() {
    let server = FakeServer::start("alpha");
    server.set_capabilities(&[ev_protocol::SESSION_INPUTS_CAPABILITY]);
    let rig = rig(config(&server));
    let source = key("alpha", &id(1));
    let target = id(2);
    let input = id(3);
    server.set_journal(&target, idle_journal("fork-life"));
    let forks = format!("/v1/sessions/{}/forks", source.id);
    let blobs = format!("/v1/sessions/{target}/incarnations/fork-life/blobs");
    let commands = format!("/v1/sessions/{target}/commands");
    server.set_route("POST", &forks, 200, {
        let mut info = session(&target, "fork", "idle", "2026-10-18T12:00:00Z");
        info["incarnation"] = "fork-life".into();
        info
    });
    server.set_route(
        "POST",
        &blobs,
        200,
        serde_json::json!({"ref":"hash","mime":"image/png"}),
    );
    let request = |created| ForkRequest {
        target: target.clone(),
        seq: 12,
        created,
        source_incarnation: Some("source-life".into()),
        source_binding: None,
        incarnation: Some("fork-life".into()),
        input: Some(ForkInput {
            id: input.clone(),
            text: String::new(),
            images: ["z.png", "a.png"]
                .map(|name| ForkImage {
                    attachment: ev_protocol::Attachment {
                        reference: "hash".into(),
                        name: name.into(),
                        mime: "image/png".into(),
                        ..Default::default()
                    },
                    bytes: Arc::from(&b"frozen image bytes"[..]),
                })
                .into(),
        }),
    };
    let send = |created| {
        let (tx, rx) = std::sync::mpsc::channel();
        rig.hub.fork(&source, request(created), move |answer| {
            tx.send(answer).unwrap();
        });
        rx.recv_timeout(WAIT).unwrap().unwrap()
    };
    server.fault([Fault::Drop, Fault::Drop, Fault::Drop]);
    let result = send(false);
    assert_eq!(result.target, key("alpha", &target));
    assert!(result.first_input.unwrap_err().is_uncertain());
    assert_eq!(
        server.commands(&target).len(),
        3,
        "bounded retries keep the frozen input"
    );
    assert_eq!(send(true).first_input, Ok(()));

    let posts = server.seen_where("POST", "/v1/sessions/");
    assert_eq!(
        posts
            .iter()
            .map(|post| post.path.as_str())
            .collect::<Vec<_>>(),
        [
            &forks, &blobs, &blobs, &commands, &commands, &commands, &blobs, &blobs, &commands
        ]
    );
    for post in posts.iter().filter(|post| post.path == blobs) {
        assert_eq!(post.raw, b"frozen image bytes");
        assert_eq!(post.content_type, "image/png");
    }
    let inputs = server.commands(&target);
    assert!(inputs.iter().all(|input| *input == inputs[0]));
    assert_eq!(inputs[0]["expected_incarnation"], "fork-life");
    assert_eq!(inputs[0]["type"], "input.submit");
    assert_eq!(inputs[0]["id"], input);
    assert_eq!(inputs[0]["attachments"][0]["name"], "z.png");
    assert_eq!(inputs[0]["attachments"][1]["name"], "a.png");
}

#[test]
fn fork_creation_requires_and_sends_the_selected_source_incarnation() {
    let server = FakeServer::start("alpha");
    server.set_capabilities(&[ev_protocol::SESSION_INPUTS_CAPABILITY]);
    let rig = rig(config(&server));
    let source = key("alpha", &id(1));
    let target = id(2);
    let path = format!("/v1/sessions/{}/forks", source.id);
    server.set_route("POST", &path, 409, serde_json::json!({"code":"conflict", "reason":"session_incarnation_mismatch", "error":"source changed"}));
    for expected in [None, Some("old-source".to_owned())] {
        let request = ForkRequest {
            target: target.clone(),
            seq: 12,
            created: false,
            source_incarnation: expected,
            source_binding: None,
            incarnation: None,
            input: None,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        rig.hub
            .fork(&source, request, move |answer| tx.send(answer).unwrap());
        assert!(rx.recv_timeout(WAIT).unwrap().is_err());
    }
    let posts = server.seen_where("POST", &path);
    assert_eq!(posts.len(), 1, "missing source identity cannot dispatch");
    assert_eq!(posts[0].body["expected_incarnation"], "old-source");
}

#[test]
fn fork_creation_does_not_follow_a_replaced_source_route() {
    let local = FakeServer::start("alpha");
    let old = FakeServer::start("ssh:beta");
    let replacement = FakeServer::start("ssh:beta");
    let session = id(1);
    old.set_journal(&session, idle_journal("source-life"));
    replacement.set_journal(&session, idle_journal("source-life"));
    old.set_capabilities(&[ev_protocol::SESSION_INPUTS_CAPABILITY]);
    replacement.set_capabilities(&[ev_protocol::SESSION_INPUTS_CAPABILITY]);
    local.set_machines(vec![
        machine("alpha", true, None),
        machine("ssh:beta", false, Some(old.path())),
    ]);
    let rig = rig(config(&local));
    let source = key("ssh:beta", &session);
    live(&rig.hub.open(source.clone()));
    let binding = rig.hub.submit_binding(&source);
    assert_eq!(binding.incarnation(), Some("source-life"));
    local.set_machines(vec![
        machine("alpha", true, None),
        machine("ssh:beta", false, Some(replacement.path())),
    ]);
    local
        .block_on(rig.source.refresh_machine("ssh:beta".into()))
        .unwrap();
    let request = ForkRequest {
        target: id(2),
        seq: 1,
        created: false,
        source_incarnation: Some("source-life".into()),
        source_binding: Some(binding),
        incarnation: None,
        input: None,
    };
    let (tx, rx) = std::sync::mpsc::channel();
    rig.hub
        .fork(&source, request, move |answer| tx.send(answer).unwrap());
    assert!(rx.recv_timeout(WAIT).unwrap().is_err());
    assert!(old.seen_where("POST", "/v1/sessions/").is_empty());
    assert!(replacement.seen_where("POST", "/v1/sessions/").is_empty());
}

#[test]
fn fork_retry_rejects_missing_or_replaced_target_incarnation() {
    let server = FakeServer::start("alpha");
    server.set_capabilities(&[ev_protocol::SESSION_INPUTS_CAPABILITY]);
    let rig = rig(config(&server));
    let source = key("alpha", &id(1));
    let target = id(2);
    server.set_journal(&target, idle_journal("replacement"));
    for incarnation in [None, Some("first".to_owned())] {
        for with_image in [false, true] {
            let request = ForkRequest {
                target: target.clone(),
                seq: 12,
                created: true,
                source_incarnation: Some("source-life".into()),
                source_binding: None,
                incarnation: incarnation.clone(),
                input: Some(ForkInput {
                    id: id(3),
                    text: "draft".into(),
                    images: if with_image {
                        vec![ForkImage {
                            attachment: ev_protocol::Attachment {
                                reference: "hash".into(),
                                name: "a.png".into(),
                                mime: "image/png".into(),
                                ..Default::default()
                            },
                            bytes: Arc::from(&b"image"[..]),
                        }]
                    } else {
                        vec![]
                    },
                }),
            };
            let (tx, rx) = std::sync::mpsc::channel();
            rig.hub
                .fork(&source, request, move |answer| tx.send(answer).unwrap());
            let result = rx.recv_timeout(WAIT).unwrap().unwrap();
            assert!(result.first_input.is_err());
        }
    }
    let posts = server.seen_where("POST", "/v1/sessions/");
    assert_eq!(posts.len(), 2, "missing identity must send nothing");
    assert!(
        posts
            .iter()
            .any(|post| post.path.ends_with("/incarnations/first/blobs"))
    );
    let commands = server.commands(&target);
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0]["expected_incarnation"], "first");
    assert!(
        server
            .seen_where("POST", &format!("/v1/sessions/{target}/blobs"))
            .is_empty()
    );
}

#[test]
fn invalid_fork_input_posts_nothing_even_when_the_target_is_already_confirmed() {
    let server = FakeServer::start("alpha");
    let rig = rig(config(&server));
    let source = key("alpha", &id(1));
    let target = id(2);
    server.set_route(
        "POST",
        &format!("/v1/sessions/{}/forks", source.id),
        200,
        session(&target, "fork", "idle", "2026-10-18T12:00:00Z"),
    );
    for (input_id, text) in [
        (id(3), "   ".to_owned()),
        (id(3), "x".repeat(ev_protocol::MAX_INPUT_TEXT + 1)),
        ("bad input id".into(), "valid text".into()),
    ] {
        for created in [false, true] {
            let request = ForkRequest {
                target: target.clone(),
                seq: 12,
                created,
                source_incarnation: Some("source-life".into()),
                source_binding: None,
                incarnation: Some("fork-life".into()),
                input: Some(ForkInput {
                    id: input_id.clone(),
                    text: text.clone(),
                    images: vec![],
                }),
            };
            let (tx, rx) = std::sync::mpsc::channel();
            rig.hub
                .fork(&source, request, move |answer| tx.send(answer).unwrap());
            let result = rx.recv_timeout(WAIT).unwrap();
            assert!(server.seen_where("POST", "/v1/sessions/").is_empty());
            let error = RequestError::new("invalid first input for the fork");
            if created {
                let forked = result.unwrap();
                assert_eq!(forked.target, key("alpha", &target));
                assert_eq!(forked.first_input, Err(error));
            } else {
                assert_eq!(result, Err(error));
            }
        }
    }
}

// ---- follows ----

#[test]
fn every_fixture_reaches_live_with_the_journals_last_sequence() {
    let server = FakeServer::start("alpha");
    let rig = rig(config(&server));
    let names = [
        "approval",
        "child",
        "continuous-shell",
        "edge",
        "facts",
        "idle",
        "interrupted",
        "multiturn",
        "plan",
        "question",
        "shell",
        "subagent",
        "tests",
        "timed-child",
        "timed",
        "timeline-study",
    ];
    let slots: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(n, name)| {
            let lines = fixture(name);
            let want = last_seq(&lines);
            server.set_journal(&id(n), lines);
            (rig.hub.open(key("alpha", &id(n))), want, *name)
        })
        .collect();
    for (slot, want, name) in &slots {
        let snap = live(slot);
        assert_eq!(snap.seq, *want, "{name}");
        assert!(!snap.rows.is_empty(), "{name} has rows");
        assert_eq!(snap.reset_epoch, 0, "{name}");
    }
    rig.hub.shutdown();
}

#[test]
fn a_dropped_connection_resumes_from_the_cursor_without_a_gap_or_a_repeat() {
    let server = FakeServer::start("alpha");
    let lines = fixture("idle");
    server.set_journal(&id(1), lines.clone());
    server.set_journal(&id(2), lines.clone());
    server.script(&id(2), [Attempt::DropAfter(5)]);
    let rig = rig(config(&server));
    let steady = rig.hub.open(key("alpha", &id(1)));
    let steady = live(&steady);
    let cut = rig.hub.open(key("alpha", &id(2)));
    let cut = live(&cut);
    assert_eq!(cut.seq, last_seq(&lines));
    assert_eq!(error_notes(&cut), 0, "no error notes");
    assert_eq!(bodies(&cut), bodies(&steady), "the same rows");
    let afters: Vec<String> = server
        .seen_where("GET", &format!("/v1/sessions/{}/events", id(2)))
        .into_iter()
        .map(|s| s.path)
        .collect();
    assert_eq!(afters.len(), 2, "{afters:?}");
    assert!(afters[0].ends_with("after=0"), "{afters:?}");
    assert!(afters[1].ends_with("after=5"), "{afters:?}");
    rig.hub.shutdown();
}

#[test]
fn a_refused_cursor_restarts_from_zero_and_ends_with_the_right_rows() {
    let server = FakeServer::start("alpha");
    let lines = fixture("idle");
    server.set_journal(&id(1), lines.clone());
    let rig = rig(config(&server));
    let slot = rig.hub.open(key("alpha", &id(1)));
    assert_eq!(live(&slot).seq, last_seq(&lines));
    // the journal shrinks (it was replaced) and the connection drops: the
    // cursor is past the end now.
    let shorter = lines[..9].to_vec();
    server.set_journal(&id(1), shorter.clone());
    server.set_journal(&id(2), shorter.clone());
    server.drop_streams();
    wait_for("the reset", WAIT, || slot.load().reset_epoch == 1);
    let snap = live(&slot);
    assert_eq!(snap.seq, last_seq(&shorter));
    let reference = rig.hub.open(key("alpha", &id(2)));
    assert_eq!(bodies(&snap), bodies(&live(&reference)));
    assert_eq!(error_notes(&snap), 0);
    rig.hub.shutdown();
}

#[test]
fn a_session_that_is_missing_and_then_present_recovers_through_the_supervisor() {
    let server = FakeServer::start("alpha");
    server.set_journal(&id(1), fixture("idle"));
    server.script(&id(1), [Attempt::NotFound, Attempt::NotFound]);
    let rig = rig(config(&server));
    let slot = rig.hub.open(key("alpha", &id(1)));
    let snap = live(&slot);
    assert_eq!(snap.seq, last_seq(&fixture("idle")));
    // two refusals, then the stream: three requests, the supervisor's
    // backoff between them, and `Missing` never published.
    assert_eq!(
        server
            .seen_where("GET", &format!("/v1/sessions/{}/events", id(1)))
            .len(),
        3
    );
    rig.hub.shutdown();
}

#[test]
fn a_moved_follow_retains_cursor_when_both_endpoints_name_the_same_lineage() {
    let alpha = FakeServer::start("alpha");
    let old = FakeServer::start("ssh:beta");
    let new = FakeServer::start("ssh:beta");
    let lines = fixture("idle");
    // the old endpoint has the first part of the journal; the new one the
    // same journal and what came after.
    old.set_journal(&id(1), lines[..9].to_vec());
    new.set_journal(&id(1), lines.clone());
    alpha.set_journal(&id(2), lines.clone());
    alpha.set_machines(vec![
        machine("alpha", true, None),
        machine("ssh:beta", false, Some(old.path())),
    ]);
    let rig = rig(config(&alpha));
    let session = key("ssh:beta", &id(1));
    let slot = rig.hub.open(session.clone());
    let shown = live(&slot);
    assert_eq!(shown.seq, last_seq(&lines[..9]));
    let (_, old_route) = rig.hub.voice_route(&session, &shown).expect("old session");
    let mut replacement = new.hold_next_live(&session.id);
    wait_for("the stream is open", WAIT, || old.open_streams() == 1);
    // discovery moves the machine.
    alpha.set_machines(vec![
        machine("alpha", true, None),
        machine("ssh:beta", false, Some(new.path())),
    ]);
    wait_for("replacement replay held before live", WAIT, || {
        replacement.entered.try_recv().is_ok()
    });
    assert!(!old_route.is_current());
    assert!(rig.hub.voice_route(&session, &shown).is_none());
    assert!(rig.hub.voice_route(&session, &slot.load()).is_none());
    let _ = replacement.release.send(());
    wait_for("the follow reaches the end", WAIT, || {
        slot.load().seq == last_seq(&lines)
    });
    let snap = live(&slot);
    assert!(
        rig.hub.voice_route(&session, &shown).is_none(),
        "a click from the old snapshot cannot open a room on the replacement"
    );
    let (client, _) = rig
        .hub
        .voice_route(&session, &snap)
        .expect("replacement live");
    assert_eq!(
        client.endpoint(),
        &ev_client::Endpoint::Socket(new.path().into())
    );
    let reference = rig.hub.open(key("alpha", &id(2)));
    assert_replayed_file_route(&snap, &live(&reference), &session);
    assert_eq!(snap.reset_epoch, 0, "the named journal is unchanged");
    assert_eq!(error_notes(&snap), 0, "no gap or repeat");
    let afters: Vec<String> = new
        .seen_where("GET", &format!("/v1/sessions/{}/events", id(1)))
        .into_iter()
        .map(|s| s.path)
        .collect();
    assert_eq!(afters.len(), 1, "{afters:?}");
    assert!(
        afters[0].ends_with(&format!("after={}", last_seq(&lines[..9]))),
        "continue the same named journal on a new endpoint: {afters:?}"
    );
    // the old endpoint is not asked again: its stream is gone and its
    // connections stop counting.
    wait_for("the old stream is closed", WAIT, || old.open_streams() == 0);
    std::thread::sleep(Duration::from_millis(300));
    let before = old.connections();
    old.drop_streams();
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(old.connections(), before, "the old endpoint is left alone");
    rig.hub.shutdown();
}

#[test]
fn a_machine_that_goes_and_returns_at_the_same_endpoint_does_not_restart_its_follows() {
    let alpha = FakeServer::start("alpha");
    let beta = FakeServer::start("ssh:beta");
    let lines = fixture("idle");
    beta.set_journal(&id(1), lines.clone());
    beta.set_sessions(&entries("bb", 2, "idle"));
    let both = vec![
        machine("alpha", true, None),
        machine("ssh:beta", false, Some(beta.path())),
    ];
    alpha.set_machines(both.clone());
    let mut config = config(&alpha);
    config.forget_after = Duration::from_millis(300);
    let rig = rig(config);
    let session = key("ssh:beta", &id(1));
    let slot = rig.hub.open(session.clone());
    let shown = live(&slot);
    let (_, original) = rig.hub.voice_route(&session, &shown).unwrap();
    wait_for("beta lists", WAIT, || directory(&rig).total == 2);
    wait_for("the stream is open", WAIT, || beta.open_streams() == 1);
    let streams = beta
        .seen_where("GET", &format!("/v1/sessions/{}/events", id(1)))
        .len();
    // beta is dropped and forgotten, then returns where it was.
    alpha.set_machines(vec![machine("alpha", true, None)]);
    wait_for("beta is forgotten", WAIT, || directory(&rig).total == 0);
    assert!(rig.hub.voice_route(&session, &shown).is_none());
    assert!(!original.is_current());
    alpha.set_machines(both);
    wait_for("beta is back", WAIT, || directory(&rig).total == 2);
    std::thread::sleep(Duration::from_millis(500));
    let after = beta
        .seen_where("GET", &format!("/v1/sessions/{}/events", id(1)))
        .len();
    assert!(rig.hub.voice_route(&session, &shown).is_some());
    assert_eq!(after, streams, "the open follow was left alone");
    assert_eq!(beta.open_streams(), 1);
    rig.hub.close(&session);
    assert!(rig.hub.voice_route(&session, &shown).is_none());
    rig.hub.shutdown();
}

#[test]
fn a_session_that_was_live_and_goes_missing_resumes_from_its_cursor() {
    let server = FakeServer::start("alpha");
    let lines = fixture("idle");
    server.set_journal(&id(1), lines.clone());
    server.set_journal(&id(2), lines.clone());
    let rig = rig(config(&server));
    let slot = rig.hub.open(key("alpha", &id(1)));
    assert_eq!(live(&slot).seq, last_seq(&lines));
    // the connection drops, the session answers 404 for a while, then it
    // is back, with one more record than before.
    server.script(&id(1), [Attempt::NotFound, Attempt::NotFound]);
    server.drop_streams();
    let mut more = lines.clone();
    more.push(
        r#"{"seq":99,"time":"2026-10-18T10:00:00Z","type":"input","input":{"id":"late","text":"hi","mode":"queue"}}"#
            .into(),
    );
    more[lines.len()] = more[lines.len()].replace("99", &(last_seq(&lines) + 1).to_string());
    server.set_journal(&id(1), more.clone());
    server.set_journal(&id(2), more.clone());
    wait_for("the follow catches up", WAIT, || {
        slot.load().seq == last_seq(&more) && slot.load().status == Status::Live
    });
    let snap = slot.load();
    assert_eq!(error_notes(&snap), 0, "no error rows");
    assert_eq!(snap.reset_epoch, 0, "no reset");
    let reference = rig.hub.open(key("alpha", &id(2)));
    assert_eq!(
        bodies(&snap),
        bodies(&live(&reference)),
        "an uninterrupted follow's rows"
    );
    let afters: Vec<String> = server
        .seen_where("GET", &format!("/v1/sessions/{}/events", id(1)))
        .into_iter()
        .map(|s| s.path)
        .collect();
    let n = last_seq(&lines);
    assert!(afters[0].ends_with("after=0"), "{afters:?}");
    assert!(
        afters[1..]
            .iter()
            .all(|p| p.ends_with(&format!("after={n}"))),
        "every restart is from the cursor: {afters:?}"
    );
    rig.hub.shutdown();
}

#[test]
fn a_session_that_goes_missing_and_returns_with_a_replaced_journal_resets_once() {
    let server = FakeServer::start("alpha");
    let lines = fixture("idle");
    server.set_journal(&id(1), lines.clone());
    let rig = rig(config(&server));
    let slot = rig.hub.open(key("alpha", &id(1)));
    assert_eq!(live(&slot).seq, last_seq(&lines));
    // the journal is replaced by a shorter one while the session is away.
    let shorter = lines[..9].to_vec();
    server.set_journal(&id(2), shorter.clone());
    server.script(&id(1), [Attempt::NotFound, Attempt::NotFound]);
    server.drop_streams();
    server.set_journal(&id(1), shorter.clone());
    wait_for("the reset", WAIT, || slot.load().reset_epoch == 1);
    wait_for("live again", WAIT, || {
        slot.load().seq == last_seq(&shorter) && slot.load().status == Status::Live
    });
    let snap = slot.load();
    assert_eq!(snap.reset_epoch, 1, "one reset");
    assert_eq!(error_notes(&snap), 0, "no error rows");
    let reference = rig.hub.open(key("alpha", &id(2)));
    assert_eq!(bodies(&snap), bodies(&live(&reference)));
    rig.hub.shutdown();
}

#[test]
fn an_undecodable_event_is_unreadable_and_the_follow_goes_on() {
    let server = FakeServer::start("alpha");
    let mut lines = fixture("idle");
    // a turn start whose payload this client cannot read.
    lines[2] =
        r#"{"seq":3,"time":"2026-10-18T10:00:00Z","type":"turn.start","turn_start":7}"#.into();
    server.set_journal(&id(1), lines.clone());
    let rig = rig(config(&server));
    let slot = rig.hub.open(key("alpha", &id(1)));
    let snap = live(&slot);
    assert_eq!(snap.seq, last_seq(&lines));
    assert!(
        error_notes(&snap) >= 1,
        "the unreadable event shows as a note"
    );
    // it did not reconnect over it.
    assert_eq!(
        server
            .seen_where("GET", &format!("/v1/sessions/{}/events", id(1)))
            .len(),
        1
    );
    rig.hub.shutdown();
}

#[test]
fn a_long_replay_decodes_off_the_workers_and_arrives_whole() {
    let server = FakeServer::start("alpha");
    // about 2.5 MiB of records: many 64 KiB chunks, gathered into blocks
    // large enough for the blocking pool.
    let mut lines = vec![fixture("idle")[0].clone()];
    let text = "x".repeat(2000);
    for seq in 2..=1200 {
        lines.push(format!(
            r#"{{"seq":{seq},"time":"2026-10-18T10:00:00Z","type":"input","input":{{"id":"i{seq}","text":"{text}","mode":"queue"}}}}"#
        ));
    }
    server.set_journal(&id(1), lines.clone());
    let rig = rig(config(&server));
    let slot = rig.hub.open(key("alpha", &id(1)));
    let snap = live(&slot);
    assert_eq!(snap.seq, 1200);
    assert_eq!(snap.events, 1200);
    assert_eq!(error_notes(&snap), 0);
    assert_eq!(
        server
            .seen_where("GET", &format!("/v1/sessions/{}/events", id(1)))
            .len(),
        1,
        "one connection, no resume"
    );
    rig.hub.shutdown();
}

#[test]
fn a_live_stream_delivers_pushed_records_and_ends_at_close() {
    let server = FakeServer::start("alpha");
    let lines = fixture("idle");
    server.set_journal(&id(1), lines.clone());
    server.set_ping_every(Some(Duration::from_millis(30)));
    let rig = rig(config(&server));
    let slot = rig.hub.open(key("alpha", &id(1)));
    live(&slot);
    server.push(
        &id(1),
        &format!(
            r#"{{"seq":{},"time":"2026-10-18T10:07:00Z","type":"close"}}"#,
            last_seq(&lines) + 1
        ),
    );
    wait_for("the close", WAIT, || slot.load().closed);
    assert_eq!(slot.load().seq, last_seq(&lines) + 1);
    // the stream ended with the close: nothing follows it.
    wait_for("the stream ends", WAIT, || server.open_streams() == 0);
    rig.hub.shutdown();
}

/// The server ends the stream of a closed session. What the reader asks
/// of it afterwards is answered from the transcript that was read.
#[test]
fn a_closed_session_still_answers_what_is_asked_of_it() {
    let server = FakeServer::start("alpha");
    let mut lines = fixture("shell");
    lines.push(format!(
        r#"{{"seq":{},"time":"2026-10-18T10:07:00Z","type":"close"}}"#,
        last_seq(&lines) + 1
    ));
    server.set_journal(&id(1), lines);
    let rig = rig(config(&server));
    let session = key("alpha", &id(1));
    let slot = rig.hub.open(session.clone());
    wait_for("the close", WAIT, || {
        let snap = slot.load();
        snap.closed && snap.status == Status::Live
    });
    wait_for("the stream ends", WAIT, || server.open_streams() == 0);
    // the follow task has seen that end too
    std::thread::sleep(Duration::from_millis(100));

    let snap = slot.load();
    let text = |row: &&ev_live::Row| matches!(&*row.body, ev_live::RowBody::Text(_));
    let message = snap.rows.iter().find(text).expect("a message").id;
    let (answered, answer) = std::sync::mpsc::channel();
    rig.hub.fork_point(&session, message, move |point| {
        let _ = answered.send(point);
    });
    let point = answer.recv_timeout(WAIT).expect("an answer");
    assert!(point.is_ok(), "{point:?}");
    let _calls = rig.hub.watch_calls(&session).expect("the session is open");
    wait_for("the calls", WAIT, || slot.load().summary.calls_watched);
    rig.hub.shutdown();
}

#[test]
fn a_machine_that_is_not_known_waits_for_discovery() {
    let server = FakeServer::start("alpha");
    let other = FakeServer::start("ssh:beta");
    other.set_journal(&id(7), fixture("idle"));
    let rig = rig(config(&server));
    // beta is unknown now and shows up in discovery later.
    let slot = rig.hub.open(key("ssh:beta", &id(7)));
    std::thread::sleep(Duration::from_millis(300));
    assert_ne!(slot.load().status, Status::Live);
    server.set_machines(vec![
        machine("alpha", true, None),
        machine("ssh:beta", false, Some(other.path())),
    ]);
    assert_eq!(live(&slot).seq, last_seq(&fixture("idle")));
    rig.hub.shutdown();
}

// ---- the directory ----

fn directory(rig: &Rig) -> Arc<DirectorySnap> {
    rig.hub.directory().load()
}

fn machine_status(snap: &DirectorySnap, name: &str) -> Option<MachineStatus> {
    snap.machines
        .iter()
        .find(|m| &*m.name == name)
        .map(|m| m.status.clone())
}

fn lost(status: Option<MachineStatus>) -> Option<String> {
    match status {
        Some(MachineStatus::Lost(why)) => Some(why.to_string()),
        _ => None,
    }
}

fn entries(prefix: &str, n: usize, status: &str) -> Vec<serde_json::Value> {
    (0..n)
        .map(|i| {
            session(
                &id(i + 1000 * prefix.len()),
                &format!("{prefix} {i}"),
                status,
                "2026-10-18T10:00:00Z",
            )
        })
        .collect()
}

#[test]
fn the_directory_lists_machines_and_costs_nothing_while_nothing_changes() {
    let alpha = FakeServer::start("alpha");
    let beta = FakeServer::start("ssh:beta");
    alpha.set_machines(vec![
        machine("alpha", true, None),
        machine("ssh:beta", false, Some(beta.path())),
    ]);
    alpha.set_sessions(&entries("a", 3, "idle"));
    beta.set_sessions(&entries("bb", 2, "running"));
    let rig = rig(config(&alpha));
    wait_for("both machines list", WAIT, || directory(&rig).total == 5);
    let first = directory(&rig);
    assert_eq!(
        machine_status(&first, "alpha"),
        Some(MachineStatus::Connected)
    );
    assert_eq!(
        machine_status(&first, "ssh:beta"),
        Some(MachineStatus::Connected)
    );
    assert_eq!(first.running, 2);

    // nothing changes: requests keep coming with the tag, answered 304,
    // and the directory is not rebuilt.
    let generation = rig.hub.directory().generation();
    let before = alpha.seen_where("GET", "/v1/sessions").len();
    wait_for("more requests", WAIT, || {
        alpha.seen_where("GET", "/v1/sessions").len() >= before + 5
    });
    assert_eq!(rig.hub.directory().generation(), generation);
    let tagged = alpha
        .seen_where("GET", "/v1/sessions")
        .into_iter()
        .filter(|s| s.path == "/v1/sessions" && s.if_none_match.is_some())
        .count();
    assert!(tagged >= 5, "{tagged} requests carried the entity tag");

    // nor for a listing that differs in what the directory does not hold.
    let mut watched = entries("a", 3, "idle");
    watched[0]["watchers"] = 7.into();
    alpha.set_sessions(&watched);
    let before = alpha.seen_where("GET", "/v1/sessions").len();
    wait_for("the new listing is read", WAIT, || {
        alpha.seen_where("GET", "/v1/sessions").len() >= before + 5
    });
    assert_eq!(rig.hub.directory().generation(), generation);

    // a change on one machine changes only its rows.
    let beta_rows = |snap: &DirectorySnap| -> Vec<Arc<ev_live::Summary>> {
        snap.rows
            .iter()
            .filter(|s| &*s.key.machine == "ssh:beta")
            .cloned()
            .collect()
    };
    let beta_before = beta_rows(&first);
    alpha.set_sessions(&entries("a", 4, "idle"));
    wait_for("alpha's new row", WAIT, || directory(&rig).total == 6);
    let after = directory(&rig);
    let beta_after = beta_rows(&after);
    assert_eq!(beta_after.len(), beta_before.len());
    for (a, b) in beta_after.iter().zip(&beta_before) {
        assert!(Arc::ptr_eq(a, b), "beta's rows are the same allocations");
    }
    rig.hub.shutdown();
}

#[test]
fn a_machine_that_stops_answering_keeps_its_rows_and_comes_back() {
    let alpha = FakeServer::start("alpha");
    let beta = FakeServer::start("ssh:beta");
    alpha.set_machines(vec![
        machine("alpha", true, None),
        machine("ssh:beta", false, Some(beta.path())),
    ]);
    alpha.set_sessions(&entries("a", 2, "idle"));
    beta.set_sessions(&entries("bb", 2, "idle"));
    let rig = rig(config(&alpha));
    wait_for("both list", WAIT, || directory(&rig).total == 4);
    beta.set_down(true);
    wait_for("beta is lost", WAIT, || {
        lost(machine_status(&directory(&rig), "ssh:beta")).is_some()
    });
    assert_eq!(directory(&rig).total, 4, "its rows stay as last listed");
    assert_eq!(
        machine_status(&directory(&rig), "alpha"),
        Some(MachineStatus::Connected)
    );
    beta.set_down(false);
    wait_for("beta is back", WAIT, || {
        machine_status(&directory(&rig), "ssh:beta") == Some(MachineStatus::Connected)
    });
    assert_eq!(directory(&rig).total, 4);
    rig.hub.shutdown();
}

#[test]
fn a_machine_that_discovery_drops_is_lost_and_then_forgotten() {
    let alpha = FakeServer::start("alpha");
    let beta = FakeServer::start("ssh:beta");
    alpha.set_machines(vec![
        machine("alpha", true, None),
        machine("ssh:beta", false, Some(beta.path())),
    ]);
    alpha.set_sessions(&entries("a", 1, "idle"));
    beta.set_sessions(&entries("bb", 2, "idle"));
    let mut config = config(&alpha);
    config.forget_after = Duration::from_millis(700);
    let rig = rig(config);
    wait_for("both list", WAIT, || directory(&rig).total == 3);
    alpha.set_machines(vec![machine("alpha", true, None)]);
    wait_for("beta is marked lost", WAIT, || {
        lost(machine_status(&directory(&rig), "ssh:beta")).as_deref()
            == Some("not found on the tailnet")
    });
    assert_eq!(directory(&rig).total, 3, "its last rows stay for now");
    wait_for("beta's rows are dropped", WAIT, || {
        directory(&rig).total == 1
    });
    rig.hub.shutdown();
}

#[test]
fn an_api_mismatch_is_the_local_machines_lost_reason() {
    let alpha = FakeServer::start("alpha");
    alpha.set_api(ev_protocol::API + 1);
    let rig = rig(config(&alpha));
    let want = format!(
        "the ev server (build fake) speaks API {}, and this client speaks API {}; update this client",
        ev_protocol::API + 1,
        ev_protocol::API
    );
    wait_for("the mismatch", WAIT, || {
        lost(machine_status(&directory(&rig), "alpha")).as_deref() == Some(&want)
    });
    rig.hub.shutdown();
}

#[test]
fn an_unreadable_info_of_the_same_api_is_its_own_reason_and_recovers() {
    let alpha = FakeServer::start("alpha");
    // the same API, but a field this client cannot read
    alpha.set_defaults(serde_json::json!(7));
    let mut config = config(&alpha);
    config.list_interval = Duration::from_millis(50);
    let rig = rig(config);
    let reason = || lost(machine_status(&directory(&rig), "alpha"));
    wait_for("the unreadable answer", WAIT, || reason().is_some());
    let why = reason().unwrap();
    assert!(
        why.contains(&format!(
            "same API {} (build fake) does not decode",
            ev_protocol::API
        )) && !why.contains("run ev or ev serve"),
        "{why}"
    );
    // a command names the same reason, not an unknown machine
    let refused = alpha
        .block_on(rig.source.refresh_machine("alpha".into()))
        .unwrap_err()
        .to_string();
    assert_eq!(refused, why);
    // once the server answers in shape, the machine lists again
    alpha.set_defaults(serde_json::json!({}));
    rig.source.refresh();
    wait_for("the recovery", WAIT, || {
        machine_status(&directory(&rig), "alpha") == Some(MachineStatus::Connected)
    });
    rig.hub.shutdown();
}

#[test]
fn refresh_lists_now() {
    let alpha = FakeServer::start("alpha");
    alpha.set_sessions(&entries("a", 1, "idle"));
    let mut config = config(&alpha);
    config.list_interval = Duration::from_secs(60);
    let rig = rig(config);
    wait_for("the first listing", WAIT, || directory(&rig).total == 1);
    alpha.set_sessions(&entries("a", 3, "idle"));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(directory(&rig).total, 1, "the interval has not passed");
    rig.source.refresh();
    wait_for("the refreshed listing", WAIT, || directory(&rig).total == 3);
    rig.hub.shutdown();
}

#[test]
fn fifty_thousand_sessions_do_not_stall_a_follow() {
    let _alone = HEAVY.lock();
    let alpha = FakeServer::start("alpha");
    let lines = fixture("idle");
    alpha.set_journal(&id(1), lines.clone());
    let rig = rig(config(&alpha));
    let slot = rig.hub.open(key("alpha", &id(1)));
    live(&slot);
    // a listing of 50,000 sessions, encoded by hand: it is the server's
    // work, not the test's measurement.
    let mut body = String::from("[");
    for n in 0..50_000 {
        if n > 0 {
            body.push(',');
        }
        let _ = write!(
            body,
            r#"{{"id":"{:032x}","cwd":"/work/project-{}","title":"session {n}","status":"idle","updated":"2026-10-18T10:00:00Z"}}"#,
            n + 10_000,
            n % 40
        );
    }
    body.push(']');
    let started = Instant::now();
    alpha.set_listing_raw(body.into_bytes());
    // while the listing is fetched, decoded and converted, the follow gets
    // a record every 5 ms; its lag is what the follower of a session felt.
    let mut max_lag = Duration::ZERO;
    let mut seq = last_seq(&lines);
    while directory(&rig).total < 50_000 {
        assert!(started.elapsed() < Duration::from_secs(60), "the listing");
        seq += 1;
        alpha.push(
            &id(1),
            &format!(
                r#"{{"seq":{seq},"time":"2026-10-18T10:07:00Z","type":"input","input":{{"id":"x{seq}","text":"more","mode":"queue"}}}}"#
            ),
        );
        std::thread::sleep(Duration::from_millis(5));
        max_lag = max_lag.max(slot.load().lag);
    }
    println!(
        "50,000 sessions listed in {:?}; the follow's worst lag was {max_lag:?}",
        started.elapsed()
    );
    assert!(
        max_lag < Duration::from_millis(250),
        "the follow lagged {max_lag:?} while 50,000 sessions were listed"
    );
    rig.hub.shutdown();
}

// ---- commands ----

/// Sends `command` and waits until the hub has published its outcome.
fn send(rig: &Rig, session: &SessionKey, command: Command) -> RequestId {
    let before = rig.hub.requests().generation();
    let id = rig.hub.request(session, command);
    wait_for("the command settles", WAIT, || {
        rig.hub.requests().generation() > before && rig.hub.requests().load().pending(session) == 0
    });
    id
}

fn types(server: &FakeServer, session: &str) -> Vec<String> {
    server
        .commands(session)
        .iter()
        .map(|body| body["type"].as_str().unwrap_or_default().to_owned())
        .collect()
}

#[test]
fn commands_reach_the_server_with_their_bodies() {
    let server = FakeServer::start("alpha");
    server.set_journal(&id(1), idle_journal("original"));
    server.set_capabilities(&[ev_protocol::SESSION_INPUTS_CAPABILITY]);
    let rig = rig(config(&server));
    let key = key("alpha", &id(1));
    live(&rig.hub.open(key.clone()));
    let input = "0123456789abcdef0123456789abcdef";
    let commands = [
        Command::Submit {
            text: "hello".into(),
            id: input.into(),
            mode: ev_live::SubmitMode::Steer,
            attachments: Vec::new(),
            take_control: false,
        },
        Command::Decide {
            approval: "a1".into(),
            approved: true,
            reason: "fine".into(),
        },
        Command::Answer {
            question: "q1".into(),
            answers: vec![ev_protocol::Reply {
                options: vec![1],
                text: "yes".into(),
            }],
        },
        Command::Interrupt {
            turn: "t2".into(),
            take_control: false,
        },
    ];
    for command in commands {
        send(&rig, &key, command);
    }
    let bodies = server.commands(&id(1));
    assert_eq!(
        types(&server, &id(1)),
        [
            "input.submit",
            "approval.decide",
            "question.answer",
            "turn.interrupt"
        ]
    );
    assert_eq!(bodies[0]["id"], input);
    assert_eq!(bodies[0]["text"], "hello");
    assert_eq!(bodies[0]["mode"], "steer");
    assert_eq!(bodies[1]["approval"], "a1");
    assert_eq!(bodies[1]["approved"], true);
    assert_eq!(bodies[1]["reason"], "fine");
    assert_eq!(bodies[2]["question"], "q1");
    assert_eq!(bodies[2]["answers"][0]["text"], "yes");
    assert_eq!(bodies[3]["expect"]["turn"], "t2");
    assert!(rig.hub.requests().load().last_error(&key).is_none());
    // and every command was sent by this client.
    let clients: Vec<String> = server
        .seen_where("POST", "/v1/sessions/")
        .into_iter()
        .map(|s| s.client)
        .collect();
    assert!(clients.iter().all(|c| c == "test-client"), "{clients:?}");
    rig.hub.shutdown();
}

fn submit(text: &str, id: &str) -> Command {
    Command::Submit {
        text: text.into(),
        id: id.into(),
        mode: ev_live::SubmitMode::Steer,
        attachments: Vec::new(),
        take_control: false,
    }
}

#[test]
fn a_command_refused_for_control_fails_without_claiming_or_retrying() {
    let server = FakeServer::start("alpha");
    server.set_journal(&id(1), idle_journal("original"));
    server.set_capabilities(&[ev_protocol::SESSION_INPUTS_CAPABILITY]);
    server.set_controller(&id(1), "someone-else");
    let rig = rig(config(&server));
    let key = key("alpha", &id(1));
    let slot = rig.hub.open(key.clone());
    // the snapshot says who controls the session, and that it is not us.
    let snap = live(&slot);
    assert_eq!(&*snap.controller.client, "someone-else");
    assert!(!snap.controller.ours);

    let request = send(
        &rig,
        &key,
        submit("steer", "0123456789abcdef0123456789abcdef"),
    );
    // one request reached the server: no claim, no second try.
    assert_eq!(types(&server, &id(1)), ["input.submit"]);
    assert_eq!(server.controller(&id(1)), "someone-else");
    // the outcome names the request and the client that controls.
    let requests = rig.hub.requests().load();
    let failure = requests.last_error(&key).expect("the refusal");
    assert_eq!(failure.id, request);
    assert_eq!(
        failure.error,
        RequestError::NotController {
            controller: "someone-else".into()
        }
    );
    assert!(failure.error.is_not_controller());
    assert_eq!(
        failure.error.to_string(),
        "someone-else controls this session"
    );

    // an interrupt is refused the same way.
    send(
        &rig,
        &key,
        Command::Interrupt {
            turn: String::new(),
            take_control: false,
        },
    );
    assert_eq!(types(&server, &id(1)), ["input.submit", "turn.interrupt"]);
    assert_eq!(server.controller(&id(1)), "someone-else");
    rig.hub.shutdown();
}

#[test]
fn a_claim_then_the_command_succeeds_and_only_the_claim_takes_control() {
    let server = FakeServer::start("alpha");
    server.set_journal(&id(1), idle_journal("original"));
    server.set_capabilities(&[ev_protocol::SESSION_INPUTS_CAPABILITY]);
    server.set_controller(&id(1), "someone-else");
    let rig = rig(config(&server));
    let key = key("alpha", &id(1));
    let slot = rig.hub.open(key.clone());
    live(&slot);

    let refused = send(
        &rig,
        &key,
        submit("steer", "0123456789abcdef0123456789abcdef"),
    );
    assert_eq!(server.controller(&id(1)), "someone-else");

    // the user confirmed: claim, then the same command again.
    send(&rig, &key, Command::Claim);
    assert_eq!(server.controller(&id(1)), "test-client");
    send(
        &rig,
        &key,
        submit("steer", "0123456789abcdef0123456789abcdef"),
    );
    assert_eq!(
        types(&server, &id(1)),
        ["input.submit", "control.claim", "input.submit"]
    );
    // the failure that is shown is still the refused request's.
    let requests = rig.hub.requests().load();
    assert_eq!(requests.last_error(&key).map(|f| f.id), Some(refused));
    assert_eq!(requests.pending(&key), 0);

    // the server's control frame makes the snapshot ours.
    server.push_frame(
        &id(1),
        r#"{"time":"2026-10-18T12:00:00Z","type":"control","control":{"client":"test-client"}}"#,
    );
    wait_for("the snapshot is ours", WAIT, || slot.load().controller.ours);
    assert_eq!(&*slot.load().controller.client, "test-client");
    rig.hub.shutdown();
}

#[test]
fn hub_request_refuses_input_on_an_older_peer() {
    let server = FakeServer::start("alpha");
    server.set_journal(&id(1), idle_journal("original"));
    let rig = rig(config(&server));
    let key = key("alpha", &id(1));
    live(&rig.hub.open(key.clone()));
    let input = "fedcba9876543210fedcba9876543210";
    send(
        &rig,
        &key,
        Command::Submit {
            text: "again".into(),
            id: input.into(),
            mode: ev_live::SubmitMode::Queue,
            attachments: Vec::new(),
            take_control: false,
        },
    );
    assert_no_commands(&server, &id(1));
    assert!(
        rig.hub
            .requests()
            .load()
            .last_error(&key)
            .unwrap()
            .error
            .to_string()
            .contains("update the ev server")
    );
    rig.hub.shutdown();
}

#[test]
fn hub_request_retries_a_lost_modern_submit_with_the_observed_incarnation() {
    let server = FakeServer::start("alpha");
    server.set_journal(&id(1), idle_journal("original"));
    server.set_capabilities(&[ev_protocol::SESSION_INPUTS_CAPABILITY]);
    let rig = rig(config(&server));
    let key = key("alpha", &id(1));
    live(&rig.hub.open(key.clone()));
    server.fault([Fault::Drop, Fault::Drop, Fault::Drop]);
    let input = "fedcba9876543210fedcba9876543210";
    send(&rig, &key, submit("again", input));
    let bodies = server.commands(&id(1));
    assert_eq!(bodies.len(), 3);
    assert!(
        bodies
            .iter()
            .all(|body| body["id"] == input && body["expected_incarnation"] == "original")
    );
    assert!(
        rig.hub
            .requests()
            .load()
            .last_error(&key)
            .unwrap()
            .error
            .is_uncertain()
    );
    rig.hub.shutdown();
}

#[test]
fn uncertain_submit_keeps_its_row_and_refusal_removes_only_the_refused_row() {
    let server = FakeServer::start("alpha");
    server.set_journal(&id(1), idle_journal("original"));
    server.set_capabilities(&[ev_protocol::SESSION_INPUTS_CAPABILITY]);
    let rig = rig(config(&server));
    let key = key("alpha", &id(1));
    let slot = rig.hub.open(key.clone());
    live(&slot);
    let send_bound = |command, binding| {
        let request = rig.hub.request_submit(&key, command, binding);
        wait_for("guarded submit settles", WAIT, || {
            rig.hub
                .requests()
                .load()
                .outcome(&key, request)
                .is_some_and(|outcome| !matches!(outcome, ev_live::Outcome::Pending))
        });
        request
    };
    let input = "fedcba9876543210fedcba9876543210";

    // All answers can be lost even when the server accepted an attempt.
    server.fault([Fault::Drop, Fault::Drop, Fault::Drop]);
    let cut = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let request = send_bound(submit("cut", cut), rig.hub.submit_binding(&key));
    let requests = rig.hub.requests().load();
    let failure = requests.last_error(&key).expect("submit failed");
    assert_eq!(failure.id, request);
    assert!(failure.error.is_uncertain(), "{}", failure.error);
    wait_for("lost response row", WAIT, || {
        slot.load()
            .pending
            .iter()
            .any(|row| &*row.id == cut && row.uncertain)
    });
    let bodies = server.commands(&id(1));
    assert_eq!(bodies.len(), 3);
    assert!(bodies.iter().all(|body| body["id"] == cut));

    // A later refusal cannot settle an earlier attempt whose answer was lost.
    server.fault([Fault::Drop, Fault::Refuse(409, "conflict")]);
    let binding = rig.hub.submit_binding(&key);
    let request = send_bound(submit("again", input), binding.clone());
    let requests = rig.hub.requests().load();
    let failure = requests.last_error(&key).expect("submit failed");
    assert_eq!(failure.id, request);
    assert!(failure.error.is_uncertain(), "{}", failure.error);
    wait_for("uncertain row", WAIT, || {
        slot.load()
            .pending
            .iter()
            .any(|row| &*row.id == input && row.uncertain)
    });
    let bodies = server.commands(&id(1));
    assert_eq!(bodies.len(), 5);
    assert!(bodies[3..].iter().all(|body| body["id"] == input));

    // A later manual retry that is refused cannot disprove the earlier attempt.
    server.fault([Fault::Refuse(409, "conflict")]);
    send_bound(submit("again", input), binding);
    wait_for("retry refusal processed", WAIT, || {
        server.commands(&id(1)).len() == 6
    });
    assert!(
        slot.load()
            .pending
            .iter()
            .any(|row| &*row.id == input && row.uncertain),
        "the earlier uncertain attempt must remain visible"
    );

    // A refusal on the first attempt is definitive.
    let refused = "0123456789abcdef0123456789abcdef";
    server.fault([Fault::Refuse(409, "conflict")]);
    let request = send_bound(submit("refused", refused), rig.hub.submit_binding(&key));
    let requests = rig.hub.requests().load();
    let failure = requests.last_error(&key).expect("submit refused");
    assert_eq!(failure.id, request);
    assert!(!failure.error.is_uncertain(), "{}", failure.error);
    wait_for("refused row removed", WAIT, || {
        slot.load().pending.iter().all(|row| &*row.id != refused)
    });
    assert!(
        slot.load()
            .pending
            .iter()
            .any(|row| &*row.id == input && row.uncertain)
    );
    rig.hub.shutdown();
}

#[test]
fn a_command_the_server_refuses_shows_in_requests_with_its_message() {
    let server = FakeServer::start("alpha");
    server.set_journal(&id(1), fixture("idle"));
    let rig = rig(config(&server));
    let key = key("alpha", &id(1));
    live(&rig.hub.open(key.clone()));
    server.fault([Fault::Refuse(409, "conflict")]);
    let request = send(
        &rig,
        &key,
        Command::Decide {
            approval: "a1".into(),
            approved: false,
            reason: String::new(),
        },
    );
    let requests = rig.hub.requests().load();
    let failure = requests.last_error(&key).expect("an error");
    assert_eq!(failure.id, request);
    assert_eq!(&*failure.error.to_string(), "scripted refusal");
    // a refused decision is not sent again.
    assert_eq!(types(&server, &id(1)), ["approval.decide"]);
    rig.hub.shutdown();
}

#[tokio::test(start_paused = true)]
async fn a_follow_of_an_unknown_machine_says_so_after_ten_seconds_and_keeps_waiting() {
    use tokio::sync::mpsc;
    use tokio_util::sync::CancellationToken;
    // no server: discovery fails at once, and only the clock moves.
    let config = ClientConfig::new("test-client").socket("/tmp/evl-no-such-dir/s.sock");
    let source = ClientSource::new(config);
    let (tx, mut rx) = mpsc::channel(8);
    let cancel = CancellationToken::new();
    let follow = tokio::spawn(source.follow(key("ghost", &id(1)), 0, cancel.clone(), tx));
    tokio::time::sleep(Duration::from_secs(9)).await;
    assert!(rx.try_recv().is_err(), "nothing before ten seconds");
    tokio::time::sleep(Duration::from_secs(2)).await;
    let batch = rx.try_recv().expect("the report");
    // the discovery's own failure, not "machine ghost is not known": the
    // follow and the directory give the reader the same reason
    assert!(
        matches!(&batch.signals[..], [ev_live::Signal::Lost(why)]
            if why.contains("run ev or ev serve to start one")),
        "{:?}",
        batch.signals
    );
    // it keeps waiting, and says it only once.
    tokio::time::sleep(Duration::from_secs(30)).await;
    assert!(rx.try_recv().is_err());
    assert!(!follow.is_finished());
    cancel.cancel();
    follow.await.unwrap();
}

fn guarded_rig() -> (FakeServer, Rig, SessionKey) {
    let server = FakeServer::start("alpha");
    server.set_journal(&id(1), idle_journal("original"));
    server.set_capabilities(&[ev_protocol::SESSION_INPUTS_CAPABILITY]);
    let rig = rig(config(&server));
    let key = key("alpha", &id(1));
    live(&rig.hub.open(key.clone()));
    (server, rig, key)
}

fn settle_bound(
    rig: &Rig,
    key: &SessionKey,
    command: Command,
    binding: ev_live::SubmitBinding,
) -> ev_live::Outcome {
    let request = rig.hub.request_submit(key, command, binding);
    wait_for("bound command settles", WAIT, || {
        rig.hub
            .requests()
            .load()
            .outcome(key, request)
            .is_some_and(|outcome| !matches!(outcome, ev_live::Outcome::Pending))
    });
    rig.hub
        .requests()
        .load()
        .outcome(key, request)
        .cloned()
        .unwrap()
}

#[test]
fn bound_interrupt_sends_turn_incarnation_and_explicit_control() {
    let (server, rig, key) = guarded_rig();
    for take_control in [false, true] {
        let binding = rig.hub.submit_binding(&key);
        let _ = settle_bound(
            &rig,
            &key,
            Command::Interrupt {
                turn: "t1".into(),
                take_control,
            },
            binding,
        );
    }
    let bodies = server.commands(&id(1));
    assert_eq!(bodies.len(), 2);
    for (body, take_control) in bodies.iter().zip([false, true]) {
        assert_eq!(body["type"], "turn.interrupt");
        assert_eq!(body["expect"]["turn"], "t1");
        assert_eq!(body["expected_incarnation"], "original");
        assert_eq!(
            body["take_control"].as_bool().unwrap_or(false),
            take_control
        );
    }
    rig.hub.shutdown();
}

#[test]
fn bound_interrupt_with_no_turn_sends_nothing() {
    let (server, rig, key) = guarded_rig();
    let binding = rig.hub.submit_binding(&key);
    let result = settle_bound(
        &rig,
        &key,
        Command::Interrupt {
            turn: " ".into(),
            take_control: true,
        },
        binding,
    );
    assert!(matches!(result, ev_live::Outcome::Failed(_)));
    assert_no_commands(&server, &id(1));
    rig.hub.shutdown();
}

#[test]
fn guarded_submit_keeps_its_original_incarnation_when_retried() {
    let (server, rig, key) = guarded_rig();
    let binding = rig.hub.submit_binding(&key);
    let input = "fedcba9876543210fedcba9876543210";
    server.fault([Fault::Drop, Fault::Drop, Fault::Drop]);
    let request = rig
        .hub
        .request_submit(&key, submit("guarded", input), binding.clone());
    wait_for("failed request", WAIT, || {
        rig.hub
            .requests()
            .load()
            .outcome(&key, request)
            .is_some_and(|o| !matches!(o, ev_live::Outcome::Pending))
    });
    assert!(
        rig.hub
            .requests()
            .load()
            .last_error(&key)
            .unwrap()
            .error
            .is_uncertain()
    );
    let bodies = server.commands(&id(1));
    assert_eq!(bodies.len(), 3);
    assert!(
        bodies
            .iter()
            .all(|body| body["expected_incarnation"] == "original")
    );
    // A replacement and capability disappearance cannot downgrade this retry.
    let replacement = idle_journal("replacement");
    server.set_journal(&id(1), replacement);
    server.set_capabilities(&[]);
    let request = rig
        .hub
        .request_submit(&key, submit("guarded", input), binding);
    wait_for("retry settled", WAIT, || {
        rig.hub
            .requests()
            .load()
            .outcome(&key, request)
            .is_some_and(|o| !matches!(o, ev_live::Outcome::Pending))
    });
    let bodies = server.commands(&id(1));
    assert_eq!(bodies.len(), 4);
    assert_eq!(bodies[3]["expected_incarnation"], "original");
    assert!(
        rig.hub
            .requests()
            .load()
            .last_error(&key)
            .unwrap()
            .error
            .is_uncertain(),
        "a later refusal cannot settle the prior lost response"
    );
    assert!(
        rig.hub
            .requests()
            .load()
            .last_error(&key)
            .unwrap()
            .error
            .to_string()
            .contains("incarnation changed")
    );
    rig.hub.shutdown();
}

#[test]
fn file_watch_and_fresh_drafts_share_one_check_until_the_route_changes() {
    let local = FakeServer::start("alpha");
    let remote = FakeServer::start("ssh:beta");
    let replacement = FakeServer::start("ssh:beta");
    let peer = machine("ssh:beta", false, Some(remote.path()));
    local.set_machines(vec![machine("alpha", true, None), peer]);
    let session = id(1);
    let history = idle_journal("original");
    remote.set_journal(&session, history.clone());
    replacement.set_journal(&session, history);
    remote.set_capabilities(&[
        ev_protocol::SESSION_INPUTS_CAPABILITY,
        ev_protocol::CONDITIONAL_FILE_READ_CAPABILITY,
    ]);
    remote.set_file(&session, "notes.md", "body", "v1");
    replacement.set_capabilities(&[ev_protocol::SESSION_INPUTS_CAPABILITY]);
    replacement.set_api(ev_protocol::API + 1);
    let rig = rig(config(&local));
    let key = key("ssh:beta", &session);
    live(&rig.hub.open(key.clone()));
    let before = remote.seen_where("GET", "/v1/info").len();
    let watch = rig.hub.file_requests().watch_file(
        key.clone(),
        "notes.md".into(),
        String::new(),
        None,
        None,
    );
    wait_for("saved preview", WAIT, || {
        watch.slot().load().version == "v1"
    });
    drop(watch);
    for input in [
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
    ] {
        let binding = rig.hub.submit_binding(&key);
        let request = rig
            .hub
            .request_submit(&key, submit("draft", input), binding);
        wait_for("draft settled", WAIT, || {
            rig.hub
                .requests()
                .load()
                .outcome(&key, request)
                .is_some_and(|o| !matches!(o, ev_live::Outcome::Pending))
        });
        assert_eq!(
            rig.hub.requests().load().outcome(&key, request),
            Some(&ev_live::Outcome::Accepted)
        );
    }
    assert_eq!(remote.seen_where("GET", "/v1/info").len() - before, 1);
    assert_eq!(remote.commands(&session).len(), 2);
    assert!(
        remote
            .commands(&session)
            .iter()
            .all(|body| body["expected_incarnation"] == "original")
    );
    let replacement_peer = machine("ssh:beta", false, Some(replacement.path()));
    local.set_machines(vec![machine("alpha", true, None), replacement_peer]);
    local
        .block_on(rig.source.refresh_machine("ssh:beta".into()))
        .unwrap();
    wait_for("replacement follow", WAIT, || {
        !replacement
            .seen_where("GET", &format!("/v1/sessions/{session}/events"))
            .is_empty()
    });
    let slot = rig.hub.open(key.clone());
    live(&slot);
    let binding = rig.hub.submit_binding(&key);
    let request = rig.hub.request_submit(&key, Command::Claim, binding);
    wait_for("replacement refused", WAIT, || {
        matches!(
            rig.hub.requests().load().outcome(&key, request),
            Some(ev_live::Outcome::Failed(_))
        )
    });
    assert_eq!(replacement.seen_where("GET", "/v1/info").len(), 1);
    assert_no_commands(&replacement, &session);
    assert!(
        rig.hub
            .requests()
            .load()
            .last_error(&key)
            .unwrap()
            .error
            .to_string()
            .contains("upgrade the client")
    );
    rig.hub.shutdown();
}

#[test]
fn same_endpoint_journal_reset_rechecks_support_before_setup() {
    let local = FakeServer::start("alpha");
    let server = FakeServer::start("ssh:beta");
    local.set_machines(vec![
        machine("alpha", true, None),
        machine("ssh:beta", false, Some(server.path())),
    ]);
    server.set_journal(&id(1), idle_journal("original"));
    server.set_capabilities(&[ev_protocol::SESSION_INPUTS_CAPABILITY]);
    let rig = rig(config(&local));
    let key = key("ssh:beta", &id(1));
    let slot = rig.hub.open(key.clone());
    live(&slot);
    let request = rig
        .hub
        .request_submit(&key, Command::Claim, rig.hub.submit_binding(&key));
    wait_for("first setup", WAIT, || {
        matches!(
            rig.hub.requests().load().outcome(&key, request),
            Some(ev_live::Outcome::Accepted)
        )
    });
    let before = server.seen_where("GET", "/v1/info").len();
    server.set_capabilities(&[]);
    server.set_journal(&id(1), idle_journal("replacement")[..9].to_vec());
    server.drop_streams();
    wait_for("replacement journal", WAIT, || {
        slot.load().reset_epoch > 0 && slot.load().status == Status::Live
    });
    let request = rig
        .hub
        .request_submit(&key, Command::Claim, rig.hub.submit_binding(&key));
    wait_for("replacement setup refused", WAIT, || {
        matches!(
            rig.hub.requests().load().outcome(&key, request),
            Some(ev_live::Outcome::Failed(_))
        )
    });
    assert_eq!(server.seen_where("GET", "/v1/info").len(), before + 1);
    assert_eq!(server.commands(&id(1)).len(), 1);
    rig.hub.shutdown();
}

#[test]
fn a_held_verification_cannot_authorize_after_journal_reset() {
    let local = FakeServer::start("alpha");
    let server = FakeServer::start("ssh:beta");
    local.set_machines(vec![
        machine("alpha", true, None),
        machine("ssh:beta", false, Some(server.path())),
    ]);
    server.set_journal(&id(1), idle_journal("original"));
    server.set_route("GET", "/v1/info", 200, serde_json::json!({"api":ev_protocol::API,"capabilities":[ev_protocol::SESSION_INPUTS_CAPABILITY]}));
    let rig = rig(config(&local));
    let key = key("ssh:beta", &id(1));
    let slot = rig.hub.open(key.clone());
    live(&slot);
    let held = server.hold_next_route("/v1/info");
    let request = rig
        .hub
        .request_submit(&key, Command::Claim, rig.hub.submit_binding(&key));
    server.block_on(async {
        tokio::time::timeout(WAIT, held.entered)
            .await
            .unwrap()
            .unwrap();
    });
    server.set_journal(&id(1), idle_journal("replacement")[..9].to_vec());
    server.drop_streams();
    wait_for("journal reset", WAIT, || slot.load().reset_epoch > 0);
    let _ = held.release.send(());
    wait_for("held setup refused", WAIT, || {
        matches!(
            rig.hub.requests().load().outcome(&key, request),
            Some(ev_live::Outcome::Failed(_))
        )
    });
    assert_no_commands(&server, &id(1));
    rig.hub.shutdown();
}

#[test]
fn a_held_decline_probe_does_not_invalidate_another_sessions_submit() {
    let local = FakeServer::start("alpha");
    let owner = FakeServer::start("ssh:beta");
    local.set_machines(vec![
        machine("alpha", true, None),
        machine("ssh:beta", false, Some(owner.path())),
    ]);
    owner.set_route(
        "GET",
        "/v1/info",
        200,
        serde_json::json!({"api": ev_protocol::API, "capabilities": [ev_protocol::SESSION_INPUTS_CAPABILITY]}),
    );
    let decline_key = key("ssh:beta", &id(1));
    let submit_key = key("ssh:beta", &id(2));
    owner.set_journal(&decline_key.id, idle_journal("decline-session"));
    owner.set_journal(&submit_key.id, idle_journal("submit-session"));
    let rig = rig(config(&local));
    live(&rig.hub.open(decline_key.clone()));
    live(&rig.hub.open(submit_key.clone()));

    let probes = owner.seen_where("GET", "/v1/info").len();
    let held = owner.hold_next_route("/v1/info");
    let decline = rig.source.request_submit(
        decline_key.clone(),
        Command::DeclineQuestion {
            question: "q1".into(),
            turn: "t1".into(),
        },
        rig.hub.submit_binding(&decline_key),
    );
    let mut send = rig.source.request_submit(
        submit_key.clone(),
        submit("still supported", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        rig.hub.submit_binding(&submit_key),
    );
    owner.block_on(async {
        tokio::time::timeout(WAIT, async {
            let decline = tokio::spawn(decline);
            held.entered.await.unwrap();
            // Admit the submit while the probe is in flight, but don't poll it
            // again until the decline has processed that shared reply.
            assert!(futures_util::poll!(&mut send).is_pending());
            held.release.send(()).unwrap();
            let refusal = decline.await.unwrap().unwrap_err();
            assert!(
                refusal
                    .to_string()
                    .contains("Upgrade the server to decline")
            );
            assert_no_commands(&owner, &decline_key.id);
            assert_no_commands(&owner, &submit_key.id);

            let result = send.await;
            assert_eq!(
                types(&owner, &submit_key.id),
                ["input.submit"],
                "supported submit result: {result:?}"
            );
            result.unwrap();
            assert_no_commands(&owner, &decline_key.id);
            assert_eq!(owner.seen_where("GET", "/v1/info").len(), probes + 1);
            assert!(local.seen_where("POST", "/v1/sessions/").is_empty());
        })
        .await
        .expect("both requests settle after releasing the shared probe");
    });
    rig.hub.shutdown();
}

#[test]
fn a_refused_submit_can_retry_after_an_in_place_upgrade() {
    let server = FakeServer::start("alpha");
    // the draft capability predates guarded uploads and Plan selection.
    server.set_capabilities(&["session-inputs-v2"]);
    server.set_journal(&id(1), idle_journal("legacy"));
    let rig = rig(config(&server));
    let key = key("alpha", &id(1));
    live(&rig.hub.open(key.clone()));
    let binding = rig.hub.submit_binding(&key);
    let request = rig.hub.request_submit(
        &key,
        submit("legacy", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        binding,
    );
    wait_for("draft capability checked", WAIT, || {
        rig.hub
            .requests()
            .load()
            .outcome(&key, request)
            .is_some_and(|o| !matches!(o, ev_live::Outcome::Pending))
    });
    assert_no_commands(&server, &id(1));
    assert!(
        rig.hub
            .requests()
            .load()
            .last_error(&key)
            .unwrap()
            .error
            .to_string()
            .contains("update the ev server")
    );
    server.set_capabilities(&[ev_protocol::SESSION_INPUTS_CAPABILITY]);
    let request = rig.hub.request_submit(
        &key,
        submit("legacy", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        rig.hub.submit_binding(&key),
    );
    wait_for("retry settled", WAIT, || {
        rig.hub
            .requests()
            .load()
            .outcome(&key, request)
            .is_some_and(|o| !matches!(o, ev_live::Outcome::Pending))
    });
    assert_eq!(
        rig.hub.requests().load().outcome(&key, request),
        Some(&ev_live::Outcome::Accepted)
    );
    assert_eq!(server.commands(&id(1)).len(), 1);
    rig.hub.shutdown();
}

#[test]
fn missing_incarnation_refuses_setup_before_network_work() {
    let server = FakeServer::start("alpha");
    server.set_journal(&id(1), fixture("idle"));
    server.set_capabilities(&[ev_protocol::SESSION_INPUTS_CAPABILITY]);
    let rig = rig(config(&server));
    let key = key("alpha", &id(1));
    live(&rig.hub.open(key.clone()));
    let before = server.seen_where("GET", "/v1/info").len();
    let request = rig
        .hub
        .request_submit(&key, Command::Claim, rig.hub.submit_binding(&key));
    wait_for("missing incarnation refused", WAIT, || {
        matches!(
            rig.hub.requests().load().outcome(&key, request),
            Some(ev_live::Outcome::Failed(_))
        )
    });
    assert_no_commands(&server, &id(1));
    assert_eq!(server.seen_where("GET", "/v1/info").len(), before);
    rig.hub.shutdown();
}

#[test]
fn failed_capability_discovery_does_not_send_the_input() {
    let server = FakeServer::start("alpha");
    server.set_journal(&id(1), idle_journal("original"));
    let rig = rig(config(&server));
    let key = key("alpha", &id(1));
    live(&rig.hub.open(key.clone()));
    let binding = rig.hub.submit_binding(&key);
    server.set_route(
        "GET",
        "/v1/info",
        503,
        serde_json::json!({"code":"unavailable","error":"lost"}),
    );
    let request = rig.hub.request_submit(
        &key,
        submit("no downgrade", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        binding,
    );
    wait_for("lookup failed", WAIT, || {
        matches!(
            rig.hub.requests().load().outcome(&key, request),
            Some(ev_live::Outcome::Failed(_))
        )
    });
    assert_no_commands(&server, &id(1));
    rig.hub.shutdown();
}

#[test]
fn guarded_plan_handoff_uses_the_frozen_incarnation() {
    let (server, rig, key) = guarded_rig();
    let binding = rig.hub.submit_binding(&key);
    server.fault([Fault::Drop, Fault::Drop, Fault::Drop]);
    let plan = ev_protocol::FileContent {
        path: "plan.md".into(),
        version: "v1".into(),
        content: "the plan".into(),
        git_head: None,
    };
    let request = rig.hub.request_submit(
        &key,
        Command::ImplementPlan {
            id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            plan: Arc::new(plan),
        },
        binding,
    );
    wait_for("plan request settled", WAIT, || {
        matches!(
            rig.hub.requests().load().outcome(&key, request),
            Some(ev_live::Outcome::Failed(_))
        )
    });
    let bodies = server.commands(&id(1));
    assert_eq!(bodies.len(), 3);
    assert!(
        bodies
            .iter()
            .all(|body| body["expected_incarnation"] == "original"
                && body["implementation"]["version"] == "v1")
    );
    rig.hub.shutdown();
}

#[test]
fn a_bound_submit_never_follows_a_machine_to_another_endpoint() {
    let (local, addr) = FakeServer::start_loopback("alpha");
    let (old, old_addr) = FakeServer::start_loopback("beta");
    let (new, new_addr) = FakeServer::start_loopback("beta");
    let peers = |address: std::net::SocketAddr| {
        let mut remote = machine("beta", false, None);
        remote["url"] = serde_json::json!(format!("http://{address}"));
        vec![machine("alpha", true, None), remote]
    };
    let session = id(1);
    old.set_journal(&session, fixture("idle"));
    new.set_journal(&session, fixture("idle"));
    local.set_machines(peers(old_addr));
    let mut config = config(&local);
    config.local = ev_client::Endpoint::Tcp(addr.to_string());
    let rig = rig(config);
    let key = key("beta", &session);
    live(&rig.hub.open(key.clone()));
    let binding = rig.hub.submit_binding(&key);
    local.set_machines(peers(new_addr));
    local
        .block_on(rig.source.refresh_machine("beta".into()))
        .unwrap();
    let request = rig.hub.request_submit(
        &key,
        submit("must stay", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        binding,
    );
    wait_for("old route refused", WAIT, || {
        matches!(
            rig.hub.requests().load().outcome(&key, request),
            Some(ev_live::Outcome::Failed(_))
        )
    });
    assert_no_commands(&old, &session);
    assert_no_commands(&new, &session);
    rig.hub.shutdown();
}

#[test]
fn a_submit_binding_cannot_be_reused_for_another_session() {
    let server = FakeServer::start("alpha");
    server.set_journal(&id(1), fixture("idle"));
    server.set_journal(&id(2), fixture("idle"));
    let rig = rig(config(&server));
    let first = key("alpha", &id(1));
    let second = key("alpha", &id(2));
    live(&rig.hub.open(first.clone()));
    live(&rig.hub.open(second.clone()));
    let binding = rig.hub.submit_binding(&first);
    let request = rig.hub.request_submit(
        &second,
        submit("wrong owner", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        binding,
    );
    wait_for("binding mismatch", WAIT, || {
        matches!(
            rig.hub.requests().load().outcome(&second, request),
            Some(ev_live::Outcome::Failed(_))
        )
    });
    assert_no_commands(&server, &id(2));
    rig.hub.shutdown();
}

#[test]
fn takeover_input_without_binding_is_not_sent() {
    let (server, rig, key) = guarded_rig();
    let request = rig.hub.request(
        &key,
        Command::Steer {
            id: "a".repeat(32),
            text: "steer".into(),
            turn: "turn-a".into(),
            attachments: vec![],
            take_control: true,
        },
    );
    wait_for("unbound takeover refused", WAIT, || {
        matches!(
            rig.hub.requests().load().outcome(&key, request),
            Some(ev_live::Outcome::Failed(_))
        )
    });
    assert_no_commands(&server, &id(1));
    rig.hub.shutdown();
}

#[test]
fn bound_plan_commands_keep_receipt_and_both_input_guards() {
    let (server, rig, key) = guarded_rig();
    let binding = rig.hub.submit_binding(&key);
    let settle = |command, binding| settle_bound(&rig, &key, command, binding);
    assert!(matches!(
        settle(Command::Planning { enabled: true }, binding.clone()),
        ev_live::Outcome::PlanningSaved(receipt)
            if receipt.seq > 0 && receipt.lineage.as_deref() == Some("fake-lineage")
    ));
    assert_eq!(
        settle(
            Command::Steer {
                id: "a".repeat(32),
                text: "steer".into(),
                turn: "turn-a".into(),
                attachments: vec![],
                take_control: false,
            },
            binding
        ),
        ev_live::Outcome::Accepted
    );
    let queue_binding = rig.hub.submit_binding(&key);
    let queue = Command::PlanQueue {
        id: "b".repeat(32),
        text: "queue".into(),
        lineage: "journal".into(),
        expected_planning: false,
        attachments: vec![],
        take_control: true,
    };
    assert_eq!(
        settle(queue.clone(), queue_binding.clone()),
        ev_live::Outcome::Accepted
    );
    let bodies = server.commands(&id(1));
    assert_eq!(bodies.len(), 3);
    assert_eq!(bodies[0]["expected_incarnation"], "original");
    assert_eq!(bodies[1]["expected_incarnation"], "original");
    assert_eq!(bodies[1]["turn"], "turn-a");
    assert_eq!(bodies[2]["type"], "input.submit_plan");
    assert_eq!(bodies[2]["lineage"], "journal");
    assert_eq!(bodies[2]["expected_planning"], false);
    assert_eq!(bodies[2]["input"]["expected_incarnation"], "original");
    assert_eq!(bodies[2]["input"]["take_control"], true);
    server.set_journal(&id(1), idle_journal("replacement"));
    assert!(matches!(
        settle(queue, queue_binding),
        ev_live::Outcome::Failed(_)
    ));
    let bodies = server.commands(&id(1));
    assert_eq!(bodies[3]["input"]["expected_incarnation"], "original");
    rig.hub.shutdown();
}

#[test]
fn lost_bound_plan_queue_remains_uncertain_after_a_refused_retry() {
    let server = FakeServer::start("alpha");
    server.set_journal(&id(1), idle_journal("original"));
    server.set_capabilities(&[ev_protocol::SESSION_INPUTS_CAPABILITY]);
    let rig = rig(config(&server));
    let key = key("alpha", &id(1));
    let slot = rig.hub.open(key.clone());
    live(&slot);
    let binding = rig.hub.submit_binding(&key);
    let input = "c".repeat(32);
    let command = Command::PlanQueue {
        id: input.clone(),
        text: "draft".into(),
        lineage: "journal".into(),
        expected_planning: true,
        attachments: vec![],
        take_control: false,
    };
    let settle = |command| settle_bound(&rig, &key, command, binding.clone());
    server.fault([Fault::Drop, Fault::Drop, Fault::Drop]);
    assert!(
        matches!(settle(command.clone()), ev_live::Outcome::Failed(error) if error.is_uncertain())
    );
    wait_for("uncertain plan input", WAIT, || {
        slot.load()
            .pending
            .iter()
            .any(|row| *row.id == input && row.uncertain)
    });
    server.fault([Fault::Refuse(409, "conflict")]);
    assert!(matches!(settle(command), ev_live::Outcome::Failed(error) if error.is_uncertain()));
    let bodies = server.commands(&id(1));
    assert_eq!(bodies.len(), 4);
    assert!(bodies.iter().all(|body| body["input"]["id"] == input
        && body["input"]["expected_incarnation"] == "original"
        && body["lineage"] == "journal"
        && body["expected_planning"] == true));
    rig.hub.shutdown();
}

#[test]
fn bound_setup_fences_the_observed_session_without_marking_input_accepted() {
    let (server, rig, key) = guarded_rig();
    let binding = rig.hub.submit_binding(&key);
    let settle = |command, binding| settle_bound(&rig, &key, command, binding);
    assert_eq!(
        settle(Command::Claim, binding.clone()),
        ev_live::Outcome::Accepted
    );
    // An accepted claim does not mean the input was accepted.
    server.fault([Fault::Refuse(409, "conflict")]);
    let ev_live::Outcome::Failed(error) = settle(
        submit("input", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        binding.clone(),
    ) else {
        panic!("input refused")
    };
    assert!(!error.is_uncertain(), "{error}");
    let replacement = idle_journal("replacement");
    server.set_journal(&id(1), replacement);
    for command in [
        Command::Claim,
        Command::Configure {
            provider: "p".into(),
            model: "m".into(),
            effort: "e".into(),
        },
        Command::Planning { enabled: true },
    ] {
        assert!(matches!(
            settle(command, binding.clone()),
            ev_live::Outcome::Failed(_)
        ));
    }
    let bodies = server.commands(&id(1));
    assert_eq!(bodies.len(), 5);
    assert!(
        bodies
            .iter()
            .all(|body| body["expected_incarnation"] == "original")
    );
    assert_eq!(server.controller(&id(1)), "test-client");
    rig.hub.shutdown();
}

#[test]
fn unsupported_server_refuses_bound_setup() {
    let server = FakeServer::start("alpha");
    server.set_journal(&id(1), idle_journal("original"));
    let rig = rig(config(&server));
    let key = key("alpha", &id(1));
    live(&rig.hub.open(key.clone()));
    let binding = rig.hub.submit_binding(&key);
    for command in [
        Command::Claim,
        Command::Configure {
            provider: "p".into(),
            model: "m".into(),
            effort: "e".into(),
        },
        Command::Planning { enabled: true },
    ] {
        let request = rig.hub.request_submit(&key, command, binding.clone());
        wait_for("legacy setup settled", WAIT, || {
            rig.hub
                .requests()
                .load()
                .outcome(&key, request)
                .is_some_and(|o| !matches!(o, ev_live::Outcome::Pending))
        });
        assert!(matches!(
            rig.hub.requests().load().outcome(&key, request),
            Some(ev_live::Outcome::Failed(_))
        ));
    }
    assert_no_commands(&server, &id(1));
    rig.hub.shutdown();
}

#[test]
fn failed_setup_does_not_change_prior_input_uncertainty() {
    let (server, rig, key) = guarded_rig();
    let binding = rig.hub.submit_binding(&key);
    let settle = |command, binding| settle_bound(&rig, &key, command, binding);
    let input = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    server.fault([Fault::Drop, Fault::Drop, Fault::Drop]);
    let ev_live::Outcome::Failed(error) = settle(submit("input", input), binding.clone()) else {
        panic!("input result")
    };
    assert!(error.is_uncertain());
    server.fault([Fault::Refuse(409, "conflict")]);
    let ev_live::Outcome::Failed(error) = settle(
        Command::Configure {
            provider: String::new(),
            model: String::new(),
            effort: "high".into(),
        },
        binding.clone(),
    ) else {
        panic!("setup result")
    };
    assert!(
        !error.is_uncertain(),
        "the configure failure says nothing about the input"
    );
    assert_eq!(
        server.commands(&id(1)).len(),
        4,
        "setup must not resend the input"
    );
    server.fault([Fault::Refuse(409, "conflict")]);
    let ev_live::Outcome::Failed(error) = settle(submit("input", input), binding) else {
        panic!("retry result")
    };
    assert!(
        error.is_uncertain(),
        "the original input may still have been accepted"
    );
    rig.hub.shutdown();
}
