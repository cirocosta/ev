use super::*;
use axum::{Json, Router, routing::get};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::Relaxed},
};
use std::time::Duration;
use tokio::net::{TcpListener, UnixListener};
use tokio::sync::{Notify, Semaphore};

mod subagents;

const DNS: &str = "same.second.fixture";
const WAIT: Duration = Duration::from_secs(3);

#[derive(Default)]
struct Status {
    calls: AtomicUsize,
    entered: Notify,
    release: Notify,
}

struct Peer {
    probes: Arc<AtomicUsize>,
    volumes: Arc<AtomicUsize>,
    addr: std::net::SocketAddr,
}

// Separate 127/8 addresses let both fixtures use the same ephemeral port.
async fn peer(case: u8, number: u8, port: u16, compatible: bool) -> Peer {
    let listener = TcpListener::bind((std::net::Ipv4Addr::new(127, 124, case, number), port))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let probes = Arc::new(AtomicUsize::new(0));
    let count = probes.clone();
    let volumes = Arc::new(AtomicUsize::new(0));
    let volume_count = volumes.clone();
    let router = Router::new()
        .route(
            "/v1/info",
            get(move || async move {
                count.fetch_add(1, Relaxed);
                Json(json!({"api":if compatible { ev_protocol::API } else { 0 }}))
            }),
        )
        .fallback(move || async move {
            volume_count.fetch_add(1, Relaxed);
            (
                StatusCode::NOT_FOUND,
                format!("volume missing on peer {number}"),
            )
        });
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Peer {
        probes,
        volumes,
        addr,
    }
}

async fn tailnet(
    case: u8,
    first_dns: &str,
    second_compatible: bool,
    second_status: Option<StatusCode>,
) -> (tempfile::TempDir, App, Arc<Status>, [Peer; 2]) {
    let (root, mut app) = fixture(true);
    let first = peer(case, 1, 0, true).await;
    let port = first.addr.port();
    let second = peer(case, 2, port, second_compatible).await;
    let node = |dns: &str, peer: &Peer| json!({"DNSName":dns,"TailscaleIPs":[peer.addr.ip()],"OS":"linux","UserID":42,"Online":true});
    let reply = json!({"Self":{"DNSName":"self.fixture","UserID":42},"Peer":{
        "a":node(first_dns, &first), "b":node(DNS, &second)
    }});
    let status = Arc::new(Status::default());
    let state = status.clone();
    let router = Router::new().route(
        "/localapi/v0/status",
        get(move || async move {
            match state.calls.fetch_add(1, Relaxed) {
                0 if second_status.is_some() => {
                    state.entered.notify_one();
                    state.release.notified().await;
                }
                1 => return (second_status.unwrap_or(StatusCode::OK), Json(reply)),
                _ => {}
            }
            (StatusCode::OK, Json(reply))
        }),
    );
    install_tailnet(&root, &mut app, port, router);
    (root, app, status, [first, second])
}

fn install_tailnet(root: &tempfile::TempDir, app: &mut App, port: u16, router: Router) {
    let path = root.path().join("tailnet.sock");
    let listener = UnixListener::bind(&path).unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    app.shared_mut().targets = Arc::new(crate::targets::Targets {
        config: app.config.clone(),
        name: Arc::new(std::sync::OnceLock::from("self.fixture".to_owned())),
        hostname: String::new(),
        discovery: Arc::new(ev_remote::discovery::Discovery::fixture(
            Arc::new(ev_remote::tailnet::Daemon::at_socket(path)),
            port,
        )),
        workers: Arc::default(),
        host: std::sync::OnceLock::new(),
        presence: crate::notifications::Presence::new(app.notifications.clone()),
    });
}

async fn pull_response(app: App, machine: &str) -> Response {
    request(
        app,
        "POST",
        "/v1/volumes/pull",
        &json!({"machine":machine,"volume":"a".repeat(32)}).to_string(),
    )
    .await
}

async fn pull(app: App, machine: &str) -> Value {
    let response = pull_response(app, machine).await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let frame: Value =
        serde_json::from_str(std::str::from_utf8(&bytes).unwrap().lines().last().unwrap()).unwrap();
    assert_eq!(frame["type"], "error");
    frame
}

fn probes(peers: &[Peer; 2]) -> [usize; 2] {
    peers.each_ref().map(|peer| peer.probes.load(Relaxed))
}

#[tokio::test]
async fn cold_dns_resolution_and_fallback() {
    let mismatch = format!(
        "same: the remote ev server speaks API 0; this machine speaks API {}. Update ev on the remote machine.",
        ev_protocol::API
    );
    for (case, name, first_dns, compatible, counts, message) in [
        (
            1,
            "SAME.Second.FIXTURE.",
            "same.first.fixture",
            true,
            [0, 1],
            "volume missing on peer 2",
        ),
        (
            2,
            DNS,
            "SAME.SECOND.FIXTURE.",
            true,
            [1, 1],
            "volume missing on peer 1",
        ),
        (
            3,
            "same",
            "same.first.fixture",
            true,
            [1, 1],
            "volume missing on peer 1",
        ),
        (
            4,
            DNS,
            "same.first.fixture",
            false,
            [0, 1],
            mismatch.as_str(),
        ),
        (
            5,
            "absent.fixture",
            "same.first.fixture",
            true,
            [1, 1],
            "machine \"absent.fixture\" is not reachable",
        ),
    ] {
        let (_root, app, status, peers) = tailnet(case, first_dns, compatible, None).await;
        let error = pull(app.clone(), name).await;
        assert_eq!(probes(&peers), counts, "{name}");
        if !compatible {
            assert!(peers.iter().all(|p| p.volumes.load(Relaxed) == 0));
        }
        assert!(
            error["message"].as_str().unwrap().contains(message),
            "{error}"
        );
        assert_eq!(status.calls.load(Relaxed), 1, "{name}");
        app.sessions.shutdown().unwrap();
    }
}

#[tokio::test]
async fn local_and_saved_profiles_take_precedence() {
    let (_root, app, status, peers) = tailnet(6, "self.fixture", false, None).await;
    ev_client::remotes::Profiles {
        remotes: ["self.fixture", DNS, "older"]
            .into_iter()
            .map(|name| {
                let peer = &peers[usize::from(name == "older")];
                (
                    name.into(),
                    ev_client::remotes::Remote {
                        url: format!("http://{}", peer.addr),
                        token: "fixture-secret".into(),
                    },
                )
            })
            .collect(),
        ..Default::default()
    }
    .save(&app.config.state_dir.join("remotes.json"))
    .unwrap();
    let local = pull(app.clone(), "self.fixture").await;
    assert_eq!(local["message"], "the volume is already on this machine");
    let saved = pull(app.clone(), DNS).await;
    assert!(
        saved["message"]
            .as_str()
            .unwrap()
            .contains("volume missing on peer 1"),
        "{saved}"
    );
    let older = pull(app.clone(), "older").await;
    let message = older["message"].as_str().unwrap();
    assert!(
        message.contains(&format!(
            "older: the remote ev server speaks API 0; this machine speaks API {}. Update ev on the remote machine.",
            ev_protocol::API
        )),
        "{older}"
    );
    assert!(!message.contains("fixture-secret"));
    assert_eq!(status.calls.load(Relaxed), 0);
    assert_eq!(probes(&peers), [1, 1]);
    assert_eq!(peers[0].volumes.load(Relaxed), 1);
    assert_eq!(peers[1].volumes.load(Relaxed), 0);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn an_unverified_saved_machine_says_why() {
    let (_root, app) = fixture(true);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let refusing = listener.local_addr().unwrap();
    let router = Router::new().fallback(async || {
        let body = json!({"error":"peer-sentinel","code":"unauthorized"});
        (StatusCode::UNAUTHORIZED, Json(body))
    });
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    // the listener goes at the end of its block, so nothing answers there.
    let stopped = {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap()
    };
    ev_client::remotes::Profiles {
        remotes: [("refusing", refusing), ("stopped", stopped)]
            .into_iter()
            .map(|(name, addr)| {
                let url = format!("http://{addr}");
                let token = "fixture-secret".into();
                (name.into(), ev_client::remotes::Remote { url, token })
            })
            .collect(),
        ..Default::default()
    }
    .save(&app.config.state_dir.join("remotes.json"))
    .unwrap();
    for (name, reason, code) in [
        (
            "refusing",
            "it refused the token (401)",
            ev_session::ErrorCode::Forbidden,
        ),
        (
            "stopped",
            "the connection failed",
            ev_session::ErrorCode::Unavailable,
        ),
    ] {
        let error = pull(app.clone(), name).await;
        let message = error["message"].as_str().unwrap();
        assert!(message.starts_with(&format!("{name}: could not verify")));
        assert!(message.contains(reason), "{message}");
        assert!(!message.contains("fixture-secret") && !message.contains("sentinel"));
        // a subagent's launch is retried unless the machine refused it.
        let targets = app.targets.clone();
        let refused = tokio::task::spawn_blocking(move || targets.subagent_client(name))
            .await
            .unwrap()
            .err()
            .unwrap();
        assert_eq!(refused.code, code, "{name}");
        assert_eq!(refused.to_string(), message);
    }
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn scoped_dns_does_not_wait_for_or_publish_a_full_refresh() {
    let (_root, app, status, peers) =
        tailnet(7, "same.first.fixture", true, Some(StatusCode::OK)).await;
    let refresh = tokio::spawn(request(app.clone(), "GET", "/v1/machines?refresh=1", ""));
    tokio::time::timeout(WAIT, status.entered.notified())
        .await
        .unwrap();
    // Capture the result before releasing the refresh, even on failure.
    let scoped = tokio::time::timeout(WAIT, pull(app.clone(), DNS)).await;
    let pending = !refresh.is_finished();
    let scoped_probes = probes(&peers);
    let scoped_generation = app.targets.presence.generation();
    status.release.notify_one();
    let listed = value(refresh.await.unwrap()).await;
    let error = scoped.expect("scoped lookup waited for the full refresh");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("volume missing on peer 2"),
        "{error}"
    );
    assert!(pending);
    assert_eq!(scoped_probes, [0, 1]);
    assert_eq!(scoped_generation, 0);
    assert_eq!(app.targets.presence.generation(), 1);
    assert_eq!(app.targets.discovery.snapshot(false).unwrap().0, 1);
    assert_eq!(listed.as_array().unwrap().len(), 3);
    assert_eq!(probes(&peers), [1, 2]);
    // A warm lookup reuses the full snapshot without any new status or probes.
    assert_eq!(pull(app.clone(), DNS).await, error);
    assert_eq!(status.calls.load(Relaxed), 2);
    assert_eq!(probes(&peers), [1, 2]);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn scoped_dns_returns_busy_until_capacity_frees() {
    let (root, mut app) = fixture(true);
    let a = peer(9, 1, 0, true).await;
    let port = a.addr.port();
    let b = peer(9, 2, port, true).await;
    let c = peer(9, 3, port, true).await;
    let node = |dns: &str, peer: &Peer| json!({"DNSName":dns,"TailscaleIPs":[peer.addr.ip()],"OS":"linux","UserID":42,"Online":true});
    let reply = json!({"Self":{"DNSName":"self.fixture","UserID":42},"Peer":{
        "a":node("a.fixture", &a), "b":node("b.fixture", &b), "c":node("c.fixture", &c)
    }});
    let entered = Arc::new(Semaphore::new(0));
    let release = Arc::new(Semaphore::new(0));
    let router = Router::new().route(
        "/localapi/v0/status",
        get({
            let entered = entered.clone();
            let release = release.clone();
            move || async move {
                entered.add_permits(1);
                release.acquire().await.unwrap().forget();
                Json(reply)
            }
        }),
    );
    install_tailnet(&root, &mut app, port, router);
    let first = tokio::spawn(pull(app.clone(), "a.fixture"));
    let second = tokio::spawn(pull(app.clone(), "b.fixture"));
    tokio::time::timeout(WAIT, entered.acquire_many(2))
        .await
        .unwrap()
        .unwrap()
        .forget();
    let disconnected = pull_response(app.clone(), "a.fixture").await;
    let cancelled = disconnected
        .extensions()
        .get::<tokio_util::sync::CancellationToken>()
        .unwrap()
        .clone();
    let discovery = &app.targets.discovery;
    tokio::time::timeout(WAIT, async {
        while discovery.fixture_waiters("a.fixture") != 1 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("request did not join the held route");
    drop(disconnected);
    tokio::time::timeout(WAIT, cancelled.cancelled())
        .await
        .expect("disconnected pull was not cancelled");
    assert_eq!(discovery.fixture_waiters("a.fixture"), 1);
    let busy = tokio::time::timeout(WAIT, pull(app.clone(), "c.fixture")).await;
    assert_eq!(c.probes.load(Relaxed), 0);
    release.add_permits(3);
    let first = first.await.unwrap();
    let second = second.await.unwrap();
    assert!(
        first["message"]
            .as_str()
            .unwrap()
            .contains("volume missing on peer 1")
    );
    assert!(
        second["message"]
            .as_str()
            .unwrap()
            .contains("volume missing on peer 2")
    );
    let idle = tokio::time::timeout(
        WAIT,
        app.transfers
            .acquire_many(crate::api::LONG_WORKERS.try_into().unwrap()),
    )
    .await
    .expect("volume workers did not finish")
    .unwrap();
    drop(idle);
    assert_eq!(a.volumes.load(Relaxed), 1);
    assert_eq!(b.volumes.load(Relaxed), 1);
    assert_eq!(c.volumes.load(Relaxed), 0);
    assert_eq!(discovery.fixture_waiters("a.fixture"), 0);
    assert_eq!(a.probes.load(Relaxed), 1);
    assert_eq!(c.probes.load(Relaxed), 0);
    let retried = pull(app.clone(), "c.fixture").await;
    assert_eq!(c.probes.load(Relaxed), 1);
    assert!(
        retried["message"]
            .as_str()
            .unwrap()
            .contains("volume missing on peer 3"),
        "{retried}"
    );
    let busy = busy.unwrap();
    assert_eq!(busy["status"], 503);
    assert_eq!(busy["code"], "discovery_busy");
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn failed_scoped_status_can_use_in_flight_full_refresh() {
    let (_root, app, status, peers) = tailnet(
        8,
        "same.first.fixture",
        true,
        Some(StatusCode::SERVICE_UNAVAILABLE),
    )
    .await;
    let refresh = tokio::spawn(request(app.clone(), "GET", "/v1/machines?refresh=1", ""));
    tokio::time::timeout(WAIT, status.entered.notified())
        .await
        .unwrap();
    let mut scoped = tokio::spawn(pull(app.clone(), DNS));
    // A result before release would be based on the failed scoped status alone.
    let early = tokio::time::timeout(Duration::from_secs(1), &mut scoped).await;
    status.release.notify_one();
    assert_eq!(refresh.await.unwrap().status(), StatusCode::OK);
    let error = match early {
        Ok(result) => result.unwrap(),
        Err(_) => tokio::time::timeout(WAIT, scoped).await.unwrap().unwrap(),
    };
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("volume missing on peer 2"),
        "{error}"
    );
    assert_eq!(status.calls.load(Relaxed), 2);
    assert_eq!(probes(&peers), [1, 1]);
    app.sessions.shutdown().unwrap();
}
