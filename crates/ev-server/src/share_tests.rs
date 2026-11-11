use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::Request;
use ev_relay::{Link, dial, tls_connect};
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

/// A relay on its own runtime: dropping the runtime ends its sockets,
/// where a graceful stop would wait for the registration.
fn relay(address: &str) -> (String, tokio::runtime::Runtime) {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = std::net::TcpListener::bind(address).unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    runtime.spawn(async move {
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        ev_relay::serve(listener, std::future::pending()).await
    });
    (url, runtime)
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

/// One HTTP request through the tunnel; the status line, or the error.
async fn ask(
    link: &Link,
    method: &str,
    path: &str,
    token: Option<&str>,
) -> std::io::Result<String> {
    let stream = dial::connect(&link.relay, &link.key()).await?;
    let mut tls = tls_connect(stream, &link.fingerprint).await?;
    let auth = token.map_or(String::new(), |t| format!("Authorization: Bearer {t}\r\n"));
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: ev\r\nX-Ev-Client: test\r\n{auth}Content-Length: 2\r\nConnection: close\r\n\r\n{{}}"
    );
    tls.write_all(request.as_bytes()).await?;
    let mut answer = Vec::new();
    // the tunnel may end without a close_notify after the answer.
    let _ = tokio::time::timeout(Duration::from_secs(5), tls.read_to_end(&mut answer)).await;
    let text = String::from_utf8_lossy(&answer).into_owned();
    Ok(text)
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
    let (url, relay) = relay("127.0.0.1:0");

    // nothing is stored until a relay is named.
    let (status, answer) = call(&app, "POST", json!({})).await;
    assert_eq!(status, 400);
    assert!(answer["error"].as_str().unwrap().contains("--relay URL"));
    let file = app.config.state_dir.join("share.json");
    assert!(!file.exists());

    let first = link(&app, json!({"relay": url})).await;
    let mode = std::os::unix::fs::PermissionsExt::mode(&file.metadata().unwrap().permissions());
    assert_eq!(mode & 0o777, 0o600);
    until("the tunnel serves", 10, || serves(&first)).await;
    let token = first.token();
    let reply = |a: std::io::Result<String>| a.unwrap();
    assert!(reply(ask(&first, "GET", "/v1/info", None).await).starts_with("HTTP/1.1 401"));
    // the share routes stay local, tunnel or not.
    let refused = reply(ask(&first, "POST", "/v1/share", Some(&token)).await);
    assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");
    let refused = reply(ask(&first, "DELETE", "/v1/share", Some(&token)).await);
    assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");

    // a stranger's pin fails.
    let wrong = ev_relay::Identity::generate().unwrap();
    let stream = dial::connect(&first.relay, &first.key()).await.unwrap();
    assert!(tls_connect(stream, wrong.fingerprint()).await.is_err());

    // the same secret serves every link; the session only says where to land.
    let id = "a".repeat(32);
    let (status, _) = call(&app, "POST", json!({"session": id})).await;
    assert_eq!(status, 404);
    let second = link(&app, json!({})).await;
    assert_eq!(
        (second.secret, &second.fingerprint),
        (first.secret, &first.fingerprint)
    );

    // a connection left open is cut when sharing stops, not left to its
    // client: it holds a tunnel that the stop takes away.
    let stream = dial::connect(&first.relay, &first.key()).await.unwrap();
    let mut open = tls_connect(stream, &first.fingerprint).await.unwrap();
    let request = format!(
        "GET /v1/info HTTP/1.1\r\nHost: ev\r\nX-Ev-Client: test\r\nAuthorization: Bearer {token}\r\n\r\n"
    );
    open.write_all(request.as_bytes()).await.unwrap();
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
    until("the relay forgets the server", 2, || async {
        dial::connect(&first.relay, &first.key())
            .await
            .err()
            .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    })
    .await;
    let (status, _) = call(&app, "DELETE", Value::Null).await;
    assert_eq!(status, 200);

    // a new share is a new secret and identity.
    let again = link(&app, json!({"relay": url})).await;
    assert_ne!(again.secret, first.secret);
    assert_ne!(again.fingerprint, first.fingerprint);
    app.shutdown.send_replace(true);
    app.share.finish().await;
    app.sessions.shutdown().unwrap();
    relay.shutdown_background();
}

#[tokio::test(flavor = "multi_thread")]
async fn sharing_resumes_from_the_state_file_and_after_a_relay_restart() {
    let (_root, app) = fixture();
    let (url, relay_runtime) = relay("127.0.0.1:0");
    let address = url.strip_prefix("http://").unwrap().to_owned();
    let first = link(&app, json!({"relay": url})).await;
    until("the tunnel serves", 10, || serves(&first)).await;

    // the relay goes away and comes back at the same address.
    relay_runtime.shutdown_background();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let (_, relay) = relay(&address);
    until("the tunnel serves again", 15, || serves(&first)).await;

    // a server that starts with the file registers without being asked.
    app.share.kill();
    share::resume(&app);
    until("the resumed tunnel serves", 15, || serves(&first)).await;
    app.shutdown.send_replace(true);
    app.share.finish().await;
    app.sessions.shutdown().unwrap();
    relay.shutdown_background();
}
