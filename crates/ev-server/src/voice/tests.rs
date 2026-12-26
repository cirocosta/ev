use super::*;
use std::{
    io::{Read, Write},
    net::TcpListener,
    time::Instant,
};
fn response(body: &str) -> Vec<u8> {
    format!("HTTP/1.1 200 OK\r\nX-Ev-Lineage: fixture-life\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).into_bytes()
}
fn request(stream: &mut std::net::TcpStream) -> String {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut bytes = Vec::new();
    while !bytes.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        stream.read_exact(&mut byte).unwrap();
        bytes.push(byte[0]);
    }
    String::from_utf8(bytes).unwrap()
}
#[test]
fn remote_voice_reconnects_preserving_cursor_and_delivers_final_once() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = ev_client::Client::new(
        ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "voice-observer",
    );
    let (requests, paths) = mpsc::channel();
    let server = std::thread::spawn(move || {
        for body in [
            "{\"seq\":1,\"type\":\"session\"}\n{\"type\":\"live\"}\n{\"seq\":2,\"type\":\"input\"}\n{\"seq\":3,\"type\":",
            "{\"seq\":2,\"type\":\"input\"}\n{\"seq\":3,\"type\":\"message\"}\n{\"seq\":4,\"type\":\"close\"}\n",
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            requests.send(request(&mut stream)).unwrap();
            stream.write_all(&response(body)).unwrap();
        }
    });
    let events = remote_events(client, "session", &CancellationToken::new()).unwrap();
    assert_eq!(events.replay.len(), 1);
    let mut sequences = Vec::new();
    while let Ok(event) = events.receiver.recv_timeout(Duration::from_secs(2)) {
        if let Some(seq) = event["seq"].as_u64() {
            sequences.push(seq);
        }
    }
    assert_eq!(sequences, [2, 3, 4]);
    assert!(paths.recv().unwrap().contains("after=0"));
    assert!(paths.recv().unwrap().contains("after=2"));
    drop(events);
    server.join().unwrap();
}
#[test]
fn detaching_remote_voice_interrupts_idle_read_and_joins_watcher() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = ev_client::Client::new(
        ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "voice-observer",
    );
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        request(&mut stream);
        let body = "{\"type\":\"live\"}\n";
        stream
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nX-Ev-Lineage: fixture-life\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n",
                    body.len()
                )
                .as_bytes(),
            )
            .unwrap();
        let mut byte = [0];
        assert_eq!(stream.read(&mut byte).unwrap(), 0);
    });
    let events = remote_events(client, "session", &CancellationToken::new()).unwrap();
    let began = Instant::now();
    drop(events);
    assert!(began.elapsed() < Duration::from_millis(250));
    server.join().unwrap();
}
#[test]
fn cancellation_during_remote_startup_drops_the_pending_request() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = ev_client::Client::new(
        ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "voice-observer",
    );
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        request(&mut stream);
        trigger.cancel();
        let mut byte = [0];
        assert_eq!(stream.read(&mut byte).unwrap(), 0);
    });
    let began = Instant::now();
    assert!(remote_events(client, "session", &cancel).is_err());
    assert!(began.elapsed() < Duration::from_secs(1));
    server.join().unwrap();
}

#[test]
fn voice_auth_respects_captured_connection_logout_before_reading_credentials() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    ev_store::fs::private_dir(&home).unwrap();
    let codex_home = root.path().join("codex");
    let store = Arc::new(ev_provider::config::Store::new(
        home.clone(),
        codex_home.clone(),
        std::collections::BTreeMap::default(),
    ));
    let (mut config, revision) = store.config().unwrap();
    config.defaults.realtime.enabled = true;
    store.save_defaults(&revision, config.defaults).unwrap();
    let (connection, _) = store.resolve("realtime").unwrap();
    let (_, revision) = store.config().unwrap();
    store
        .set_auth(&revision, &connection.id, "logged-out", "")
        .unwrap();
    let auth = Auth {
        providers: store,
        codex: ev_provider::auth::CodexAuth { codex_home },
        connection,
    };
    let error = auth
        .credentials(false)
        .err()
        .expect("logged out connection must fail");
    assert!(error.to_string().contains("logged out"));
}

#[test]
fn local_voice_replays_after_subscriber_overflow_without_skipping_durable_events() {
    let root = tempfile::tempdir().unwrap();
    let mut config = ev_session::Config::new(root.path().join("sessions"));
    config.user_home = root.path().join("home");
    config.config_directory = root.path().join("config");
    let manager = ev_session::Manager::open(config).unwrap();
    let session = manager
        .create(
            &ev_session::new_id(),
            root.path().to_str().unwrap(),
            Vec::new(),
            ev_protocol::Settings {
                permissions: "ask".into(),
                ..ev_protocol::Settings::default()
            },
            None,
        )
        .unwrap();
    let events = local_events(session.clone()).unwrap();
    let mut after = events.replay.last().unwrap()["seq"].as_u64().unwrap();
    for index in 0..2100 {
        session
            .record_voice(
                "voice",
                json!({"action":"utterance","role":"user","text":format!("line {index}")}),
            )
            .unwrap();
    }
    session.close("voice").unwrap();
    loop {
        let event = events
            .receiver
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        let Some(sequence) = event["seq"].as_u64().filter(|sequence| *sequence > 0) else {
            continue;
        };
        assert_eq!(sequence, after + 1);
        after = sequence;
        if event["type"] == "close" {
            break;
        }
    }
    drop(events);
    manager.shutdown().unwrap();
}

#[tokio::test]
async fn internal_relay_resynchronizes_after_lag_and_keeps_forwarding() {
    let (input, receiver) = broadcast::channel(2);
    for index in 0..300 {
        input.send(json!({"type":"level","index":index})).unwrap();
    }
    let (output, mut frames) = broadcast::channel(16);
    let state = Arc::new(Mutex::new(VoiceState::default()));
    let relay = tokio::spawn(relay_frames(
        receiver,
        output,
        state.clone(),
        CancellationToken::new(),
        || VoiceState {
            status: "live".into(),
            ..VoiceState::default()
        },
    ));
    let recovered = frames.recv().await.unwrap();
    assert_eq!(recovered["state"]["status"], "live");
    assert_eq!(state.lock().unwrap().status, "live");
    input
        .send(json!({"type":"transcript","text":"after lag"}))
        .unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if frames.recv().await.unwrap()["text"] == "after lag" {
                break;
            }
        }
    })
    .await
    .unwrap();
    drop(input);
    relay.await.unwrap();
}

fn legacy_start(session: &str) -> Control {
    Control {
        action: "start".into(),
        machine: String::new(),
        session: session.into(),
    }
}

struct HeldDevice {
    closing: Option<tokio::sync::oneshot::Sender<()>>,
    release: mpsc::Receiver<()>,
    closed: Arc<AtomicBool>,
}

impl ev_voice::media::Port for HeldDevice {
    fn generation(&self) -> u64 {
        0
    }
    fn play(&self, _: Vec<u8>, _: u64) -> Result<(), Error> {
        Ok(())
    }
    fn interrupt(&self, _: u64) {}
    fn set_muted(&self, _: bool) {}
    fn error(&self) -> Option<String> {
        None
    }
    fn close(&mut self) -> Result<(), Error> {
        self.closing.take().unwrap().send(()).unwrap();
        self.release.recv_timeout(Duration::from_secs(5)).unwrap();
        self.closed.store(true, Ordering::Release);
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_shutdown_joins_after_dropped_replacement() {
    let (root, app) = crate::api::tests::fixture(false);
    let provider = ev_voice::test_support::Transport::with_final_events(vec![json!({
        "type":"response.output_text.done", "item_id":"late", "text":"final during close"
    })])
    .await;
    let service = Service::new(&app);
    service
        .fixture
        .set((provider.auth.clone(), provider.config.clone()))
        .ok()
        .unwrap();
    let session = ev_session::new_id();
    app.sessions
        .create(
            &session,
            root.path().to_str().unwrap(),
            Vec::new(),
            ev_protocol::Settings {
                provider: "codex".into(),
                permissions: "read-only".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    let (closing, entered) = tokio::sync::oneshot::channel();
    let (resume, release) = mpsc::channel();
    let closed = Arc::new(AtomicBool::new(false));
    let device = Mutex::new(Some(HeldDevice {
        closing: Some(closing),
        release,
        closed: closed.clone(),
    }));
    let owner = Arc::new(
        VoiceOwner::new(service.remote_config().await.unwrap()).with_media(
            ("fixture".into(), 0),
            Arc::new(move |_| {
                Ok(ev_voice::media::Opened {
                    capture: Box::pin(futures_util::stream::pending()),
                    port: Box::new(device.lock().unwrap().take().unwrap()),
                })
            }),
            Arc::new(|_| {}),
            CancellationToken::new(),
        ),
    );
    let mut frames = owner.subscribe();
    owner
        .control("client", legacy_start(&session))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while frames.recv().await.unwrap()["state"]["status"] != "live" {}
    })
    .await
    .unwrap();
    let seal = CancellationToken::new();
    let relay = tokio::spawn(relay_frames(
        frames,
        service.frames.clone(),
        service.state.clone(),
        seal.clone(),
        VoiceState::default,
    ));
    *service.current.lock().await = Some(Running {
        owner,
        relay,
        seal,
        closing: false,
    });
    let (_, mut frames) = service.subscribe();

    {
        let mut replacement = std::pin::pin!(service.control("client", legacy_start("B")));
        assert!(futures_util::poll!(&mut replacement).is_pending());
        tokio::time::timeout(Duration::from_secs(5), entered)
            .await
            .unwrap()
            .unwrap();
    }
    assert!(!closed.load(Ordering::Acquire));
    let mut shutdown = std::pin::pin!(service.close());
    let waited = futures_util::poll!(&mut shutdown).is_pending();
    resume.send(()).unwrap();
    assert!(waited, "shutdown did not wait for A to release the device");
    tokio::time::timeout(Duration::from_secs(5), shutdown)
        .await
        .unwrap();
    assert!(closed.load(Ordering::Acquire));
    assert!(
        std::iter::from_fn(|| frames.try_recv().ok())
            .any(|frame| frame["text"] == "final during close" && frame["final"] == true),
        "shutdown did not relay A's close-time final"
    );
    provider.close().await;
    app.sessions.shutdown().unwrap();
}

#[tokio::test(start_paused = true)]
async fn legacy_replacement_drains_final_frame_before_connecting() {
    legacy_replacement_drain(None).await;
}

#[tokio::test(start_paused = true)]
async fn legacy_dropped_replacement_keeps_sealed_relay_for_next_start() {
    legacy_replacement_drain(Some("canceled")).await;
}

async fn legacy_replacement_drain(dropped_replacement: Option<&str>) {
    let (_root, app) = crate::api::tests::fixture(false);
    let service = Service::new(&app);
    service
        .fixture
        .set((
            Arc::new(Credentials {
                token: String::new(),
                account_id: String::new(),
            }),
            RealtimeConfig::default(),
        ))
        .ok()
        .unwrap();
    let owner = Arc::new(VoiceOwner::new(service.remote_config().await.unwrap()));
    let (input, receiver) = broadcast::channel(8);
    let final_frame = json!({"type":"transcript", "text":"final from A", "final":true});
    let off = json!({"type":"state", "state":VoiceState::default()});
    input.send(final_frame.clone()).unwrap();
    input.send(off.clone()).unwrap();
    let (resume, release) = tokio::sync::oneshot::channel();
    let (drained, mut finished) = tokio::sync::oneshot::channel();
    let sender = service.frames.clone();
    let state = service.state.clone();
    let seal = CancellationToken::new();
    let relay_seal = seal.clone();
    let relay = tokio::spawn(async move {
        release.await.unwrap();
        relay_frames(receiver, sender, state, relay_seal, VoiceState::default).await;
        drained.send(()).unwrap();
    });
    *service.current.lock().await = Some(Running {
        owner,
        relay,
        seal: seal.clone(),
        closing: false,
    });
    let (_, mut frames) = service.subscribe();
    if let Some(session) = dropped_replacement {
        let mut replacement = std::pin::pin!(service.control("client", legacy_start(session)));
        assert!(futures_util::poll!(&mut replacement).is_pending());
        assert!(seal.is_cancelled(), "start must have sealed A's relay");
    }
    let mut replacement = std::pin::pin!(service.control("client", legacy_start("B")));
    assert!(futures_util::poll!(&mut replacement).is_pending());
    assert!(seal.is_cancelled(), "start must be waiting for A's relay");
    assert!(matches!(
        frames.try_recv(),
        Err(broadcast::error::TryRecvError::Empty)
    ));
    assert!(matches!(
        finished.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));
    resume.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        replacement.await.unwrap();
        assert_eq!(
            frames.recv().await.unwrap(),
            final_frame,
            "A's final must precede B's connecting frame"
        );
        assert_eq!(frames.recv().await.unwrap(), off);
        let connecting = frames.recv().await.unwrap();
        assert_eq!(connecting["state"]["status"], "connecting");
        assert_eq!(connecting["state"]["session"], "B");
        assert_eq!(service.state().session, "B");
        // the seal must finish the relay even while the source exists.
        finished.try_recv().unwrap();
        drop(input);
        service.close().await;
    })
    .await
    .unwrap();
    app.sessions.shutdown().unwrap();
}

#[tokio::test(start_paused = true)]
async fn legacy_stop_supersedes_replacement_during_drain() {
    legacy_stop_during_drain(false).await;
}

#[tokio::test(start_paused = true)]
async fn legacy_stop_clears_state_after_drain_timeout() {
    legacy_stop_during_drain(true).await;
}

async fn legacy_stop_during_drain(stall_relay: bool) {
    let (_root, app) = crate::api::tests::fixture(false);
    let service = Service::new(&app);
    service
        .fixture
        .set((
            Arc::new(Credentials {
                token: String::new(),
                account_id: String::new(),
            }),
            RealtimeConfig::default(),
        ))
        .ok()
        .unwrap();
    let owner = Arc::new(VoiceOwner::new(service.remote_config().await.unwrap()));
    let (resume, release) = tokio::sync::oneshot::channel();
    let seal = CancellationToken::new();
    let receiver = owner.subscribe();
    let sender = service.frames.clone();
    let state = service.state.clone();
    let relay_seal = seal.clone();
    let relay = tokio::spawn(async move {
        release.await.unwrap();
        relay_frames(receiver, sender, state, relay_seal, VoiceState::default).await;
    });
    *service.current.lock().await = Some(Running {
        owner,
        relay,
        seal: seal.clone(),
        closing: false,
    });
    service.transition(&VoiceState {
        status: "live".into(),
        session: "A".into(),
        ..VoiceState::default()
    });
    let (_, mut frames) = service.subscribe();
    let mut start = std::pin::pin!(service.control("client", legacy_start("B")));
    assert!(futures_util::poll!(&mut start).is_pending());
    assert!(seal.is_cancelled(), "start must be waiting for A's relay");

    let stop = Control {
        action: "stop".into(),
        ..legacy_start("B")
    };
    let mut stop = std::pin::pin!(service.control("client", stop));
    assert!(futures_util::poll!(&mut stop).is_pending());
    if !stall_relay {
        resume.send(()).unwrap();
    }

    tokio::time::timeout(Duration::from_secs(5), async {
        let result = start.await;
        assert_eq!(stop.await.unwrap().status, "off");
        assert_eq!(service.state().status, "off");
        assert!(service.current.lock().await.is_none(), "B was installed");
        assert_eq!(
            frames.try_recv().unwrap(),
            json!({"type":"state", "state":VoiceState::default()})
        );
        assert!(matches!(
            frames.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        assert_eq!(result.unwrap_err().status, axum::http::StatusCode::CONFLICT);
    })
    .await
    .unwrap();
    app.sessions.shutdown().unwrap();
}

#[test]
fn remote_utterance_keeps_only_the_commands_fields() {
    // the voice owner names each utterance; the command refuses fields it
    // does not define, so a remote session would record no utterance.
    let event =
        serde_json::json!({"action":"utterance","role":"user","text":"hi","utterance_id":"u-1"});
    let command = remote_voice(event).unwrap();
    assert_eq!(
        serde_json::to_value(command).unwrap(),
        serde_json::json!({"action":"utterance","role":"user","text":"hi"})
    );
}
