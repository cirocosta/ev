use super::*;
use std::{
    io::{Read, Write},
    net::TcpListener,
    time::Instant,
};
fn response(body: &str) -> Vec<u8> {
    format!("HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).into_bytes()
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
                    "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n",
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
    let relay = tokio::spawn(relay_frames(receiver, output, state.clone(), || {
        VoiceState {
            status: "live".into(),
            ..VoiceState::default()
        }
    }));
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
