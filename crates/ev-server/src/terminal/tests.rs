use super::*;
use ev_client::{Client, Endpoint};
use ev_protocol::terminal::{Create, Input, Size};
use std::time::Duration;
use tower::ServiceExt;

fn fixture() -> (tempfile::TempDir, crate::App) {
    fixture_with(
        "stty -echo; printf READY; while IFS= read -r line; do printf 'RESPONSE:%s\\r\\n' \"$line\"; done",
    )
}
fn fixture_with(script: &str) -> (tempfile::TempDir, crate::App) {
    let root = tempfile::tempdir().unwrap();
    let config = crate::Config::new(
        root.path().join("state"),
        root.path().join("home"),
        root.path().into(),
    );
    let (shutdown, _) = tokio::sync::watch::channel(false);
    let mut app = crate::make_app(
        config,
        "secret".into(),
        shutdown,
        crate::identity::synthetic(),
    )
    .unwrap();
    app.trusted = true;
    let mut terminals = Manager::default();
    terminals.shell = Some(("/bin/sh".into(), vec!["-c".into(), script.into()]));
    app.shared_mut().terminals = Arc::new(terminals);
    let id = "a".repeat(32);
    app.sessions
        .create(
            &id,
            &root.path().to_string_lossy(),
            Vec::new(),
            ev_protocol::Settings {
                permissions: "ask".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    (root, app)
}
fn create(id: &str) -> Create {
    Create {
        id: id.into(),
        session: "a".repeat(32),
        size: Size {
            cols: 80,
            rows: 24,
            cell_width: 8,
            cell_height: 16,
        },
    }
}
async fn until_text(connection: &ev_client::TerminalConnection, text: &str) -> wire::State {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match connection.frames.recv().await.unwrap().unwrap() {
                wire::Frame::State(state)
                    if state
                        .rows
                        .iter()
                        .flat_map(|r| &r.runs)
                        .any(|r| r.text.contains(text)) =>
                {
                    return state;
                }
                wire::Frame::Error(error) => panic!("{error}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap()
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn socket_tcp_and_bearer_remote_upgrade_detach_restore_and_close() {
    let (root, app) = fixture();
    let unix = tokio::net::UnixListener::bind(root.path().join("t.sock")).unwrap();
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = tcp.local_addr().unwrap();
    let trusted_tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let trusted_address = trusted_tcp.local_addr().unwrap();
    let local = tokio::spawn(crate::transport::serve(
        unix,
        crate::router(app.clone()),
        app.shutdown.subscribe(),
        |_| None,
    ));
    let trusted = tokio::spawn(crate::transport::serve(
        trusted_tcp,
        crate::router(app.clone()),
        app.shutdown.subscribe(),
        Some,
    ));
    let mut network_app = app.clone();
    network_app.trusted = false;
    let network = tokio::spawn(crate::transport::serve(
        tcp,
        crate::network_router(network_app),
        app.shutdown.subscribe(),
        Some,
    ));
    for (index, endpoint) in [
        Endpoint::Socket(root.path().join("t.sock")),
        Endpoint::Tcp(trusted_address.to_string()),
        Endpoint::Remote {
            url: format!("http://{address}"),
            token: "secret".into(),
        },
    ]
    .into_iter()
    .enumerate()
    {
        // Tcp uses a trusted transport fixture; production TCP admission remains
        // bearer/tailnet policy, covered independently below.
        let client = Client::new(endpoint, "terminal-test");
        let id = format!("{:032x}", index + 1);
        let request = create(&id);
        let c = client.clone();
        let req = request.clone();
        let info = tokio::task::spawn_blocking(move || c.create_terminal(&req))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(info.cwd, root.path().to_string_lossy());
        let c = client.clone();
        let req = request.clone();
        assert_eq!(
            tokio::task::spawn_blocking(move || c.create_terminal(&req))
                .await
                .unwrap()
                .unwrap(),
            info
        );
        let first = client.attach_terminal(&id).unwrap();
        until_text(&first, "READY").await;
        first.input.send(Input::Text("one\n".into())).unwrap();
        let state = until_text(&first, "RESPONSE:one").await;
        drop(first);
        let again = client.attach_terminal(&id).unwrap();
        let baseline = until_text(&again, "RESPONSE:one").await;
        assert_eq!(baseline.base, 0);
        assert_ne!(baseline.attachment, state.attachment);
        again.input.send(Input::Text("two\n".into())).unwrap();
        until_text(&again, "RESPONSE:two").await;
        drop(again);
        let c = client.clone();
        let close_id = id.clone();
        tokio::task::spawn_blocking(move || c.close_terminal(&close_id))
            .await
            .unwrap()
            .unwrap();
        let missing = client.attach_terminal(&id).unwrap();
        let error = tokio::time::timeout(Duration::from_secs(5), missing.frames.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(error.contains("404"), "{error}");
        assert!(app.terminals.handle(&id).is_err());
    }
    app.shutdown.send_replace(true);
    app.terminals.shutdown();
    app.terminals.tasks.close();
    app.terminals.tasks.wait().await;
    for task in [local, trusted, network] {
        task.await.unwrap().unwrap();
    }
    app.sessions.shutdown().unwrap();
}
#[tokio::test]
async fn terminal_authentication_precedes_body_and_upgrade_admission() {
    let (_root, mut app) = fixture();
    app.trusted = false;
    let router = crate::network_router(app.clone());
    for (auth, origin, status) in [
        (None, None, 401),
        (Some("Bearer wrong"), None, 401),
        (Some("Bearer secret"), Some("null"), 403),
        (Some("Bearer secret"), Some("https://example.com"), 403),
    ] {
        let mut request = Request::builder()
            .method("GET")
            .uri(format!("/v1/terminals/{}/attach", "1".repeat(32)))
            .header("X-Ev-Client", "test");
        if let Some(auth) = auth {
            request = request.header("Authorization", auth);
        }
        if let Some(origin) = origin {
            request = request.header("Origin", origin);
        }
        let response = router
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), status);
    }
    let body = Body::from_stream(tokio_stream::pending::<
        Result<axum::body::Bytes, std::io::Error>,
    >());
    let response = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/terminals")
                .header("X-Ev-Client", "test")
                .body(body)
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    app.sessions.shutdown().unwrap();
}
#[tokio::test]
async fn malformed_handshake_never_fences_existing_controller() {
    let (_root, app) = fixture();
    let id = "1".repeat(32);
    app.terminals
        .create(
            create(&id),
            std::env::temp_dir().to_string_lossy().into_owned(),
        )
        .unwrap();
    let handle = app.terminals.handle(&id).unwrap();
    let attachment = handle.attach().await.unwrap();
    let response = crate::router(app.clone())
        .oneshot(
            Request::builder()
                .uri(format!("/v1/terminals/{id}/attach"))
                .header("X-Ev-Client", "test")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    // the next successful attach advances by exactly one, not two.
    let next = handle.attach().await.unwrap();
    assert_eq!(next.epoch, attachment.epoch + 1);
    app.terminals.shutdown();
    app.sessions.shutdown().unwrap();
}
#[test]
fn missing_cwd_has_no_fallback_and_close_is_idempotent() {
    let mut manager = Manager::default();
    manager.shell = Some(("/bin/sh".into(), vec!["-c".into(), "exit".into()]));
    let id = "2".repeat(32);
    assert!(
        manager
            .create(create(&id), "/no/such/terminal-directory".into())
            .is_err()
    );
    assert!(manager.handle(&id).is_err());
    manager.close(&id).unwrap();
    manager.close(&id).unwrap();
}

#[test]
fn close_before_create_fences_even_an_unknown_identity() {
    let mut manager = Manager::default();
    manager.shell = Some(("/bin/sh".into(), vec!["-c".into(), "exit 99".into()]));
    let id = "3".repeat(32);
    manager.close(&id).unwrap();
    let error = manager
        .create(
            create(&id),
            std::env::temp_dir().to_string_lossy().into_owned(),
        )
        .unwrap_err();
    assert_eq!(error.status, StatusCode::NOT_FOUND);
    assert!(manager.handle(&id).is_err());
}

/// Causal loopback/PTY observer timing, not native presentation or WAN FPS.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "opt-in local PTY/WebSocket latency and payload counters"]
async fn terminal_loopback_perf() {
    let (root, app) = fixture();
    let path = root.path().join("p.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let server = tokio::spawn(crate::transport::serve(
        listener,
        crate::router(app.clone()),
        app.shutdown.subscribe(),
        |_| None,
    ));
    let client = Client::new(Endpoint::Socket(path), "terminal-perf");
    let id = "4".repeat(32);
    let c = client.clone();
    let request = create(&id);
    tokio::task::spawn_blocking(move || c.create_terminal(&request))
        .await
        .unwrap()
        .unwrap();
    let connection = client.attach_terminal(&id).unwrap();
    until_text(&connection, "READY").await;
    let mut times = Vec::new();
    let mut bytes = 0usize;
    let mut rows = 0usize;
    let mut states = 0usize;
    for index in 0..220 {
        // a reader types far slower than a frame; back-to-back samples would
        // time the flood pacing, not an echo.
        tokio::time::sleep(Duration::from_millis(20)).await;
        let marker = format!("sample-{index:04}");
        let expected = format!("RESPONSE:{marker}");
        let start = std::time::Instant::now();
        connection
            .input
            .send(Input::Text(format!("{marker}\n")))
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let frame = connection.frames.recv().await.unwrap().unwrap();
                let length = frame.encode().unwrap().len();
                if let wire::Frame::State(state) = frame {
                    let found = state
                        .rows
                        .iter()
                        .flat_map(|r| &r.runs)
                        .any(|r| r.text.contains(&expected));
                    if index >= 20 {
                        bytes += length;
                        rows += state.rows.len();
                        states += 1;
                    }
                    if found {
                        break;
                    }
                }
            }
        })
        .await
        .unwrap();
        if index >= 20 {
            times.push(start.elapsed().as_micros());
        }
    }
    times.sort_unstable();
    println!(
        "terminal-loopback: samples={} p50={}us p95={}us p99={}us max={}us binary-state-bytes={} changed-rows={} states={}; local observer only, not FPS/native/WAN",
        times.len(),
        times[times.len() / 2],
        times[times.len() * 95 / 100],
        times[times.len() * 99 / 100],
        times[times.len() - 1],
        bytes,
        rows,
        states
    );
    let mut bursts = Vec::new();
    for burst in 0..20 {
        use std::fmt::Write as _;
        // commands a reader runs are spaced out; without a gap this would
        // time sustained output instead.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let mut payload = String::new();
        for index in 0..16 {
            writeln!(payload, "burst-{burst:02}-{index:02}").unwrap();
        }
        let expected = format!("RESPONSE:burst-{burst:02}-15");
        let start = std::time::Instant::now();
        connection.input.send(Input::Text(payload)).unwrap();
        until_text(&connection, &expected).await;
        bursts.push(start.elapsed().as_micros());
    }
    bursts.sort_unstable();
    println!(
        "terminal-loopback burst-tail: 20 bursts, 16 records per semantic input; p50={}us p95={}us max={}us; local final-state observer only",
        bursts[10], bursts[19], bursts[19]
    );
    drop(connection);
    app.shutdown.send_replace(true);
    app.terminals.shutdown();
    app.terminals.tasks.close();
    app.terminals.tasks.wait().await;
    server.await.unwrap().unwrap();
    app.sessions.shutdown().unwrap();
}

#[test]
fn closing_owners_still_count_toward_terminal_admission() {
    let mut manager = Manager::default();
    manager.shell = Some(("/bin/sh".into(), vec!["-c".into(), "exit 42".into()]));
    manager
        .registry
        .lock()
        .unwrap()
        .closing
        .extend((0..32).map(|n| format!("{n:032x}")));
    let result = manager.create(
        create(&"f".repeat(32)),
        std::env::temp_dir().to_string_lossy().into_owned(),
    );
    manager.registry.lock().unwrap().closing.clear();
    assert_eq!(result.unwrap_err().status, StatusCode::CONFLICT);
}
#[tokio::test]
async fn attachment_admission_is_bounded_without_fencing_existing_owner() {
    let (_root, app) = fixture();
    let id = "5".repeat(32);
    app.terminals
        .create(
            create(&id),
            std::env::temp_dir().to_string_lossy().into_owned(),
        )
        .unwrap();
    let handle = app.terminals.handle(&id).unwrap();
    let old = handle.attach().await.unwrap();
    let semaphore = app
        .terminals
        .attachments
        .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(128)));
    let permits: Vec<_> = (0..128)
        .map(|_| semaphore.clone().try_acquire_owned().unwrap())
        .collect();
    let response = crate::router(app.clone())
        .oneshot(
            Request::builder()
                .uri(format!("/v1/terminals/{id}/attach"))
                .header("X-Ev-Client", "test")
                .header("Connection", "Upgrade")
                .header("Upgrade", "websocket")
                .header("Sec-WebSocket-Version", "13")
                .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let new = handle.attach().await.unwrap();
    assert_eq!(new.epoch, old.epoch + 1);
    drop(permits);
    app.terminals.shutdown();
    app.sessions.shutdown().unwrap();
}

/// Output flood through the whole PTY/parser/WebSocket/client path. The paced
/// reader stands in for a viewer that takes one state per display refresh.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "opt-in local PTY/WebSocket flood throughput and payload counters"]
async fn terminal_flood_perf() {
    // the bound: the same output with no viewer attached, so only the PTY
    // and the parser work.
    {
        let (_root, app) = fixture_with("seq 1 1500000");
        let id = "7".repeat(32);
        let mut request = create(&id);
        request.size.cols = 180;
        request.size.rows = 50;
        let start = std::time::Instant::now();
        app.terminals
            .create(request, std::env::temp_dir().to_string_lossy().into_owned())
            .unwrap();
        let handle = app.terminals.handle(&id).unwrap();
        while !handle.exited.load(std::sync::atomic::Ordering::Acquire) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        println!("terminal-flood detached: {}ms", start.elapsed().as_millis());
        app.terminals.shutdown();
        app.sessions.shutdown().unwrap();
    }
    for (name, script, pace) in [
        ("plain", "seq 1 1500000", None),
        (
            "plain-120hz",
            "seq 1 1500000",
            Some(Duration::from_micros(8_333)),
        ),
        (
            "styled",
            "awk 'BEGIN{for(i=0;i<300000;i++)printf \"\\033[3%dm%07d \\033[1;4%dmword\\033[0m tail text %d\\n\",i%8,i,i%7,i}'",
            None,
        ),
    ] {
        let (root, app) = fixture_with(&format!(
            "stty -echo; printf READY; read line; {script}; printf DONE-FLOOD; read line"
        ));
        let path = root.path().join("p.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(crate::transport::serve(
            listener,
            crate::router(app.clone()),
            app.shutdown.subscribe(),
            |_| None,
        ));
        let client = Client::new(Endpoint::Socket(path), "terminal-perf");
        let id = "6".repeat(32);
        let c = client.clone();
        let mut request = create(&id);
        request.size.cols = 180;
        request.size.rows = 50;
        tokio::task::spawn_blocking(move || c.create_terminal(&request))
            .await
            .unwrap()
            .unwrap();
        let connection = client.attach_terminal(&id).unwrap();
        until_text(&connection, "READY").await;
        let start = std::time::Instant::now();
        connection.input.send(Input::Text("\n".into())).unwrap();
        let (mut states, mut bytes, mut rows, mut gap) = (0usize, 0usize, 0usize, Duration::ZERO);
        let mut last = start;
        tokio::time::timeout(Duration::from_secs(120), async {
            loop {
                let frame = connection.frames.recv().await.unwrap().unwrap();
                let wire::Frame::State(state) = frame else {
                    continue;
                };
                states += 1;
                rows += state.rows.len();
                gap = gap.max(last.elapsed());
                last = std::time::Instant::now();
                let done = state
                    .rows
                    .iter()
                    .flat_map(|r| &r.runs)
                    .any(|r| r.text.contains("DONE-FLOOD"));
                bytes += wire::Frame::State(state).encode().unwrap().len();
                if done {
                    break;
                }
                if let Some(pace) = pace {
                    tokio::time::sleep(pace).await;
                }
            }
        })
        .await
        .unwrap();
        let elapsed = start.elapsed();
        println!(
            "terminal-flood {name}: {}ms states={states} ({}/s) state-bytes={bytes} rows={rows} longest-gap={}ms",
            elapsed.as_millis(),
            states as u128 * 1000 / elapsed.as_millis().max(1),
            gap.as_millis(),
        );
        drop(connection);
        app.shutdown.send_replace(true);
        app.terminals.shutdown();
        app.terminals.tasks.close();
        app.terminals.tasks.wait().await;
        server.await.unwrap().unwrap();
        app.sessions.shutdown().unwrap();
    }
}
