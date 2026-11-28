use super::*;
use crate::App;
use ev_voice::test_support::Transport;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{MaybeTlsStream, tungstenite::client::IntoClientRequest as _};
use tower::ServiceExt as _;

const CLIENT: &str = "native-fixture";
const ATTEMPT: &str = "e126eaf0-9ae5-4eb2-8a30-0448defacccc";
type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn call(app: &App, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
    call_as(app, method, path, body, CLIENT, ATTEMPT).await
}

async fn call_as(
    app: &App,
    method: &str,
    path: &str,
    body: Value,
    client: &str,
    attempt: &str,
) -> (StatusCode, Value) {
    let response = crate::network_router(app.clone())
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header("X-Ev-Client", client)
                .header("X-Ev-Voice-Attempt", attempt)
                .header("Authorization", "Bearer secret")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

struct Endpoint {
    app: App,
    address: std::net::SocketAddr,
    session: String,
    root: tempfile::TempDir,
}
impl Endpoint {
    async fn new() -> Self {
        let (root, app) = crate::api::tests::fixture(false);
        // The delegated coding turn must not use the host's login.
        let (_, revision) = app.providers.config().unwrap();
        app.providers
            .set_auth(&revision, "codex", "logged-out", "")
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(crate::transport::serve(
            listener,
            crate::network_router(app.clone()),
            app.shutdown.subscribe(),
            Some,
        ));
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
        Self {
            app,
            address,
            session,
            root,
        }
    }
    fn base(&self) -> String {
        format!("/v1/sessions/{}/voice/rooms", self.session)
    }
    async fn start(&self) -> (String, u64) {
        let body = json!({"attempt":ATTEMPT,"version":VERSION,"format":FORMAT});
        let (status, room) = call(&self.app, "POST", &self.base(), body.clone()).await;
        assert_eq!(status, StatusCode::OK, "{room}");
        assert_eq!(room["state"], "connecting");
        let (_, retry) = call(&self.app, "POST", &self.base(), body).await;
        assert_eq!(room["room"], retry["room"]);
        (
            format!("{}/{}", self.base(), room["room"].as_str().unwrap()),
            room["generation"].as_u64().unwrap(),
        )
    }
    async fn socket(&self, room: &str, generation: u64) -> Socket {
        let mut request = format!("ws://{}{room}/media?generation={generation}", self.address)
            .into_client_request()
            .unwrap();
        let headers = request.headers_mut();
        headers.insert("X-Ev-Client", CLIENT.parse().unwrap());
        headers.insert("X-Ev-Voice-Attempt", ATTEMPT.parse().unwrap());
        headers.insert("Authorization", "Bearer secret".parse().unwrap());
        tokio_tungstenite::connect_async(request).await.unwrap().0
    }
    async fn until(&self, room: &str, predicate: impl Fn(&Value) -> bool) -> Value {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let (status, state) = call(&self.app, "GET", room, Value::Null).await;
                assert_eq!(status, StatusCode::OK);
                if predicate(&state) {
                    return state;
                }
                assert_ne!(state["state"], "error", "{state}");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap()
    }
    fn events(&self) -> Vec<Value> {
        self.app
            .sessions
            .get(&self.session)
            .unwrap()
            .subscribe(0)
            .unwrap()
            .take_replay()
            .unwrap()
    }
    async fn close(self) {
        self.app.shutdown.send_replace(true);
        if let Some(voice) = self.app.voice.get() {
            voice.close().await;
        }
        self.app.sessions.shutdown().unwrap();
    }
}

#[tokio::test]
async fn availability_reads_effective_realtime_without_admitting_a_room() {
    let endpoint = Endpoint::new().await;
    let base = endpoint.base();
    let providers = &endpoint.app.providers;
    let (mut config, revision) = providers.config().unwrap();
    config.defaults.realtime.enabled = false;
    providers.save(&revision, config.clone()).unwrap();
    let (status, body) = call(&endpoint.app, "GET", &base, Value::Null).await;
    assert_eq!((status, body), (StatusCode::OK, json!("disabled")));
    let (_, revision) = providers.config().unwrap();
    config.defaults.realtime.enabled = true;
    providers.save(&revision, config).unwrap();
    let (status, _) = call(&endpoint.app, "GET", &base, Value::Null).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "the owner is logged out");
    let (_, revision) = providers.config().unwrap();
    providers.set_auth(&revision, "codex", "auto", "").unwrap();
    let (status, body) = call(&endpoint.app, "GET", &base, Value::Null).await;
    assert_eq!((status, body), (StatusCode::OK, json!("ready")));
    assert!(
        endpoint.app.voice.get().is_none(),
        "preflight started the voice service"
    );
    let (room, generation) = endpoint.start().await;
    let (mut config, revision) = providers.config().unwrap();
    config.defaults.realtime.enabled = false;
    providers.save(&revision, config).unwrap();
    let _media = endpoint.socket(&room, generation).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let (_, body) = call(&endpoint.app, "GET", &room, Value::Null).await;
            if body["state"] == "error" {
                assert_eq!(body["error"], "realtime provider role is disabled");
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    endpoint.close().await;
}

#[tokio::test]
async fn release_by_attempt_ends_an_unattached_room() {
    let endpoint = Endpoint::new().await;
    let (room, _) = endpoint.start().await;
    let base = endpoint.base();
    let (status, _) = call(&endpoint.app, "DELETE", &base, Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, state) = call(&endpoint.app, "GET", &room, Value::Null).await;
    assert_eq!(state["state"], "ended");
    let (status, _) = call(
        &endpoint.app,
        "POST",
        &base,
        json!({
            "attempt":"e126eaf0-9ae5-4eb2-8a30-0448defacccd", "version":VERSION, "format":FORMAT
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    endpoint.close().await;
}

#[tokio::test]
async fn release_by_attempt_of_unknown_attempt_admits_nothing() {
    let endpoint = Endpoint::new().await;
    let base = endpoint.base();
    for _ in 0..2 {
        let (status, _) = call(&endpoint.app, "DELETE", &base, Value::Null).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    let service = crate::voice::service(&endpoint.app);
    assert_eq!(
        service.next_room.load(std::sync::atomic::Ordering::Relaxed),
        0
    );
    assert!(!service.rooms.busy(&endpoint.session));
    endpoint.close().await;
}

#[tokio::test]
async fn release_by_attempt_rejects_wrong_scope_and_missing_credentials() {
    let endpoint = Endpoint::new().await;
    endpoint.start().await;
    let base = endpoint.base();
    let other_session = ev_session::new_id();
    endpoint
        .app
        .sessions
        .create(
            &other_session,
            endpoint.root.path().to_str().unwrap(),
            Vec::new(),
            ev_protocol::Settings {
                permissions: "read-only".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    let other_session = format!("/v1/sessions/{other_session}/voice/rooms");
    let missing_session = format!("/v1/sessions/{}/voice/rooms", ev_session::new_id());
    for (path, client, attempt) in [
        (&base, "other-client", ATTEMPT),
        (&base, CLIENT, ""),
        (&other_session, CLIENT, ATTEMPT),
        (
            &missing_session,
            CLIENT,
            "e126eaf0-9ae5-4eb2-8a30-0448defacccd",
        ),
    ] {
        let (status, _) =
            call_as(&endpoint.app, "DELETE", path, Value::Null, client, attempt).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    for (header, value, expected) in [
        ("X-Ev-Client", CLIENT, StatusCode::UNAUTHORIZED),
        ("Authorization", "Bearer secret", StatusCode::BAD_REQUEST),
    ] {
        let response = crate::network_router(endpoint.app.clone())
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(&base)
                    .header(header, value)
                    .header("X-Ev-Voice-Attempt", ATTEMPT)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }
    assert!(!lease(&endpoint).stop.is_cancelled());
    endpoint.close().await;
}

#[tokio::test(start_paused = true)]
async fn release_by_attempt_prevents_racing_admission() {
    let endpoint = Endpoint::new().await;
    let service = crate::voice::service(&endpoint.app);
    // Stall POST before admission so DELETE wins even though POST starts first.
    let legacy = service.current.lock().await;
    let base = endpoint.base();
    let app = endpoint.app.clone();
    let post = call(
        &app,
        "POST",
        &base,
        json!({
            "attempt":ATTEMPT, "version":VERSION, "format":FORMAT
        }),
    );
    tokio::pin!(post);
    assert!(futures_util::poll!(&mut post).is_pending());
    let (status, _) = tokio::time::timeout(
        Duration::from_secs(2),
        call(&endpoint.app, "DELETE", &base, Value::Null),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::NO_CONTENT);
    // The POST is still fresh enough to admit without the cancellation fence.
    drop(legacy);
    assert_eq!(post.await.0, StatusCode::CONFLICT);
    assert!(!service.rooms.busy(&endpoint.session));
    endpoint.close().await;
}

#[tokio::test(start_paused = true)]
async fn release_by_attempt_retries_after_full_history_timeout() {
    let endpoint = Endpoint::new().await;
    let base = endpoint.base();
    for index in 0..RECEIPTS {
        let attempt = format!("e126eaf0-9ae5-4eb2-8a30-{index:012x}");
        assert_eq!(
            call_as(
                &endpoint.app,
                "DELETE",
                &base,
                Value::Null,
                CLIENT,
                &attempt
            )
            .await
            .0,
            StatusCode::NO_CONTENT
        );
    }
    // Filling cancellation history must not consume admission capacity.
    let fresh = "e126eaf0-9ae5-4eb2-8a30-0448defacccd";
    let (status, room) = call(
        &endpoint.app,
        "POST",
        &base,
        json!({"attempt":fresh,"version":VERSION,"format":FORMAT}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let room = format!(
        "{base}/{}?generation={}",
        room["room"].as_str().unwrap(),
        room["generation"]
    );
    assert_eq!(
        call_as(&endpoint.app, "DELETE", &room, Value::Null, CLIENT, fresh)
            .await
            .0,
        StatusCode::NO_CONTENT
    );

    // A caller that times out has no 204 and must not start a replacement.
    assert!(
        tokio::time::timeout(JOIN, call(&endpoint.app, "DELETE", &base, Value::Null))
            .await
            .is_err()
    );
    // The retry itself waits for space and wakes when the oldest receipts expire.
    assert_eq!(
        call(&endpoint.app, "DELETE", &base, Value::Null).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        call(
            &endpoint.app,
            "POST",
            &base,
            json!({"attempt":ATTEMPT,"version":VERSION,"format":FORMAT})
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    endpoint.close().await;
}

#[tokio::test(start_paused = true)]
async fn release_by_attempt_prunes_receipt_but_stale_post_cannot_admit() {
    let endpoint = Endpoint::new().await;
    let base = endpoint.base();
    let service = crate::voice::service(&endpoint.app);
    assert_eq!(
        call(&endpoint.app, "DELETE", &base, Value::Null).await.0,
        StatusCode::NO_CONTENT
    );

    // Start a POST just before the fence cutoff, and hold it until its receipt is pruned.
    let tick = Duration::from_millis(1);
    tokio::time::advance(JOIN.checked_sub(tick).unwrap()).await;
    let legacy = service.current.lock().await;
    let app = endpoint.app.clone();
    let post = call(
        &app,
        "POST",
        &base,
        json!({"attempt":ATTEMPT,"version":VERSION,"format":FORMAT}),
    );
    tokio::pin!(post);
    assert!(futures_util::poll!(&mut post).is_pending());
    let other = "e126eaf0-9ae5-4eb2-8a30-0448defacccd";
    tokio::time::advance(JOIN).await;
    assert_eq!(
        call_as(&endpoint.app, "DELETE", &base, Value::Null, CLIENT, other)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert!(
        service
            .rooms
            .admissions
            .lock()
            .unwrap()
            .cancelled
            .iter()
            .any(|entry| entry.attempt == ATTEMPT)
    );
    tokio::time::advance(tick).await;
    assert_eq!(
        call_as(&endpoint.app, "DELETE", &base, Value::Null, CLIENT, other)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert!(
        !service
            .rooms
            .admissions
            .lock()
            .unwrap()
            .cancelled
            .iter()
            .any(|entry| entry.attempt == ATTEMPT)
    );
    drop(legacy);
    assert_eq!(post.await.0, StatusCode::CONFLICT);
    assert!(!service.rooms.busy(&endpoint.session));
    endpoint.close().await;
}

async fn joined(provider: &Transport) -> (Endpoint, String, u64, Socket) {
    let endpoint = Endpoint::new().await;
    crate::voice::service(&endpoint.app)
        .fixture
        .set((provider.auth.clone(), provider.config.clone()))
        .ok()
        .unwrap();
    let (room, generation) = endpoint.start().await;
    let socket = endpoint.socket(&room, generation).await;
    endpoint.until(&room, |s| s["state"] == "ready").await;
    (endpoint, room, generation, socket)
}

async fn receive(socket: &mut Socket) -> Vec<u8> {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match socket.next().await.unwrap().unwrap() {
                Message::Binary(bytes) => return bytes.to_vec(),
                Message::Ping(_) => socket.flush().await.unwrap(),
                other => panic!("unexpected frame {other:?}"),
            }
        }
    })
    .await
    .unwrap()
}

fn encoder() -> opus::Encoder {
    opus::Encoder::new(24000, opus::Channels::Mono, opus::Application::Voip).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines)] // one room spans two servers, duplex audio, the journal and End.
async fn selected_server_bridges_duplex_and_ends_with_a_stalled_writer() {
    let default = Endpoint::new().await;
    let selected = Endpoint::new().await;
    let untouched = Transport::start().await;
    let mut provider = Transport::start().await;
    for (endpoint, fixture) in [(&default, &untouched), (&selected, &provider)] {
        crate::voice::service(&endpoint.app)
            .fixture
            .set((fixture.auth.clone(), fixture.config.clone()))
            .ok()
            .unwrap();
    }
    // The UI has a default server, but the open session owns the route.
    let (room, generation) = selected.start().await;
    let mut socket = selected.socket(&room, generation).await;
    selected.until(&room, |s| s["state"] == "ready").await;
    let samples: [i16; 480] = std::array::from_fn(|i| if i % 40 < 20 { 6000 } else { -6000 });
    let input: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    socket
        .send(Message::Binary(
            Packet {
                sequence: 1,
                epoch: 0,
                pcm: input.as_slice().try_into().unwrap(),
            }
            .encode()
            .into(),
        ))
        .await
        .unwrap();
    let upstream = tokio::time::timeout(Duration::from_secs(2), provider.captured.recv())
        .await
        .unwrap()
        .unwrap();
    let mut reference = encoder();
    reference.set_inband_fec(true).unwrap();
    reference.set_packet_loss_perc(5).unwrap();
    assert_eq!(upstream, reference.encode_vec(&samples, 4000).unwrap());

    let mut encoder = encoder();
    let first_reply = encoder.encode_vec(&samples, 4000).unwrap();
    provider.play(&first_reply).await;
    for _ in 0..2 {
        provider
            .play(&encoder.encode_vec(&samples, 4000).unwrap())
            .await;
    }
    let held = receive(&mut socket).await;
    let packet = Packet::decode(&held).unwrap();
    assert_eq!(packet.epoch, 1);
    let mut expected = [0i16; 480];
    let mut decoder = opus::Decoder::new(24000, opus::Channels::Mono).unwrap();
    assert_eq!(
        decoder.decode(&first_reply, &mut expected, false).unwrap(),
        480
    );
    assert!(
        packet
            .pcm
            .as_chunks::<2>()
            .0
            .iter()
            .zip(expected)
            .all(|(wire, sample)| *wire == sample.to_le_bytes())
    );
    provider
        .events
        .send(json!({"type":"input_audio_buffer.speech_started"}))
        .await
        .unwrap();
    let epoch = selected.until(&room, |s| s["epoch"] == 2).await;
    assert_eq!(epoch["epoch"], 2);
    for _ in 0..3 {
        provider
            .play(&encoder.encode_vec(&samples, 4000).unwrap())
            .await;
    }
    loop {
        if Packet::decode(&receive(&mut socket).await).unwrap().epoch == 2 {
            break;
        }
    }

    // Arm the stall at the socket writer, not the provider or control path.
    let lease = lease(&selected);
    let stalled = Arc::new(tokio::sync::Notify::new());
    *lease.media.stalled_writer.lock().unwrap() = Some(stalled.clone());
    for _ in 0..3 {
        provider
            .play(&encoder.encode_vec(&samples, 4000).unwrap())
            .await;
    }
    tokio::time::timeout(Duration::from_secs(2), stalled.notified())
        .await
        .unwrap();
    let final_ = json!({"type":"conversation.item.input_audio_transcription.completed","item_id":"u","transcript":"Synthetic words"});
    let reply = json!({"type":"response.output_audio_transcript.done","item_id":"a","transcript":"Synthetic reply"});
    for event in [
        final_.clone(),
        final_,
        json!({"type":"delegation.created","delegation":{"id":"d","target":"client","input":"Describe the fixture"}}),
        reply,
    ] {
        provider.events.send(event).await.unwrap();
    }
    let state = selected
        .until(&room, |s| s["transcripts"].as_array().unwrap().len() == 2)
        .await;
    assert_eq!(state["transcripts"][0]["role"], "user");
    assert_eq!(state["transcripts"][1]["role"], "assistant");
    tokio::time::timeout(Duration::from_millis(150), async {
        while !selected
            .events()
            .iter()
            .any(|event| event["type"] == "input" && event["input"]["voice"]["request"] == "d")
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("delegation not committed while the writer was stalled");
    // Switching the fixture's UI context cuts local capture before accepting
    // any already-dispatched packet. A held packet is still tagged with B.
    let mut capture_target = Some(selected.address);
    assert_eq!(capture_target.take(), Some(selected.address));
    let displayed = default.address;
    assert_ne!((selected.address, packet.epoch), (displayed, packet.epoch));
    assert!(capture_target.is_none());
    let (status, _) = call(
        &selected.app,
        "DELETE",
        &format!("{room}?generation={generation}"),
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    tokio::time::timeout(Duration::from_secs(2), provider.closed.notified())
        .await
        .unwrap();
    selected.until(&room, |s| s["state"] == "ended").await;
    assert_eq!(
        provider
            .negotiations
            .load(std::sync::atomic::Ordering::Relaxed),
        1
    );
    assert_eq!(
        untouched
            .negotiations
            .load(std::sync::atomic::Ordering::Relaxed),
        0
    );
    assert!(
        !default
            .events()
            .iter()
            .any(|e| e["type"] == "voice" || e["type"] == "input")
    );
    assert_eq!(
        selected
            .events()
            .iter()
            .filter(|e| e["type"] == "voice" && e["voice"]["action"] == "utterance")
            .count(),
        2
    );
    selected.close().await;
    default.close().await;
    provider.close().await;
    untouched.close().await;
}

#[tokio::test]
async fn silent_provider_packets_do_not_own_the_floor() {
    let provider = Transport::start().await;
    let (endpoint, room, _, mut socket) = joined(&provider).await;
    let port = RemotePort(lease(&endpoint).media.clone());
    port.play(vec![0; 960], 0).unwrap();
    receive(&mut socket).await;
    assert_eq!(
        call(&endpoint.app, "GET", &room, Value::Null).await.1["state"],
        "ready"
    );

    port.play(vec![0x20; 960], 0).unwrap();
    receive(&mut socket).await;
    endpoint.until(&room, |s| s["state"] == "speaking").await;
    for _ in 0..16 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        port.play(vec![0; 960], 0).unwrap();
        receive(&mut socket).await;
    }
    assert_eq!(
        call(&endpoint.app, "GET", &room, Value::Null).await.1["state"],
        "ready"
    );
    endpoint.close().await;
    provider.close().await;
}

#[tokio::test]
async fn status_revision_omits_an_unchanged_transcript_window() {
    let endpoint = Endpoint::new().await;
    let (room, _) = endpoint.start().await;
    let lease = lease(&endpoint);
    for id in 0..64 {
        lease.transcript(json!({"id":id.to_string(),"role":"user","text":"fixture","final":true}));
    }
    let (status, full) = call(&endpoint.app, "GET", &room, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(full["transcripts"].as_array().unwrap().len(), 64);
    let revision = full["revision"].as_u64().expect("missing status revision");
    let since = format!("{room}?since={revision}");
    let (status, unchanged) = call(&endpoint.app, "GET", &since, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(unchanged, json!({"unchanged":true}));
    eprintln!(
        "room status JSON: {} bytes full, {} bytes unchanged",
        full.to_string().len(),
        unchanged.to_string().len()
    );
    assert_eq!(call(&endpoint.app, "GET", &room, Value::Null).await.1, full);
    let (status, malformed) = call(
        &endpoint.app,
        "GET",
        &format!("{room}?since=not-a-revision"),
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(malformed, full);
    assert_eq!(
        call_as(&endpoint.app, "GET", &since, Value::Null, "other", ATTEMPT)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    endpoint.close().await;
}

async fn changed_since(endpoint: &Endpoint, room: &str, prior: &Value) -> Value {
    let revision = prior["revision"].as_u64().expect("missing status revision");
    let (status, next) = call(
        &endpoint.app,
        "GET",
        &format!("{room}?since={revision}"),
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        next["revision"].as_u64().is_some_and(|r| r > revision),
        "{next}"
    );
    assert!(next["transcripts"].is_array(), "{next}");
    next
}

#[tokio::test]
async fn status_revision_tracks_controls_floor_transcripts_and_end() {
    let provider = Transport::start().await;
    let (endpoint, room, generation, _socket) = joined(&provider).await;
    let lease = lease(&endpoint);
    let mut prior = call(&endpoint.app, "GET", &room, Value::Null).await.1;
    for (action, field, expected) in [
        ("mute", "muted", json!(true)),
        ("unmute", "capture_epoch", json!(2)),
        ("interrupt", "epoch", json!(2)),
    ] {
        let (status, reply) = call(
            &endpoint.app,
            "POST",
            &format!("{room}/control"),
            json!({"generation":generation,"action":action}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        prior = changed_since(&endpoint, &room, &prior).await;
        assert_eq!(prior[field], expected);
        assert_eq!(prior, reply);
    }
    for (activity, state) in [(Some(Instant::now()), "listening"), (None, "ready")] {
        lease.media.state.lock().unwrap().captured = activity;
        prior = changed_since(&endpoint, &room, &prior).await;
        assert_eq!(prior["state"], state);
    }
    lease.media.state.lock().unwrap().played = Some(Instant::now());
    prior = changed_since(&endpoint, &room, &prior).await;
    assert_eq!(prior["state"], "speaking");
    // Expire the floor timestamp without a new media event.
    lease.media.state.lock().unwrap().played = Instant::now().checked_sub(Duration::from_secs(1));
    prior = changed_since(&endpoint, &room, &prior).await;
    assert_eq!(prior["state"], "ready");

    for final_ in [false, true] {
        lease.transcript(json!({"id":"t1","text":"caption","final":final_}));
        prior = changed_since(&endpoint, &room, &prior).await;
        assert_eq!(prior["transcripts"][0]["final"], final_);
    }
    let (status, _) = call(
        &endpoint.app,
        "DELETE",
        &format!("{room}?generation={generation}"),
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        changed_since(&endpoint, &room, &prior).await["state"],
        "ended"
    );
    endpoint.close().await;
    provider.close().await;
}

#[tokio::test]
async fn transcript_updates_keep_first_seen_order() {
    let provider = Transport::start().await;
    let (endpoint, room, _, _socket) = joined(&provider).await;
    for event in [
        json!({"type":"conversation.input_transcript.delta","item_id":"u","delta":"question"}),
        json!({"type":"conversation.output_transcript.delta","item_id":"a","delta":"answer"}),
        json!({"type":"conversation.item.input_audio_transcription.completed","item_id":"u","transcript":"question?"}),
    ] {
        provider.events.send(event).await.unwrap();
    }
    let state = endpoint
        .until(&room, |s| {
            s["transcripts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["final"] == true)
        })
        .await;
    assert_eq!(
        state["transcripts"],
        json!([
            {"type":"transcript","id":"t1","role":"user","text":"question?","final":true},
            {"type":"transcript","id":"t2","role":"assistant","text":"answer","final":false}
        ])
    );
    endpoint.close().await;
    provider.close().await;
}

#[tokio::test]
async fn room_identity_matches_status_and_replays_after_reopen() {
    use crate::stream::tests::{replay, unload};

    let provider = Transport::start().await;
    let (endpoint, room, generation, _socket) = joined(&provider).await;
    provider
        .events
        .send(json!({"type":"output_transcript.added","item":{"id":"a","text":"Oka"}}))
        .await
        .unwrap();
    let partial = endpoint
        .until(&room, |s| s["transcripts"][0]["text"] == "Oka")
        .await;
    assert_eq!(partial["transcripts"][0]["final"], false);
    assert_eq!(partial["transcripts"][0]["id"], "t1");
    assert!(
        !endpoint
            .events()
            .iter()
            .any(|e| e["voice"]["action"] == "utterance")
    );
    provider.events.send(json!({"type":"turn.done","turn":{"id":"turn-a","role":"assistant","transcript":"Okay"}})).await.unwrap();
    let final_ = endpoint
        .until(&room, |s| s["transcripts"][0]["final"] == true)
        .await;
    assert_eq!(
        final_["transcripts"][0]["id"],
        partial["transcripts"][0]["id"]
    );
    assert_eq!(
        call(
            &endpoint.app,
            "DELETE",
            &format!("{room}?generation={generation}"),
            Value::Null
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );

    let expected = ["start", "utterance", "end"];
    let check = |bytes: &[u8]| {
        let voice: Vec<ev_protocol::Voice> = bytes
            .split_inclusive(|&b| b == b'\n')
            .map(|line| serde_json::from_slice::<Value>(line).unwrap())
            .filter(|event| event["type"] == "voice")
            .map(|event| serde_json::from_value(event["voice"].clone()).unwrap())
            .collect();
        assert_eq!(
            voice.iter().map(|e| e.action.as_str()).collect::<Vec<_>>(),
            expected
        );
        for event in &voice {
            assert_eq!(event.room.as_deref(), final_["room"].as_str());
            assert_eq!(event.generation, Some(generation));
            assert_eq!(event.by, CLIENT);
        }
        assert_eq!(
            voice[1].utterance_id.as_deref(),
            final_["transcripts"][0]["id"].as_str()
        );
        assert_eq!(voice[1].text, "Okay");
    };
    for query in ["", "?view=compact"] {
        check(&replay(&endpoint.app, &endpoint.session, query).await);
    }
    unload(&endpoint.app);
    for query in ["", "?view=compact"] {
        check(&replay(&endpoint.app, &endpoint.session, query).await);
    }
    let reopened = endpoint.app.sessions.get(&endpoint.session).unwrap();
    check(&replay(&endpoint.app, &endpoint.session, "").await);
    drop(reopened);
    endpoint.close().await;
    provider.close().await;
}

#[tokio::test]
async fn delete_acknowledges_only_after_the_session_lease_is_free() {
    let provider = Transport::start().await;
    let (endpoint, room, generation, _socket) = joined(&provider).await;
    let end = format!("{room}?generation={generation}");
    assert_eq!(
        call(&endpoint.app, "DELETE", &end, Value::Null).await.0,
        StatusCode::NO_CONTENT
    );
    let (status, next) = call(
        &endpoint.app,
        "POST",
        &endpoint.base(),
        json!({
            "attempt":"aeb5feec-9370-4b06-8c90-fae6d9838340","version":VERSION,"format":FORMAT
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{next}");
    assert!(next["generation"].as_u64().unwrap() > generation);
    assert_eq!(
        call(&endpoint.app, "GET", &room, Value::Null).await.1["state"],
        "ended"
    );
    assert_eq!(endpoint.events().last().unwrap()["voice"]["action"], "end");
    endpoint.close().await;
    provider.close().await;
}

#[tokio::test]
async fn media_fault_sends_close_and_keeps_the_reason_in_status() {
    let provider = Transport::start().await;
    let (endpoint, room, _, mut socket) = joined(&provider).await;
    socket
        .send(Message::Binary(vec![0; 3].into()))
        .await
        .unwrap();
    let frame = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Ping(_))) => {
                    let _ = socket.flush().await;
                }
                other => break other,
            }
        }
    })
    .await
    .unwrap();
    let Some(Ok(Message::Close(Some(frame)))) = frame else {
        panic!("expected a WebSocket Close, got {frame:?}");
    };
    assert_eq!(frame.code, CloseCode::Protocol);
    assert_eq!(frame.reason.as_str(), "invalid voice capture packet");
    let status = endpoint.until(&room, |s| s["state"] == "error").await;
    assert_eq!(status["error"], frame.reason.as_str());
    assert!(
        status["cause"].is_null(),
        "a protocol error is no media loss"
    );
    endpoint.close().await;
    provider.close().await;
}

/// A route that goes dark without EOF: the socket stays open but answers
/// no ping. The heartbeat ends the room, and its snapshot names the cause
/// a client can rejoin from, as for an EOF.
#[tokio::test]
async fn media_heartbeat_loss_is_named_media_lost() {
    let provider = Transport::start().await;
    let (endpoint, room, _, socket) = joined(&provider).await;
    // held, never read: no pong goes back. the heartbeat allows six
    // seconds, past the five `until` waits.
    let status = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let (_, state) = call(&endpoint.app, "GET", &room, Value::Null).await;
            if state["state"] == "error" {
                return state;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the heartbeat did not end the room");
    assert_eq!(status["error"], "voice media heartbeat timed out");
    assert_eq!(status["cause"], "media_lost");
    drop(socket);
    endpoint.close().await;
    provider.close().await;
}

#[tokio::test]
async fn media_eof_without_close_is_an_error() {
    let provider = Transport::start().await;
    let (endpoint, room, _, socket) = joined(&provider).await;
    let (status, healthy) = call(&endpoint.app, "GET", &room, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    drop(socket);
    let status = endpoint.until(&room, |s| s["state"] == "error").await;
    assert_eq!(status["error"], "voice media disconnected without Close");
    // a dropped media socket is named as such, for a client to rejoin.
    assert_eq!(status["cause"], "media_lost");
    let changed = changed_since(&endpoint, &room, &healthy).await;
    assert_eq!(changed, status);
    let (status, unchanged) = call(
        &endpoint.app,
        "GET",
        &format!("{room}?since={}", changed["revision"]),
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(unchanged, json!({"unchanged":true}));
    endpoint.close().await;
    provider.close().await;
}

async fn send_capture_burst(socket: &mut Socket, next: &mut u64, count: usize) {
    use tokio::io::AsyncWriteExt as _;
    use tungstenite::protocol::frame::{
        Frame,
        coding::{Data, OpCode},
    };

    let mut batch = Vec::new();
    for _ in 0..count {
        let packet = Packet {
            sequence: *next,
            epoch: 0,
            pcm: &[0; 960],
        }
        .encode();
        *next += 1;
        let mut frame = Frame::message(packet, OpCode::Data(Data::Binary), true);
        frame.header_mut().mask = Some([1, 2, 3, 4]);
        frame.format(&mut batch).unwrap();
    }
    let MaybeTlsStream::Plain(stream) = socket.get_mut() else {
        unreachable!("loopback is plain TCP")
    };
    stream.write_all(&batch).await.unwrap();
}

#[tokio::test]
async fn room_stays_joined_with_repeated_100ms_capture_bursts() {
    let mut provider = Transport::start().await;
    let (endpoint, room, _, mut socket) = joined(&provider).await;
    let mut next = 1;
    for _ in 0..8 {
        let sent = tokio::time::Instant::now();
        send_capture_burst(&mut socket, &mut next, 5).await;
        tokio::time::timeout(Duration::from_secs(1), async {
            for _ in 0..5 {
                assert!(provider.captured.recv().await.is_some());
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "capture was not forwarded; snapshot: {:?}",
                lease(&endpoint).snapshot(None)
            )
        });
        tokio::time::sleep_until(sent + Duration::from_millis(100)).await;
        let (_, state) = call(&endpoint.app, "GET", &room, Value::Null).await;
        assert_eq!(state["state"], "ready", "{state}");
    }
    endpoint.close().await;
    provider.close().await;
}

#[test]
fn capture_queue_keeps_newest_and_forgets_recovered_overflow() {
    let mut queue = CaptureQueue::default();
    let now = Instant::now();
    for sequence in 1..=6 {
        queue
            .push(
                now,
                Captured {
                    generation: sequence,
                    pcm: Vec::new(),
                },
            )
            .unwrap();
    }
    assert_eq!(
        queue
            .frames
            .iter()
            .map(|(_, frame)| frame.generation)
            .collect::<Vec<_>>(),
        [2, 3, 4, 5, 6]
    );
    queue.discard_expired(now + CAPTURE_AGE);
    assert!(queue.frames.is_empty());
    // Overflows spaced far apart must not accumulate toward the teardown threshold.
    for elapsed in [500, 1000, 1500, 2000] {
        for sequence in 1..=6 {
            queue
                .push(
                    now + Duration::from_millis(elapsed),
                    Captured {
                        generation: sequence,
                        pcm: Vec::new(),
                    },
                )
                .unwrap();
        }
    }
}

#[test]
fn capture_queue_requires_a_full_second_of_repeated_capacity_loss() {
    let mut queue = CaptureQueue::default();
    let start = Instant::now();
    for batch in 0..=10 {
        let now = start + Duration::from_millis(batch * 100);
        for index in 0..=CAPTURE_FRAMES {
            let result = queue.push(
                now,
                Captured {
                    generation: 0,
                    pcm: Vec::new(),
                },
            );
            if batch == 10 && index == CAPTURE_FRAMES {
                assert_eq!(result, Err(CAPTURE_BACKLOG));
            } else {
                assert_eq!(result, Ok(()));
            }
        }
    }
}

#[tokio::test]
async fn sustained_capture_overflow_sends_a_close_reason() {
    let provider = Transport::start().await;
    let (endpoint, room, _, mut socket) = joined(&provider).await;
    let lease = lease(&endpoint);
    // prevent TCP segmentation or consumer scheduling from draining the queue mid-burst.
    lease
        .media
        .hold_capture
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let mut next = 1;
    // A burst alone is harmless, but repeated overflow below the recovery gap is not.
    for batch in 0..18 {
        send_capture_burst(&mut socket, &mut next, 12).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let (_, state) = call(&endpoint.app, "GET", &room, Value::Null).await;
        if batch == 0 {
            assert_eq!(state["state"], "ready", "{state}");
        }
        if state["error"] == CAPTURE_BACKLOG {
            break;
        }
    }
    let close = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match socket.next().await.unwrap().unwrap() {
                Message::Ping(_) => {
                    let _ = socket.flush().await;
                }
                Message::Close(Some(close)) => break close,
                other => panic!("expected Close, got {other:?}"),
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(close.code, CloseCode::Error);
    assert_eq!(close.reason.as_str(), CAPTURE_BACKLOG);
    let state = endpoint.until(&room, |s| s["state"] == "error").await;
    assert_eq!(state["error"], CAPTURE_BACKLOG);
    endpoint.close().await;
    provider.close().await;
}

fn lease(endpoint: &Endpoint) -> Arc<Room> {
    super::super::service(&endpoint.app)
        .rooms
        .admissions
        .lock()
        .unwrap()
        .rooms
        .front()
        .unwrap()
        .clone()
}

async fn hold_playback(room: &Room, port: &RemotePort, epoch: u64) {
    let held = Arc::new(tokio::sync::Notify::new());
    *room.media.stalled_writer.lock().unwrap() = Some(held.clone());
    port.play(vec![0; 960], epoch).unwrap();
    tokio::time::timeout(Duration::from_secs(2), held.notified())
        .await
        .unwrap();
}

#[tokio::test]
async fn cold_playback_burst_evicts_old_frames_and_interrupt_frees_slots() {
    let provider = Transport::start().await;
    let (endpoint, room, _, mut socket) = joined(&provider).await;
    let lease = lease(&endpoint);
    let port = RemotePort(lease.media.clone());
    hold_playback(&lease, &port, 0).await;
    for _ in 0..50 {
        port.play(vec![0; 960], 0).unwrap();
    }
    lease.media.release_writer.notify_one();
    for sequence in [1, 48, 49, 50, 51] {
        assert_eq!(
            Packet::decode(&receive(&mut socket).await)
                .unwrap()
                .sequence,
            sequence
        );
    }
    hold_playback(&lease, &port, 0).await;
    for _ in 0..PLAYBACK_FRAMES {
        port.play(vec![0; 960], 0).unwrap();
    }
    port.interrupt(1);
    port.play(vec![0; 960], 1).unwrap();
    lease.media.release_writer.notify_one();
    // A write already in flight cannot be recalled; only new queued audio follows.
    assert_eq!(
        Packet::decode(&receive(&mut socket).await)
            .unwrap()
            .sequence,
        52
    );
    let frame = receive(&mut socket).await;
    let packet = Packet::decode(&frame).unwrap();
    assert_eq!((packet.sequence, packet.epoch), (57, 2));
    assert_eq!(
        call(&endpoint.app, "GET", &room, Value::Null).await.1["state"],
        "ready"
    );
    hold_playback(&lease, &port, 1).await;
    let frame = tokio::time::timeout(Duration::from_secs(2), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Message::Close(Some(close)) = frame else {
        panic!("expected close, got {frame:?}")
    };
    assert_eq!(
        (close.code, close.reason.as_str()),
        (CloseCode::Error, "voice media writer stalled")
    );
    endpoint.close().await;
    provider.close().await;
}

async fn send_capture(socket: &mut Socket, sequence: u64, epoch: u64, samples: &[u8; 960]) {
    let frame = Packet {
        sequence,
        epoch,
        pcm: samples,
    }
    .encode();
    socket.send(Message::Binary(frame.into())).await.unwrap();
}

#[tokio::test]
async fn capture_epoch_fences_delayed_pcm_across_mute_and_unmute() {
    let mut provider = Transport::start().await;
    let (endpoint, room, generation, mut socket) = joined(&provider).await;
    for (action, epoch) in [("mute", 1), ("unmute", 2)] {
        let (status, snapshot) = call(
            &endpoint.app,
            "POST",
            &format!("{room}/control"),
            json!({"generation":generation,"action":action}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{snapshot}");
        assert_eq!(snapshot["capture_epoch"], epoch);
    }
    send_capture(&mut socket, 1, 0, &[0x20; 960]).await;
    send_capture(&mut socket, 2, 2, &[0; 960]).await;
    let mut codec = encoder();
    codec.set_inband_fec(true).unwrap();
    codec.set_packet_loss_perc(5).unwrap();
    let expected = codec.encode_vec(&[0; 480], 4000).unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), provider.captured.recv())
            .await
            .unwrap()
            .unwrap(),
        expected
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(100), provider.captured.recv())
            .await
            .is_err()
    );
    endpoint.close().await;
    provider.close().await;
}

#[tokio::test]
async fn capture_does_not_replay_expired_frames_after_consumer_resumes() {
    let mut provider = Transport::start().await;
    let (endpoint, room, _, mut socket) = joined(&provider).await;
    let lease = lease(&endpoint);
    lease
        .media
        .hold_capture
        .store(true, std::sync::atomic::Ordering::Relaxed);
    send_capture(&mut socket, 1, 0, &[0x20; 960]).await;
    endpoint.until(&room, |s| s["state"] == "listening").await;
    tokio::time::sleep(CAPTURE_AGE).await;
    lease
        .media
        .hold_capture
        .store(false, std::sync::atomic::Ordering::Relaxed);
    lease.media.release_capture.notify_one();
    tokio::time::timeout(Duration::from_secs(1), async {
        while !lease
            .media
            .state
            .lock()
            .unwrap()
            .capture_queue
            .frames
            .is_empty()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    send_capture(&mut socket, 2, 0, &[0; 960]).await;
    let mut codec = encoder();
    codec.set_inband_fec(true).unwrap();
    codec.set_packet_loss_perc(5).unwrap();
    let received = tokio::time::timeout(Duration::from_secs(2), provider.captured.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(received, codec.encode_vec(&[0; 480], 4000).unwrap());
    assert!(
        tokio::time::timeout(Duration::from_millis(100), provider.captured.recv())
            .await
            .is_err()
    );
    endpoint.close().await;
    provider.close().await;
}

#[tokio::test]
async fn unconfigured_realtime_is_a_room_error() {
    let endpoint = Endpoint::new().await;
    let (mut config, revision) = endpoint.app.providers.config().unwrap();
    config.defaults.realtime.enabled = false;
    endpoint
        .app
        .providers
        .save_defaults(&revision, config.defaults)
        .unwrap();
    let (room, generation) = endpoint.start().await;
    let _socket = endpoint.socket(&room, generation).await;
    let status = endpoint.until(&room, |s| s["state"] == "error").await;
    assert!(
        status["error"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("realtime"),
        "{status}"
    );
    assert!(!endpoint.events().iter().any(|e| e["type"] == "voice"));
    endpoint.close().await;
}
