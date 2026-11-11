use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::Request;
use ev_relay::{Identity, Link, Peer, serve_relay};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

use crate::{App, share};

fn fixture() -> (tempfile::TempDir, App) {
    let root = tempfile::tempdir().unwrap();
    let config = crate::Config::new(
        root.path().join("state"),
        root.path().join("home"),
        root.path().into(),
    );
    let (shutdown, _) = tokio::sync::watch::channel(false);
    let app = crate::make_app(
        config,
        String::new(),
        shutdown,
        crate::identity::synthetic(),
    )
    .unwrap();
    std::fs::create_dir_all(&app.config.state_dir).unwrap();
    (root, app)
}

/// A relay on its own runtime: dropping the runtime ends its sockets at
/// once. Its port is free to take again with the same identity, as a
/// restarted relay does. Address discovery needs the UDP port to equal the
/// TCP port, so a test names the port it wants or takes a free one.
async fn relay(identity: &Identity, port: Option<u16>) -> (String, tokio::runtime::Runtime) {
    let port = port.unwrap_or_else(|| {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    });
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (ready, started) = tokio::sync::oneshot::channel();
    let pin = identity.pin();
    let identity = Identity::from_pem(identity.to_pem()).unwrap();
    runtime.spawn(async move {
        let _handle = serve_relay(([127, 0, 0, 1], port).into(), &identity)
            .await
            .unwrap();
        let _ = ready.send(());
        std::future::pending::<()>().await;
    });
    started.await.unwrap();
    (
        ev_relay::relay_url(&format!("127.0.0.1:{port}"), &pin),
        runtime,
    )
}

async fn call(app: &App, method: &str, body: Value) -> (u16, Value) {
    let request = Request::builder()
        .method(method)
        .uri("/v1/share")
        .header("X-Ev-Client", "test")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = crate::router(app.clone()).oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn link(app: &App, body: Value) -> Link {
    let (status, answer) = call(app, "POST", body).await;
    assert_eq!(status, 200, "{answer}");
    Link::parse(answer["link"].as_str().unwrap()).unwrap()
}

/// A client of the link's server: its own peer, and a connection.
async fn connect(link: &Link) -> std::io::Result<ev_relay::PeerConnection> {
    let peer = Peer::bind(&link.relay, link.pin, None).await?;
    peer.connect(link.id).await
}

fn request(method: &str, path: &str, token: Option<&str>, close: bool) -> String {
    let auth = token.map_or(String::new(), |t| format!("Authorization: Bearer {t}\r\n"));
    let (close, body) = if close {
        ("Connection: close\r\n", "{}")
    } else {
        ("", "")
    };
    format!(
        "{method} {path} HTTP/1.1\r\nHost: ev\r\nX-Ev-Client: test\r\n{auth}Content-Length: {}\r\n{close}\r\n{body}",
        body.len()
    )
}

/// One HTTP request through a new connection; the answer, or the error.
async fn ask(
    link: &Link,
    method: &str,
    path: &str,
    token: Option<&str>,
) -> std::io::Result<String> {
    // the stream lives only as long as the connection.
    let conn = connect(link).await?;
    let mut stream = conn.open().await?;
    stream
        .write_all(request(method, path, token, true).as_bytes())
        .await?;
    let mut answer = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut answer)).await;
    Ok(String::from_utf8_lossy(&answer).into_owned())
}

/// Polls until `check` holds; a deadline instead of a fixed sleep.
async fn until<F: Future<Output = bool>>(what: &str, seconds: u64, mut check: impl FnMut() -> F) {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while !check().await {
        assert!(Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn serves(link: &Link) -> bool {
    ask(link, "GET", "/v1/info", Some(&link.token()))
        .await
        .is_ok_and(|a| a.starts_with("HTTP/1.1 200"))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_reaches_the_server_and_stopping_ends_it() {
    let (_root, app) = fixture();
    let identity = Identity::generate().unwrap();
    let (url, relay) = relay(&identity, None).await;

    // nothing is stored until a relay is named.
    let (status, answer) = call(&app, "POST", json!({})).await;
    assert_eq!(status, 400);
    assert!(answer["error"].as_str().unwrap().contains("--relay URL"));
    let file = app.config.state_dir.join("share.json");
    assert!(!file.exists());
    // a relay url without its pin or over http names nothing.
    for bad in ["http://127.0.0.1:1", "https://127.0.0.1:1"] {
        let (status, _) = call(&app, "POST", json!({"relay": bad})).await;
        assert_eq!(status, 400, "{bad}");
    }
    assert!(!file.exists());

    let first = link(&app, json!({"relay": url})).await;
    let mode = std::os::unix::fs::PermissionsExt::mode(&file.metadata().unwrap().permissions());
    assert_eq!(mode & 0o777, 0o600);
    until("the share serves", 10, || serves(&first)).await;
    let token = first.token();
    let reply = |a: std::io::Result<String>| a.unwrap();
    assert!(reply(ask(&first, "GET", "/v1/info", None).await).starts_with("HTTP/1.1 401"));
    // the share routes stay local, whoever asks.
    let refused = reply(ask(&first, "POST", "/v1/share", Some(&token)).await);
    assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");
    let refused = reply(ask(&first, "DELETE", "/v1/share", Some(&token)).await);
    assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");

    // a stranger's pin fails.
    let mut wrong = first.clone();
    wrong.pin = Identity::generate().unwrap().pin();
    let error = connect(&wrong).await.err().unwrap();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData, "{error}");

    // the same secret and key serve every link; the session only says where
    // to land.
    let id = "a".repeat(32);
    let (status, _) = call(&app, "POST", json!({"session": id})).await;
    assert_eq!(status, 404);
    let second = link(&app, json!({})).await;
    assert_eq!((second.secret, second.id), (first.secret, first.id));

    // a connection left open is cut when sharing stops, not left to its
    // client.
    let conn = connect(&first).await.unwrap();
    let mut open = conn.open().await.unwrap();
    open.write_all(request("GET", "/v1/info", Some(&token), false).as_bytes())
        .await
        .unwrap();
    let mut head = [0; 12];
    open.read_exact(&mut head).await.unwrap();
    assert_eq!(&head, b"HTTP/1.1 200");
    let (status, _) = call(&app, "DELETE", Value::Null).await;
    assert_eq!(status, 200);
    assert!(!file.exists());
    let ended = tokio::time::timeout(Duration::from_secs(2), async {
        let mut rest = Vec::new();
        let _ = open.read_to_end(&mut rest).await;
    })
    .await;
    assert!(ended.is_ok(), "the open connection outlived the stop");
    // nothing answers a new connection any more.
    let again = tokio::time::timeout(Duration::from_secs(3), connect(&first)).await;
    assert!(!matches!(again, Ok(Ok(_))), "connected after the stop");
    let (status, _) = call(&app, "DELETE", Value::Null).await;
    assert_eq!(status, 200);

    // a new share is a new secret and key.
    let fresh = link(&app, json!({"relay": url})).await;
    assert_ne!(fresh.secret, first.secret);
    assert_ne!(fresh.id, first.id);
    app.shutdown.send_replace(true);
    app.share.finish().await;
    app.sessions.shutdown().unwrap();
    relay.shutdown_background();
}

#[tokio::test(flavor = "multi_thread")]
async fn sharing_resumes_from_the_state_file_and_after_a_relay_restart() {
    let (_root, app) = fixture();
    let identity = Identity::generate().unwrap();
    let (url, relay_runtime) = relay(&identity, None).await;
    let port = url.rsplit_once(':').unwrap().1.split_once('#').unwrap().0;
    let port: u16 = port.parse().unwrap();
    let first = link(&app, json!({"relay": url})).await;
    until("the share serves", 10, || serves(&first)).await;

    // the relay goes away and comes back at the same address.
    relay_runtime.shutdown_background();
    let (_, relay) = relay(&identity, Some(port)).await;
    until("the share serves again", 30, || serves(&first)).await;

    // a server that starts with the file shares without being asked, under
    // the same id.
    app.share.kill();
    share::resume(&app);
    until("the resumed share serves", 15, || serves(&first)).await;
    let resumed = link(&app, json!({})).await;
    assert_eq!((resumed.id, resumed.secret), (first.id, first.secret));
    app.shutdown.send_replace(true);
    app.share.finish().await;
    app.sessions.shutdown().unwrap();
    relay.shutdown_background();
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_cuts_an_upgraded_connection() {
    let (root, app) = fixture();
    let identity = Identity::generate().unwrap();
    let (url, relay) = relay(&identity, None).await;
    let session = "a".repeat(32);
    let cwd = root.path().to_string_lossy().into_owned();
    let settings = ev_protocol::Settings {
        permissions: "ask".into(),
        ..Default::default()
    };
    app.sessions
        .create(&session, &cwd, Vec::new(), settings, None)
        .unwrap();
    let link = link(&app, json!({"relay": url})).await;
    until("the share serves", 10, || serves(&link)).await;

    // a terminal's WebSocket leaves the HTTP connection's task: it holds the
    // stream itself, so only closing the peer can end it.
    let conn = connect(&link).await.unwrap();
    let token = link.token();
    let terminal = "b".repeat(32);
    let body = json!({"id": terminal, "session": session,
        "size": {"cols": 80, "rows": 24, "cell_width": 8, "cell_height": 16}})
    .to_string();
    let mut stream = conn.open().await.unwrap();
    let create = format!(
        "POST /v1/terminals HTTP/1.1\r\nHost: ev\r\nX-Ev-Client: test\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(create.as_bytes()).await.unwrap();
    let mut head = [0; 12];
    stream.read_exact(&mut head).await.unwrap();
    assert_eq!(&head, b"HTTP/1.1 200");
    let mut upgraded = conn.open().await.unwrap();
    let attach = format!(
        "GET /v1/terminals/{terminal}/attach HTTP/1.1\r\nHost: ev\r\nX-Ev-Client: test\r\nAuthorization: Bearer {token}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
    );
    upgraded.write_all(attach.as_bytes()).await.unwrap();
    upgraded.read_exact(&mut head).await.unwrap();
    assert_eq!(&head, b"HTTP/1.1 101");

    let (status, _) = call(&app, "DELETE", Value::Null).await;
    assert_eq!(status, 200);
    // the terminal streams state, so the socket ends only by being cut.
    let ended = tokio::time::timeout(Duration::from_secs(2), async {
        let mut sink = [0; 4096];
        while upgraded.read(&mut sink).await.is_ok_and(|n| n > 0) {}
    })
    .await;
    assert!(ended.is_ok(), "the upgraded connection outlived the stop");
    app.terminals.shutdown();
    app.shutdown.send_replace(true);
    app.share.finish().await;
    app.sessions.shutdown().unwrap();
    relay.shutdown_background();
}
