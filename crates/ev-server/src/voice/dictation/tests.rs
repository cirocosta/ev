use super::super::service;
use super::*;
use ev_voice::transcription::fixture as upstream;
use std::path::PathBuf;
use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};
use tokio_tungstenite::{
    client_async,
    tungstenite::{Error, client::IntoClientRequest},
};
use tower::ServiceExt;

type Mac = WebSocketStream<UnixStream>;
const WAIT: Duration = Duration::from_secs(5);

struct Server {
    app: crate::App,
    path: PathBuf,
    _root: tempfile::TempDir,
}

impl Server {
    fn new() -> Self {
        let (root, mut app) = crate::api::tests::fixture(true);
        // never consult the environment or the test runner's Codex login.
        app.shared_mut().providers = Arc::new(ev_provider::config::Store::new(
            root.path().join("home"),
            root.path().join("codex"),
            std::collections::BTreeMap::new(),
        ));
        let path = root.path().join("d.sock");
        let listener = UnixListener::bind(&path).unwrap();
        tokio::spawn(crate::transport::serve(
            listener,
            crate::router(app.clone()),
            app.shutdown.subscribe(),
            |_| None,
        ));
        Self {
            app,
            path,
            _root: root,
        }
    }

    async fn provider(&self) -> TcpListener {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        service(&self.app)
            .dictation
            .endpoint
            .set(listener.local_addr().unwrap())
            .unwrap();
        listener
    }

    async fn connect(&self) -> Result<Mac, Error> {
        let mut request = "ws://localhost/v1/dictation".into_client_request().unwrap();
        request
            .headers_mut()
            .insert("X-Ev-Client", "assistant-test".parse().unwrap());
        let io = UnixStream::connect(&self.path).await.unwrap();
        client_async(request, io).await.map(|(socket, _)| socket)
    }

    async fn ready(&self) -> Mac {
        let mut mac = self.connect().await.unwrap();
        assert_eq!(event(&mut mac).await, json!({"type":"ready"}));
        mac
    }

    async fn idle(&self) {
        let slot = &service(&self.app).dictation;
        let _free = timeout(WAIT, slot.owner.lock()).await.unwrap();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.app.shutdown.send_replace(true);
    }
}

async fn event(mac: &mut Mac) -> Value {
    let message = timeout(WAIT, mac.next()).await.unwrap().unwrap().unwrap();
    let Message::Text(text) = message else {
        panic!("expected text")
    };
    serde_json::from_str(&text).unwrap()
}

async fn speaking(server: &Server) -> (Mac, WebSocketStream<TcpStream>) {
    let listener = server.provider().await;
    let mut mac = server.ready().await;
    // a short final buffer must reach Codex with its original sample order.
    mac.send(Message::Binary(vec![1, 2, 3, 4].into()))
        .await
        .unwrap();
    let mut provider = timeout(WAIT, upstream::socket(listener)).await.unwrap();
    let start = upstream::read(&mut provider).await;
    assert_eq!(start["type"], "session.start");
    assert_eq!(start["config"]["sample_rate_hz"], 24000);
    upstream::send(
        &mut provider,
        json!({"type":"session.started","sequence_no":1}),
    )
    .await;
    let audio = upstream::read(&mut provider).await;
    assert_eq!(audio, json!({"type":"audio.append","audio":"AQIDBA=="}));
    upstream::send(&mut provider, json!({"type":"transcript.segment","sequence_no":2,"utterance_id":"one","revision":1,"text":"partial"})).await;
    assert_eq!(
        event(&mut mac).await,
        json!({"type":"preview","text":"partial"})
    );
    (mac, provider)
}

#[tokio::test]
async fn only_a_local_client_can_upgrade() {
    let (_root, app) = crate::api::tests::fixture(false);
    let request = Request::builder()
        .uri("/v1/dictation")
        .header("X-Ev-Client", "remote")
        .header("Authorization", "Bearer secret")
        .body(Body::empty())
        .unwrap();
    let result = crate::network_router(app).oneshot(request).await.unwrap();
    assert_eq!(result.status(), StatusCode::FORBIDDEN);
    let server = Server::new();
    let io = UnixStream::connect(&server.path).await.unwrap();
    let Err(Error::Http(response)) = client_async("ws://localhost/v1/dictation", io).await else {
        panic!("accepted an unnamed client");
    };
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn disabled_and_missing_login_fail_before_ready() {
    let server = Server::new();
    let settings = &server.app.providers;
    let (mut config, revision) = settings.config().unwrap();
    config.defaults.dictation.enabled = false;
    settings.save(&revision, config).unwrap();
    let mut mac = server.connect().await.unwrap();
    let error = event(&mut mac).await;
    assert_eq!(error["type"], "error");
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("Enable dictation")
    );
    // The client may not have delivered the error to its application
    // yet. It must still be able to exchange a control frame.
    let ping = Message::Ping(vec![1].into());
    mac.send(ping).await.unwrap();
    let reply = timeout(WAIT, mac.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(reply, Message::Pong(vec![1].into()));
    assert!(service(&server.app).dictation.owner.try_lock().is_err());
    mac.close(None).await.unwrap();
    assert!(mac.next().await.unwrap().unwrap().is_close());
    server.idle().await;
    let (mut config, revision) = settings.config().unwrap();
    config.defaults.dictation.enabled = true;
    settings.save(&revision, config).unwrap();
    let mut mac = server.connect().await.unwrap();
    let error = event(&mut mac).await;
    assert_eq!(error["type"], "error");
    assert!(error["error"].as_str().unwrap().contains("codex login"));
    // Abandoning a terminal reply must not hold the microphone slot.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(2)).await;
    tokio::time::resume();
    server.idle().await;
    assert!(mac.next().await.unwrap().unwrap().is_close());
}

#[tokio::test]
async fn a_stopping_server_is_distinct_from_an_occupied_microphone() {
    let server = Server::new();
    service(&server.app).dictation.close().await;
    let Err(Error::Http(response)) = server.connect().await else {
        panic!("admitted a new dictation on shutdown")
    };
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn finish_waits_for_the_confirmed_transcript() {
    let server = Server::new();
    let (mut mac, mut provider) = speaking(&server).await;
    let Err(Error::Http(response)) = server.connect().await else {
        panic!("admitted two dictations")
    };
    assert_eq!(response.status(), StatusCode::CONFLICT);
    mac.send(Message::text("finish")).await.unwrap();
    mac.send(Message::text("finish")).await.unwrap();
    mac.send(Message::binary(vec![0; 20])).await.unwrap();
    assert_eq!(upstream::read(&mut provider).await["type"], "session.close");
    upstream::send(&mut provider, json!({"type":"transcript.final","sequence_no":3,"utterance_id":"one","revision":2,"text":"confirmed"})).await;
    upstream::send(
        &mut provider,
        json!({"type":"session.updated","sequence_no":4,"session":{"status":"closed"}}),
    )
    .await;
    let mut result = event(&mut mac).await;
    if result["type"] == "preview" {
        result = event(&mut mac).await;
    }
    assert_eq!(result, json!({"type":"final","text":"confirmed"}));
    drop(mac);
    server.idle().await;
}

#[tokio::test]
async fn disconnect_and_shutdown_drop_the_provider_without_finishing() {
    for reason in ["close", "eof", "shutdown", "app", "finishing"] {
        let server = Server::new();
        let (mut mac, mut provider) = speaking(&server).await;
        match reason {
            "close" => mac.close(None).await.unwrap(),
            "eof" => drop(mac),
            "app" => {
                server.app.shutdown.send_replace(true);
            }
            "finishing" => {
                mac.send(Message::text("finish")).await.unwrap();
                assert_eq!(upstream::read(&mut provider).await["type"], "session.close");
                mac.close(None).await.unwrap();
            }
            _ => timeout(WAIT, service(&server.app).close()).await.unwrap(),
        }
        server.idle().await;
        let next = timeout(WAIT, provider.next()).await.unwrap();
        assert!(!matches!(next, Some(Ok(Message::Text(_)))));
    }
}

#[tokio::test]
async fn a_provider_disconnect_after_preview_is_an_error() {
    let server = Server::new();
    let (mut mac, provider) = speaking(&server).await;
    drop(provider);
    assert_eq!(event(&mut mac).await["type"], "error");
    drop(mac);
    server.idle().await;
}

#[tokio::test]
async fn bad_frames_release_the_slot_and_silence_finishes_without_a_provider() {
    let server = Server::new();
    let provider = server.provider().await;
    for frame in [
        Message::binary(Vec::<u8>::new()),
        Message::binary(vec![42]),
        Message::binary(vec![0; FRAME + 2]),
        Message::text("unexpected"),
    ] {
        let mut mac = server.ready().await;
        let oversize = frame.len() > FRAME;
        mac.send(frame).await.unwrap();
        // Oversize frames can fail in the WebSocket decoder before a reply.
        if !oversize {
            assert_eq!(event(&mut mac).await["type"], "error");
        }
        drop(mac);
        server.idle().await;
    }
    let mut mac = server.ready().await;
    mac.send(Message::text("finish")).await.unwrap();
    assert_eq!(event(&mut mac).await, json!({"type":"final","text":""}));
    assert!(
        timeout(Duration::from_millis(10), provider.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn timeout_releases_a_silent_client_and_a_stalled_final() {
    for finishing in [false, true] {
        let server = Server::new();
        let (mut mac, mut provider) = speaking(&server).await;
        if finishing {
            mac.send(Message::text("finish")).await.unwrap();
            assert_eq!(upstream::read(&mut provider).await["type"], "session.close");
        }
        tokio::time::pause();
        tokio::time::advance(if finishing { FINISH } else { IDLE } + Duration::from_secs(1)).await;
        tokio::time::resume();
        assert_eq!(event(&mut mac).await["type"], "error");
        drop(mac);
        server.idle().await;
    }
}
