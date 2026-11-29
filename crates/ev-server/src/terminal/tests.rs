use super::*;
use ev_client::{Client, Endpoint};
use ev_protocol::terminal::{Create, Input, Size};
use serde_json::json;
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
type Served = tokio::task::JoinHandle<std::io::Result<()>>;
/// Serves `app` on a socket in `root` and creates the terminal `request`.
async fn served(root: &tempfile::TempDir, app: &crate::App, request: Create) -> (Client, Served) {
    let path = root.path().join("t.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let server = tokio::spawn(crate::transport::serve(
        listener,
        crate::router(app.clone()),
        app.shutdown.subscribe(),
        |_| None,
    ));
    let client = Client::new(Endpoint::Socket(path), "terminal-test");
    let creating = client.clone();
    tokio::task::spawn_blocking(move || creating.create_terminal(&request, wire::Appearance::Dark))
        .await
        .unwrap()
        .unwrap();
    (client, server)
}
/// Ends the terminals, then the listeners that served them.
async fn stop(app: crate::App, servers: impl IntoIterator<Item = Served>) {
    app.shutdown.send_replace(true);
    app.terminals.shutdown();
    app.terminals.tasks.close();
    app.terminals.tasks.wait().await;
    for server in servers {
        server.await.unwrap().unwrap();
    }
    app.sessions.shutdown().unwrap();
}
fn test_session(app: &crate::App) -> Arc<ev_session::Session> {
    app.sessions.get(&create("").session).unwrap()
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
    .unwrap_or_else(|_| panic!("timed out waiting for {text}"))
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
        let info =
            tokio::task::spawn_blocking(move || c.create_terminal(&req, wire::Appearance::Dark))
                .await
                .unwrap()
                .unwrap();
        assert_eq!(info.cwd, root.path().to_string_lossy());
        let c = client.clone();
        let req = request.clone();
        assert_eq!(
            tokio::task::spawn_blocking(move || c.create_terminal(&req, wire::Appearance::Dark))
                .await
                .unwrap()
                .unwrap(),
            info
        );
        let first = client.attach_terminal(&id, wire::Appearance::Dark).unwrap();
        until_text(&first, "READY").await;
        first.input.send(Input::Text("one\n".into())).unwrap();
        let state = until_text(&first, "RESPONSE:one").await;
        drop(first);
        let again = client.attach_terminal(&id, wire::Appearance::Dark).unwrap();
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
        let missing = client.attach_terminal(&id, wire::Appearance::Dark).unwrap();
        let error = tokio::time::timeout(Duration::from_secs(5), missing.frames.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(error.contains("404"), "{error}");
        assert!(app.terminals.handle(&id).is_err());
    }
    stop(app, [local, trusted, network]).await;
}
/// The next state that carries a palette.
async fn until_colors(connection: &ev_client::TerminalConnection) -> wire::State {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match connection.frames.recv().await.unwrap().unwrap() {
                wire::Frame::State(state) if !state.colors.is_empty() => return state,
                wire::Frame::Error(error) => panic!("{error}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap()
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_creator_and_the_controller_choose_the_colors_and_an_old_client_gets_dark() {
    use wire::Appearance::{Dark, Light};
    // the shell asks for its background before any viewer attaches, and
    // prints the 24-byte answer without its escapes.
    let (root, app) = fixture_with(
        "stty raw -echo; printf '\\033]11;?\\007'; r=$(dd bs=1 count=24 2>/dev/null | tr -d '\\033\\007'); printf 'GOT:%s\\r\\n' \"$r\"; exec sleep 600",
    );
    let light = "a".repeat(32);
    let (client, server) = served(&root, &app, create(&light)).await;
    // the same creation naming another appearance is the same terminal:
    // the appearance is not part of its identity.
    let c = client.clone();
    let request = create(&light);
    tokio::task::spawn_blocking(move || c.create_terminal(&request, Light))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(app.terminals.registry.lock().unwrap().resources.len(), 1);

    let id = "b".repeat(32);
    let c = client.clone();
    let request = create(&id);
    tokio::task::spawn_blocking(move || c.create_terminal(&request, Light))
        .await
        .unwrap()
        .unwrap();
    // the shell asked before anything could change the appearance.
    let viewer = client.attach_terminal(&id, Light).unwrap();
    until_text(&viewer, "GOT:]11;rgb:fafa/fbfb/fcfc").await;
    drop(viewer);
    let viewer = client.attach_terminal(&id, Light).unwrap();
    let colors = until_colors(&viewer).await.colors;
    assert_eq!(colors[..3], [0x0024_262d, 0x00fa_fbfc, 0x0097_5f17]);
    // a live change through the server's agreement reaches the owner.
    viewer.input.send(Input::Appearance(Dark)).unwrap();
    let change = until_colors(&viewer).await;
    assert_eq!(change.colors[..3], [0x00ee_eef1, 0x0018_191c, 0x00dc_a55c]);
    assert!(change.base != 0 && change.rows.is_empty());
    // a takeover in light shows light at once.
    let taken = client.attach_terminal(&id, Light).unwrap();
    assert_eq!(until_colors(&taken).await.colors[1], 0x00fa_fbfc);
    drop((viewer, taken));

    // an older client names no appearance.
    let old = "c".repeat(32);
    let c = client.clone();
    let body = serde_json::to_value(create(&old)).unwrap();
    tokio::task::spawn_blocking(move || {
        c.request_json_with_timeout("POST", "/v1/terminals", Some(&body), Duration::from_secs(5))
    })
    .await
    .unwrap()
    .unwrap();
    let viewer = client.attach_terminal(&old, Dark).unwrap();
    until_text(&viewer, "GOT:]11;rgb:1818/1919/1c1c").await;
    drop(viewer);
    stop(app, [server]).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_archived_session_closes_its_terminals_and_takes_no_new_one() {
    let (_root, app) = fixture();
    let send = |method: &'static str, path: String, body: String| {
        let router = crate::router(app.clone());
        async move {
            let request = Request::builder()
                .method(method)
                .uri(path)
                .header("X-Ev-Client", "test")
                .body(Body::from(body))
                .unwrap();
            router.oneshot(request).await.unwrap().status()
        }
    };
    let session = "a".repeat(32);
    let terminal = |id: &str| serde_json::to_string(&create(id)).unwrap();
    let created = send("POST", "/v1/terminals".into(), terminal(&"1".repeat(32))).await;
    assert_eq!(created, StatusCode::OK);
    let archive = format!("/v1/sessions/{session}/archive");
    assert_eq!(send("PUT", archive, String::new()).await, StatusCode::OK);
    assert!(app.terminals.registry.lock().unwrap().resources.is_empty());
    // its shells ended with it, and it starts no new one.
    let refused = send("POST", "/v1/terminals".into(), terminal(&"2".repeat(32))).await;
    assert_eq!(refused, StatusCode::GONE);
    app.sessions.shutdown().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archive_waits_for_a_starting_terminal_to_acknowledge_close() {
    archive_waits_for_terminal_owner(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archive_waits_for_a_terminal_already_closing() {
    archive_waits_for_terminal_owner(false).await;
}

async fn archive_waits_for_terminal_owner(starting: bool) {
    let (_root, app) = fixture();
    let (status, ()) = held_owner_archive(&app, &create(&"1".repeat(32)), starting, || ()).await;
    assert_eq!(status, StatusCode::OK);
    app.sessions.shutdown().unwrap();
}

async fn held_owner_archive<T>(
    app: &crate::App,
    request: &Create,
    starting: bool,
    observe: impl FnOnce() -> T,
) -> (StatusCode, T) {
    // keep an admitted starter in the registry until its teardown is released.
    let session = app.sessions.get(&request.session).unwrap();
    {
        let mut registry = app.terminals.registry.lock().unwrap();
        registry.owners.insert(request.id.clone(), session);
        if starting {
            registry.starting.insert(request.id.clone());
        }
    }
    let archive = Request::builder()
        .method("PUT")
        .uri(format!("/v1/sessions/{}/archive", request.session))
        .header("X-Ev-Client", "test")
        .body(Body::empty())
        .unwrap();
    let mut reply = tokio::spawn(crate::router(app.clone()).oneshot(archive));
    let observation = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if app
                .terminals
                .registry
                .lock()
                .unwrap()
                .closed
                .contains(&request.id)
            {
                break tokio::time::timeout(Duration::from_millis(50), &mut reply)
                    .await
                    .ok()
                    .map(|result| result.unwrap().unwrap().status());
            }
            tokio::select! {
                result = &mut reply => break Some(result.unwrap().unwrap().status()),
                () = tokio::time::sleep(Duration::from_millis(2)) => {},
            }
        }
    })
    .await;
    let before_join = observe();
    {
        let mut registry = app.terminals.registry.lock().unwrap();
        registry.starting.remove(&request.id);
        registry.owners.remove(&request.id);
    }
    app.terminals.started.notify_all();
    assert_eq!(
        observation.unwrap(),
        None,
        "archive returned before the owner acknowledged close"
    );
    (reply.await.unwrap().unwrap().status(), before_join)
}

fn archive_source(source: &std::path::Path) {
    std::fs::create_dir(source).unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .current_dir(source)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-b", "main", "--template="]);
    std::fs::write(source.join("README"), "clean\n").unwrap();
    git(&["add", "README"]);
    git(&["commit", "-m", "fixture"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archive_drains_before_removing_a_workspace() {
    use ev_store::project::{Definition, Provisioner, recipe_key};
    use std::{fs, io::Write as _};
    use tokio_util::sync::CancellationToken;

    let (root, app) = fixture();
    let source = root.path().join("source");
    archive_source(&source);
    let provisioner = Provisioner::new(app.config.state_dir.join("managed")).unwrap();
    let cancellation = CancellationToken::new();
    for dirty in [false, true] {
        let request = Create {
            session: if dirty { "c" } else { "b" }.repeat(32),
            ..create(&if dirty { "3" } else { "2" }.repeat(32))
        };
        let intent = provisioner
            .intent(
                &request.session,
                "fixture",
                &Definition {
                    repository: source.to_string_lossy().into_owned(),
                    base_branch: "main".into(),
                },
                &"d".repeat(64),
                None,
            )
            .unwrap();
        let commit = provisioner.select(&intent, &cancellation).await.unwrap();
        let recipe = recipe_key(&intent, &commit);
        provisioner
            .checkout(&intent, &commit, &recipe, &cancellation)
            .await
            .unwrap();
        let workspace = std::path::Path::new(&intent.path);
        if dirty {
            fs::write(workspace.join("README"), "dirty\n").unwrap();
        }
        let header = json!({"id":request.session,"cwd":intent.path,"workspace":intent,"settings":{"permissions":"ask"}});
        let base = json!({"commit":commit,"recipe_key":recipe});
        let ready =
            json!({"id":intent.id,"path":intent.path,"branch":intent.branch,"commit":commit});
        let journals = app.config.state_dir.join("sessions");
        let mut journal =
            fs::File::create(journals.join(format!("{}.jsonl", request.session))).unwrap();
        for (n, (kind, value)) in [
            ("session", header),
            ("workspace_base", base),
            ("workspace_ready", ready),
        ]
        .into_iter()
        .enumerate()
        {
            writeln!(
                journal,
                "{}",
                json!({"seq":n+1,"type":kind,"time":"2026-10-18T00:00:00Z",(kind):value})
            )
            .unwrap();
        }
        let session = app.sessions.get(&request.session).unwrap();
        let archive_records = || {
            session
                .events()
                .into_iter()
                .filter(|e| e["type"] == "archive")
                .collect::<Vec<_>>()
        };
        let (status, before_join) = held_owner_archive(&app, &request, true, || {
            (
                session.is_closed(),
                workspace.exists(),
                archive_records().len(),
            )
        })
        .await;
        assert_eq!(
            before_join,
            (true, true, 0),
            "cleanup started before the owner joined"
        );
        if dirty {
            assert_eq!(status, StatusCode::CONFLICT);
            assert_eq!(
                fs::read_to_string(workspace.join("README")).unwrap(),
                "dirty\n"
            );
            assert_eq!(archive_records().len(), 1);
            assert_eq!(archive_records()[0]["archive"]["complete"], false);
        } else {
            assert_eq!(status, StatusCode::OK);
            assert!(!workspace.exists());
            assert_eq!(
                archive_records()
                    .iter()
                    .filter(|e| e["archive"]["complete"] == true)
                    .count(),
                1
            );
        }
    }
    app.sessions.shutdown().unwrap();
}

#[test]
fn terminal_drain_is_bound_to_the_archived_incarnation() {
    let (root, app) = fixture();
    let old = test_session(&app);
    let request = create(&"2".repeat(32));
    app.sessions
        .archive(&request.session, "test", false, false)
        .unwrap();
    app.sessions.delete(&request.session).unwrap();
    let replacement = app
        .sessions
        .create(
            &request.session,
            &root.path().to_string_lossy(),
            Vec::new(),
            ev_protocol::Settings {
                permissions: "ask".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    // a create that looked up the old session before archive must not spawn.
    let refused = app
        .terminals
        .create(request.clone(), &old, old.cwd(), wire::Appearance::Dark);
    assert_eq!(refused.unwrap_err().status, StatusCode::GONE);
    let id = request.id.clone();
    app.terminals
        .create(
            request,
            &replacement,
            replacement.cwd(),
            wire::Appearance::Dark,
        )
        .unwrap();
    app.terminals.close_session(&old);
    assert!(app.terminals.handle(&id).is_ok());
    app.terminals.shutdown();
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
            &test_session(&app),
            std::env::temp_dir().to_string_lossy().into_owned(),
            wire::Appearance::Dark,
        )
        .unwrap();
    let handle = app.terminals.handle(&id).unwrap();
    let attachment = handle.attach(wire::Appearance::Dark).await.unwrap();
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
    let next = handle.attach(wire::Appearance::Dark).await.unwrap();
    assert_eq!(next.epoch, attachment.epoch + 1);
    app.terminals.shutdown();
    app.sessions.shutdown().unwrap();
}
#[test]
fn missing_cwd_has_no_fallback_and_close_is_idempotent() {
    let (_root, app) = fixture();
    let manager = &app.terminals;
    let id = "2".repeat(32);
    assert!(
        manager
            .create(
                create(&id),
                &test_session(&app),
                "/no/such/terminal-directory".into(),
                wire::Appearance::Dark
            )
            .is_err()
    );
    assert!(manager.registry.lock().unwrap().owners.is_empty());
    assert!(manager.handle(&id).is_err());
    manager.close(&id).unwrap();
    manager.close(&id).unwrap();
}

#[test]
fn close_before_create_fences_even_an_unknown_identity() {
    let (_root, app) = fixture();
    let manager = &app.terminals;
    let id = "3".repeat(32);
    manager.close(&id).unwrap();
    let error = manager
        .create(
            create(&id),
            &test_session(&app),
            std::env::temp_dir().to_string_lossy().into_owned(),
            wire::Appearance::Dark,
        )
        .unwrap_err();
    assert_eq!(error.status, StatusCode::NOT_FOUND);
    assert!(manager.handle(&id).is_err());
}

/// A shell that exited keeps its screen, its scrollback and its status for a
/// viewer that attaches later, all of it delivered at the viewer's pace.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_exited_terminal_delivers_its_scrollback_and_status_to_a_later_viewer() {
    let (root, app) = fixture_with("seq 1 3000; exit 7");
    let id = "9".repeat(32);
    let request = create(&id);
    let (client, server) = served(&root, &app, request).await;
    let handle = app.terminals.handle(&id).unwrap();
    while !handle.exited.load(std::sync::atomic::Ordering::Acquire) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let connection = client.attach_terminal(&id, wire::Appearance::Dark).unwrap();
    let (mut history, mut states) = (0, 0);
    let code = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match connection.frames.recv().await.unwrap().unwrap() {
                wire::Frame::State(state) => {
                    states += 1;
                    // the baseline is the screen alone; the rest follows.
                    assert!(states > 1 || state.history_add.is_empty());
                    history += state.history_add.len();
                }
                wire::Frame::Exit { code } => break code,
                wire::Frame::Error(error) => panic!("{error}"),
            }
        }
    })
    .await
    .expect("the status follows the scrollback without waiting on a deadline");
    assert_eq!(code, Some(7));
    assert!(history >= 2900, "{history} rows of 3000 lines arrived");
    drop(connection);
    stop(app, [server]).await;
}

/// Causal loopback/PTY observer timing, not native presentation or WAN FPS.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "opt-in local PTY/WebSocket latency and payload counters"]
async fn terminal_loopback_perf() {
    let (root, app) = fixture();
    let id = "4".repeat(32);
    let request = create(&id);
    let (client, server) = served(&root, &app, request).await;
    let connection = client.attach_terminal(&id, wire::Appearance::Dark).unwrap();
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
    stop(app, [server]).await;
}

#[test]
fn fences_expire_and_an_exited_shell_gives_way_at_the_limit() {
    let (_root, app) = fixture_with("exit 0");
    let manager = &app.terminals;
    let session = test_session(&app);
    let cwd = || std::env::temp_dir().to_string_lossy().into_owned();
    // a full set of fresh fences refuses; once they have served their time
    // they are forgotten, so a long-lived server keeps creating terminals.
    {
        let mut registry = manager.registry.lock().unwrap();
        for n in 0..CLOSED {
            registry.tombstone(&format!("{n:032x}"));
        }
        assert!(!registry.fences());
        let old = std::time::Instant::now().checked_sub(FENCED).unwrap();
        for (at, _) in &mut registry.closed_order {
            *at = old;
        }
    }
    // every place taken by a shell that has exited: the next create
    // closes one of them rather than being refused.
    for n in 0..TERMINALS {
        manager
            .create(
                create(&format!("b{n:031x}")),
                &session,
                cwd(),
                wire::Appearance::Dark,
            )
            .unwrap();
    }
    let exited = |manager: &Manager| {
        let registry = manager.registry.lock().unwrap();
        registry.resources.values().all(|r| info(r).exited)
    };
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while !exited(manager) {
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
    manager
        .create(
            create(&"e".repeat(32)),
            &session,
            cwd(),
            wire::Appearance::Dark,
        )
        .unwrap();
    assert_eq!(manager.registry.lock().unwrap().resources.len(), TERMINALS);
    // a session's terminals close with it.
    manager.close_session(&session);
    assert!(manager.registry.lock().unwrap().resources.is_empty());
}

#[test]
fn closing_owners_still_count_toward_terminal_admission() {
    let (_root, app) = fixture();
    let manager = &app.terminals;
    let session = test_session(&app);
    manager
        .registry
        .lock()
        .unwrap()
        .owners
        .extend((0..32).map(|n| (format!("{n:032x}"), session.clone())));
    let result = manager.create(
        create(&"f".repeat(32)),
        &session,
        std::env::temp_dir().to_string_lossy().into_owned(),
        wire::Appearance::Dark,
    );
    manager.registry.lock().unwrap().owners.clear();
    assert_eq!(result.unwrap_err().status, StatusCode::CONFLICT);
}
#[tokio::test]
async fn attachment_admission_is_bounded_without_fencing_existing_owner() {
    let (_root, app) = fixture();
    let id = "5".repeat(32);
    app.terminals
        .create(
            create(&id),
            &test_session(&app),
            std::env::temp_dir().to_string_lossy().into_owned(),
            wire::Appearance::Dark,
        )
        .unwrap();
    let handle = app.terminals.handle(&id).unwrap();
    let old = handle.attach(wire::Appearance::Dark).await.unwrap();
    let semaphore = &app.terminals.attachments;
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
    let new = handle.attach(wire::Appearance::Dark).await.unwrap();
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
            .create(
                request,
                &test_session(&app),
                std::env::temp_dir().to_string_lossy().into_owned(),
                wire::Appearance::Dark,
            )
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
        let id = "6".repeat(32);
        let mut request = create(&id);
        request.size.cols = 180;
        request.size.rows = 50;
        let (client, server) = served(&root, &app, request).await;
        let connection = client.attach_terminal(&id, wire::Appearance::Dark).unwrap();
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
        stop(app, [server]).await;
    }
}

/// Relays TCP with a one-way delay and a byte rate in each direction, so a
/// loopback run has the shape of a slow link. Its queue is bounded, so the
/// sender meets backpressure as it would from a real path.
async fn impaired(
    upstream: std::net::SocketAddr,
    delay: Duration,
    rate: usize,
) -> std::net::SocketAddr {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    async fn pump(
        mut from: tokio::net::tcp::OwnedReadHalf,
        mut to: tokio::net::tcp::OwnedWriteHalf,
        delay: Duration,
        rate: usize,
    ) {
        let (send, mut queue) = tokio::sync::mpsc::channel::<(tokio::time::Instant, Vec<u8>)>(4);
        tokio::spawn(async move {
            let mut buffer = vec![0; 16 << 10];
            while let Ok(n) = from.read(&mut buffer).await {
                if n == 0
                    || send
                        .send((tokio::time::Instant::now(), buffer[..n].to_vec()))
                        .await
                        .is_err()
                {
                    break;
                }
            }
        });
        let mut free = tokio::time::Instant::now();
        while let Some((arrived, bytes)) = queue.recv().await {
            tokio::time::sleep_until((arrived + delay).max(free)).await;
            if to.write_all(&bytes).await.is_err() {
                break;
            }
            let cost = Duration::from_micros((bytes.len() * 1_000_000 / rate) as u64);
            free = tokio::time::Instant::now().max(free) + cost;
        }
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let Ok(server) = tokio::net::TcpStream::connect(upstream).await else {
                continue;
            };
            let _ = client.set_nodelay(true);
            let _ = server.set_nodelay(true);
            let (client_read, client_write) = client.into_split();
            let (server_read, server_write) = server.into_split();
            tokio::spawn(pump(client_read, server_write, delay, rate));
            tokio::spawn(pump(server_read, client_write, delay, rate));
        }
    });
    address
}

/// What a remote reader waits for over a slow link: an echo, the first and
/// the complete screen of a reattachment, and an interrupt during a flood.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "opt-in terminal timings over a delayed, rate-limited loopback relay"]
#[allow(clippy::cast_precision_loss, clippy::too_many_lines)]
async fn terminal_link_perf() {
    for (name, delay, rate) in [
        ("25ms+1MB/s", Duration::from_millis(25), 1 << 20),
        ("50ms+250KB/s", Duration::from_millis(50), 250 << 10),
    ] {
        let (_root, app) = fixture_with(
            "stty -echo; seq 1 20000; printf READY; \
             while IFS= read -r line; do \
               if [ \"$line\" = flood ]; then \
                 stop=; trap 'stop=1' INT; \
                 while [ -z \"$stop\" ]; do seq 1 100000; done; \
                 trap - INT; printf STOPPED; \
               fi; \
               printf 'RESPONSE:%s\\r\\n' \"$line\"; \
             done",
        );
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream = tcp.local_addr().unwrap();
        let mut network_app = app.clone();
        network_app.trusted = false;
        let server = tokio::spawn(crate::transport::serve(
            tcp,
            crate::network_router(network_app),
            app.shutdown.subscribe(),
            Some,
        ));
        let address = impaired(upstream, delay, rate).await;
        let client = Client::new(
            Endpoint::Remote {
                url: format!("http://{address}"),
                token: "secret".into(),
            },
            "terminal-perf",
        );
        let id = "8".repeat(32);
        let c = client.clone();
        let mut request = create(&id);
        request.size.cols = 180;
        request.size.rows = 50;
        tokio::task::spawn_blocking(move || c.create_terminal(&request, wire::Appearance::Dark))
            .await
            .unwrap()
            .unwrap();
        // a reattachment to a terminal with full scrollback.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let start = std::time::Instant::now();
        let connection = client.attach_terminal(&id, wire::Appearance::Dark).unwrap();
        let (mut first, mut history, mut bytes) = (None, 0, 0);
        let complete = tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                let frame = connection.frames.recv().await.unwrap().unwrap();
                bytes += frame.encode().unwrap().len();
                if let wire::Frame::State(state) = frame {
                    first.get_or_insert_with(|| start.elapsed());
                    history += state.history_add.len();
                    if history >= 4000 {
                        return start.elapsed();
                    }
                }
            }
        })
        .await
        .unwrap();
        println!(
            "terminal-link {name}: attach first-state={}ms complete={}ms bytes={bytes} history-rows={history}",
            first.unwrap().as_millis(),
            complete.as_millis()
        );
        let mut times = Vec::new();
        for index in 0..40 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let start = std::time::Instant::now();
            connection
                .input
                .send(Input::Text(format!("echo-{index:03}\n")))
                .unwrap();
            until_text(&connection, &format!("RESPONSE:echo-{index:03}")).await;
            times.push(start.elapsed().as_micros());
        }
        times.sort_unstable();
        println!(
            "terminal-link {name}: echo p50={}us p95={}us max={}us",
            times[20], times[38], times[39]
        );
        connection
            .input
            .send(Input::Text("flood\n".into()))
            .unwrap();
        let flood = std::time::Instant::now();
        let (mut states, mut bytes) = (0usize, 0usize);
        while flood.elapsed() < Duration::from_secs(4) {
            let frame = connection.frames.recv().await.unwrap().unwrap();
            bytes += frame.encode().unwrap().len();
            states += usize::from(matches!(frame, wire::Frame::State(_)));
        }
        let start = std::time::Instant::now();
        connection.input.send(Input::Text("\x03".into())).unwrap();
        tokio::time::timeout(Duration::from_secs(60), until_text(&connection, "STOPPED"))
            .await
            .unwrap();
        println!(
            "terminal-link {name}: flood states={states} ({:.0}/s) bytes={bytes}; interrupt-to-screen={}ms",
            states as f64 / 4.0,
            start.elapsed().as_millis()
        );
        drop(connection);
        stop(app, [server]).await;
    }
}
