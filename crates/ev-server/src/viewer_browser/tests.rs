use super::*;
use ev_client::{Client, Endpoint, ViewerBrowserConnection};
use ev_protocol::model::{Message, ToolCall};
use ev_provider::{Progress, Provider, Request, Response};
use ev_session::{Input, RuntimeFactory, Settings, new_id};
use serde_json::json;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Mutex, atomic::AtomicBool},
};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tower::ServiceExt;

#[derive(Clone, Default)]
struct Script {
    replies: Arc<Mutex<VecDeque<Message>>>,
    browser_descriptions: Arc<Mutex<BTreeMap<String, String>>>,
}

impl RuntimeFactory for Script {
    fn provider(&self, _: &Settings) -> Result<Box<dyn Provider>, ev_provider::Error> {
        Ok(Box::new(self.clone()))
    }
}

impl Provider for Script {
    fn model(&self) -> &'static str {
        "browser-test"
    }

    fn complete(
        &self,
        request: &Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> Result<Response, ev_provider::Error> {
        if let Some(browser) = request.tools.iter().find(|tool| tool.name == "browser") {
            self.browser_descriptions
                .lock()
                .unwrap()
                .insert(request.session.clone(), browser.description.clone());
        }
        Ok(Response {
            message: self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Message {
                    role: "assistant".into(),
                    text: "Done".into(),
                    ..Default::default()
                }),
            ..Default::default()
        })
    }
}

fn send_capture(session: &Arc<ev_session::Session>, script: &Script, target: &str, call: &str) {
    send_browser(
        session,
        script,
        target,
        call,
        r#""screenshot" "document" 1"#,
    );
}

fn send_browser(
    session: &Arc<ev_session::Session>,
    script: &Script,
    target: &str,
    call: &str,
    action: &str,
) {
    // Exercise the shared native tool admission via the nested program path.
    let source = format!(
        r#"(call "browser" (object "backend" "viewer" "target" "{target}" "action" {action}))"#
    );
    script.replies.lock().unwrap().push_back(Message {
        role: "assistant".into(),
        tool_calls: vec![ToolCall {
            id: call.into(),
            name: "codemode".into(),
            arguments: json!({"source": source}),
        }],
        ..Default::default()
    });
    session
        .submit(
            "viewer-test",
            Input {
                id: new_id(),
                text: "use the browser fixture".into(),
                mode: "queue".into(),
                ..Default::default()
            },
        )
        .unwrap();
}

const SCROLL: &str = r#""scroll" "document" 7 "direction" "down" "amount" 12"#;

async fn check_current_scroll(
    session: &Arc<ev_session::Session>,
    script: &Script,
    viewer: &ViewerBrowserConnection,
    target: &str,
) {
    for (call, moved) in [("scroll-moved", true), ("scroll-edge", false)] {
        send_browser(session, script, target, call, SCROLL);
        let wire::ViewerEvent::Dispatch(dispatch) = next(viewer).await.unwrap() else {
            panic!("missing scroll")
        };
        assert_eq!(
            dispatch.command,
            wire::Command::Scroll {
                document: 7,
                direction: wire::Direction::Down,
                amount: 12
            }
        );
        viewer
            .respond(
                dispatch.ticket,
                wire::Reply::Scrolled { document: 7, moved },
            )
            .unwrap();
        let result = nested_result(session, call).await;
        assert_eq!(result["failed"], false, "{result}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(result["text"].as_str().unwrap()).unwrap(),
            json!({"type":"scrolled","document":7,"moved":moved})
        );
        wait_idle(session).await;
    }
}

async fn legacy_event(socket: &mut WebSocketStream<tokio::net::UnixStream>) -> serde_json::Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match socket.next().await.unwrap().unwrap() {
                WsMessage::Text(text) => return serde_json::from_str(&text).unwrap(),
                WsMessage::Ping(_) | WsMessage::Pong(_) => (),
                other => panic!("unexpected legacy WebSocket response: {other:?}"),
            }
        }
    })
    .await
    .unwrap()
}

async fn check_legacy_viewer(
    session: &Arc<ev_session::Session>,
    id: &str,
    script: &Script,
    client: &Client,
) {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    let Endpoint::Socket(path) = client.endpoint() else {
        panic!("expected Unix socket")
    };
    // The old viewer neither offers a version nor handles new tab/history
    // commands. Use its exact wire shape, independently of the current client.
    let mut request =
        format!("ws://localhost/v1/sessions/{id}/viewer-browser?url=ev-browser%3A%2F%2Freview")
            .into_client_request()
            .unwrap();
    request
        .headers_mut()
        .insert("X-Ev-Client", client.id().parse().unwrap());
    let stream = tokio::net::UnixStream::connect(path).await.unwrap();
    let (mut socket, response) = tokio_tungstenite::client_async(request, stream)
        .await
        .unwrap();
    assert!(!response.headers().contains_key(wire::VERSION_HEADER));
    let ready = legacy_event(&mut socket).await;
    let target = ready["target"].as_str().unwrap();
    assert_eq!(ready, json!({"type":"ready","target":target}));

    for (call, reply, moved) in [
        (
            "legacy-scroll",
            json!({"type":"changed","document":7}),
            json!(null),
        ),
        (
            "unversioned-precise-scroll",
            json!({"type":"scrolled","document":7,"moved":false}),
            json!(false),
        ),
    ] {
        send_browser(session, script, target, call, SCROLL);
        let dispatch = legacy_event(&mut socket).await;
        assert_eq!(dispatch["type"], "dispatch");
        assert_eq!(
            dispatch["command"],
            json!({"action":"scroll","document":7,"direction":"down","amount":12})
        );
        socket
            .send(WsMessage::Text(
                json!({"type":"reply","ticket":dispatch["ticket"],"reply":reply})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        let result = nested_result(session, call).await;
        assert_eq!(result["failed"], false, "{result}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(result["text"].as_str().unwrap()).unwrap(),
            json!({"type":"scrolled","document":7,"moved":moved})
        );
        wait_idle(session).await;
    }
    {
        let descriptions = script.browser_descriptions.lock().unwrap();
        let tool = &descriptions[id];
        assert!(tool.contains("moved=null"));
        assert!(!tool.contains("tab_switch"));
        assert!(!tool.contains("back(document)"));
    }

    for (call, action) in [
        ("legacy-tabs", r#""tabs""#),
        ("legacy-back", r#""back" "document" 7"#),
    ] {
        send_browser(session, script, target, call, action);
        let refused = nested_result(session, call).await;
        assert_eq!(refused["failed"], true);
        assert!(refused["text"].as_str().unwrap().contains("not dispatched"));
        wait_idle(session).await;
    }

    send_browser(session, script, target, "legacy-snapshot", r#""snapshot""#);
    let dispatch = legacy_event(&mut socket).await;
    assert_eq!(dispatch["command"], json!({"action":"snapshot"}));
    socket.send(WsMessage::Text(json!({"type":"reply","ticket":dispatch["ticket"],"reply":{"type":"snapshot","document":7,"text":"still connected","elements":[]}}).to_string().into())).await.unwrap();
    assert_eq!(
        nested_result(session, "legacy-snapshot").await["failed"],
        false
    );
    wait_idle(session).await;
    socket
        .send(WsMessage::Text(r#"{"type":"revoke"}"#.into()))
        .await
        .unwrap();
    assert_eq!(legacy_event(&mut socket).await, json!({"type":"revoked"}));
}

async fn next(viewer: &ViewerBrowserConnection) -> Result<wire::ViewerEvent, String> {
    tokio::time::timeout(Duration::from_secs(5), viewer.events.recv())
        .await
        .unwrap()
        .unwrap()
}

async fn nested_result(session: &ev_session::Session, call: &str) -> serde_json::Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(event) = session.events().into_iter().find(|event| {
                event["type"] == "codemode.result" && event["codemode_result"]["parent"] == call
            }) {
                return event["codemode_result"].clone();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

async fn wait_idle(session: &ev_session::Session) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while session.info()["status"] != "idle" {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

// 1×1 synthetic PNG, valid through the ordinary session attachment path.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x04\x00\x00\x00\xb5\x1c\x0c\x02\x00\x00\x00\x0bIDATx\xdac\xfc\xff\x1f\x00\x03\x03\x02\x00\xef\xa2\xa7[\x00\x00\x00\x00IEND\xaeB`\x82";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(
    clippy::too_many_lines,
    reason = "one grant handoff shares a socket and a journal"
)]
async fn private_browser_attaches_captures_and_revokes_without_fallback() {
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
    let script = Script::default();
    let sessions_path = root.path().join("sessions");
    let mut config = ev_session::Config::new(sessions_path.clone());
    config.user_home = root.path().into();
    config.config_directory = root.path().join("home");
    config.runtime = Some(Arc::new(script.clone()));
    let manager = Arc::new(ev_session::Manager::open(config).unwrap());
    app.shared_mut().sessions = manager.clone();
    let id = new_id();
    let session = manager
        .create(
            &id,
            root.path().to_str().unwrap(),
            Vec::new(),
            Settings {
                provider: "test".into(),
                model: "browser-test".into(),
                permissions: "full-access".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    let path = root.path().join("v.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let server = tokio::spawn(crate::transport::serve(
        listener,
        crate::router(app.clone()),
        app.shutdown.subscribe(),
        |_| None,
    ));
    let client = Client::new(Endpoint::Socket(path), "viewer-test");
    let other_client = Client::new(client.endpoint().clone(), "other-viewer");
    session.claim(client.id()).unwrap();
    let mut network = app.clone();
    network.trusted = false;
    let forbidden = crate::network_router(network)
        .oneshot(
            axum::http::Request::builder()
                .uri(format!(
                    "/v1/sessions/{id}/viewer-browser?url=ev-browser%3A%2F%2Freview"
                ))
                .header("Authorization", "Bearer secret")
                .header("X-Ev-Client", "viewer-test")
                .header("X-Forwarded-Proto", "https")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(forbidden.status(), axum::http::StatusCode::FORBIDDEN);
    let refused = other_client
        .attach_viewer_browser(&id, wire::REVIEW_URL)
        .unwrap();
    assert!(matches!(next(&refused).await, Err(error) if error.contains("controls this session")));
    let viewer = client.attach_viewer_browser(&id, wire::REVIEW_URL).unwrap();
    let wire::ViewerEvent::Ready { target } = next(&viewer).await.unwrap() else {
        panic!("missing grant")
    };
    let other = client.attach_viewer_browser(&id, wire::REVIEW_URL).unwrap();
    assert!(
        next(&other)
            .await
            .unwrap_err()
            .contains("already has a browser grant")
    );
    check_current_scroll(&session, &script, &viewer, &target).await;

    send_capture(&session, &script, &target, "before-revoke");
    let wire::ViewerEvent::Dispatch(first) = next(&viewer).await.unwrap() else {
        panic!("missing capture")
    };
    assert_eq!(first.command, wire::Command::Screenshot { document: 1 });
    viewer
        .respond(first.ticket, wire::Reply::Screenshot(Arc::from(PNG)))
        .unwrap();
    let accepted = nested_result(&session, "before-revoke").await;
    assert_eq!(accepted["failed"], false, "{accepted}");
    let reference = accepted["attachments"][0]["ref"].as_str().unwrap();
    assert_eq!(session.blob(reference).unwrap(), PNG);
    wait_idle(&session).await;

    send_capture(&session, &script, &target, "during-revoke");
    let wire::ViewerEvent::Dispatch(second) = next(&viewer).await.unwrap() else {
        panic!("missing capture")
    };
    session.claim(other_client.id()).unwrap();
    let refused_replacement = other_client
        .attach_viewer_browser(&id, wire::REVIEW_URL)
        .unwrap();
    assert!(
        matches!(next(&refused_replacement).await, Err(error) if error.contains("already has a browser grant"))
    );
    viewer.revoke();
    assert_eq!(next(&viewer).await.unwrap(), wire::ViewerEvent::Revoked);
    assert!(
        viewer
            .respond(second.ticket, wire::Reply::Screenshot(Arc::from(PNG)))
            .is_err()
    );
    let denied = nested_result(&session, "during-revoke").await;
    assert_eq!(denied["failed"], true, "{denied}");
    assert!(denied["text"].as_str().unwrap().contains("outcome unknown"));
    assert!(denied["attachments"].as_array().is_none_or(Vec::is_empty));
    assert_eq!(
        std::fs::read_dir(sessions_path.join(format!("{id}.blobs")))
            .unwrap()
            .count(),
        1
    );
    wait_idle(&session).await;
    session.claim(client.id()).unwrap();

    let renewed = client.attach_viewer_browser(&id, wire::REVIEW_URL).unwrap();
    let wire::ViewerEvent::Ready { target: current } = next(&renewed).await.unwrap() else {
        panic!("missing renewed grant")
    };
    assert_ne!(target, current);
    send_capture(&session, &script, &target, "stale-grant");
    let stale = nested_result(&session, "stale-grant").await;
    assert_eq!(stale["failed"], true, "{stale}");
    assert!(stale["text"].as_str().unwrap().contains("not dispatched"));
    assert!(renewed.events.is_empty());
    assert_eq!(session.blob(reference).unwrap(), PNG);

    let second_id = new_id();
    let second_session = manager
        .create(
            &second_id,
            root.path().to_str().unwrap(),
            Vec::new(),
            Settings {
                provider: "test".into(),
                model: "browser-test".into(),
                permissions: "full-access".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    let second_viewer = client
        .attach_viewer_browser(&second_id, wire::REVIEW_URL)
        .unwrap();
    let wire::ViewerEvent::Ready {
        target: second_target,
    } = next(&second_viewer).await.unwrap()
    else {
        panic!("missing second session grant")
    };
    wait_idle(&session).await;
    send_capture(&second_session, &script, &current, "cross-session");
    let denied = nested_result(&second_session, "cross-session").await;
    assert_eq!(denied["failed"], true);
    assert!(denied["text"].as_str().unwrap().contains("not dispatched"));
    {
        let descriptions = script.browser_descriptions.lock().unwrap();
        assert!(descriptions[&id].contains(&current));
        assert!(descriptions[&second_id].contains(&second_target));
        assert!(!descriptions[&second_id].contains(&current));
    }
    assert!(second_viewer.events.is_empty());
    assert!(renewed.events.is_empty());
    assert!(!sessions_path.join(format!("{second_id}.blobs")).exists());

    renewed.revoke();
    assert_eq!(next(&renewed).await.unwrap(), wire::ViewerEvent::Revoked);
    check_legacy_viewer(&session, &id, &script, &client).await;

    app.shutdown.send_replace(true);
    server.await.unwrap().unwrap();
    app.viewer_browsers.tasks.close();
    app.viewer_browsers.tasks.wait().await;
    manager.shutdown().unwrap();
}

#[tokio::test]
async fn remote_https_backhaul_requires_local_binding_bearer_and_no_origin() {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    let root = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut config = crate::Config::new(
        root.path().join("state"),
        root.path().join("home"),
        root.path().into(),
    );
    config.listen = Some(address);
    let (shutdown, _) = tokio::sync::watch::channel(false);
    let mut app = crate::make_app(
        config,
        "secret".into(),
        shutdown,
        crate::identity::synthetic(),
    )
    .unwrap();
    app.trusted = false;
    let id = new_id();
    app.sessions
        .create(
            &id,
            root.path().to_str().unwrap(),
            Vec::new(),
            Settings {
                permissions: "ask".into(),
                ..Settings::default()
            },
            None,
        )
        .unwrap();
    let server = tokio::spawn(crate::transport::serve(
        listener,
        crate::network_router(app.clone()),
        app.shutdown.subscribe(),
        Some,
    ));
    // The public client dials WSS. This faces the TLS frontend and tests the
    // same-host cleartext hop that must never be exposed as a public listener.
    let request = |token: &str, origin: Option<&'static str>| {
        let mut request =
            format!("ws://{address}/v1/sessions/{id}/viewer-browser?url=ev-browser%3A%2F%2Freview")
                .into_client_request()
                .unwrap();
        request
            .headers_mut()
            .insert("X-Ev-Client", "proxy-test".parse().unwrap());
        request
            .headers_mut()
            .insert("Authorization", format!("Bearer {token}").parse().unwrap());
        if let Some(origin) = origin {
            request
                .headers_mut()
                .insert("Origin", origin.parse().unwrap());
        }
        request
    };
    for (token, origin, status) in [
        ("bad", None, 401),
        ("secret", Some("https://example.invalid"), 403),
    ] {
        let upstream = tokio::net::TcpStream::connect(address).await.unwrap();
        let result = tokio_tungstenite::client_async(request(token, origin), upstream).await;
        assert!(
            matches!(result, Err(tungstenite::Error::Http(response)) if response.status().as_u16() == status)
        );
    }
    let upstream = tokio::net::TcpStream::connect(address).await.unwrap();
    let (mut socket, _) = tokio_tungstenite::client_async(request("secret", None), upstream)
        .await
        .unwrap();
    assert!(matches!(
        next_backhaul(&mut socket).await,
        wire::ViewerEvent::Ready { .. }
    ));
    socket
        .send(tungstenite::Message::Text(
            serde_json::to_string(&wire::ViewerMessage::Revoke)
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();
    assert_eq!(next_backhaul(&mut socket).await, wire::ViewerEvent::Revoked);
    app.shutdown.send_replace(true);
    server.await.unwrap().unwrap();
    app.viewer_browsers.tasks.close();
    app.viewer_browsers.tasks.wait().await;
    app.sessions.shutdown().unwrap();
}

async fn next_backhaul(socket: &mut WebSocketStream<tokio::net::TcpStream>) -> wire::ViewerEvent {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match socket.next().await.unwrap().unwrap() {
                tungstenite::Message::Text(text) => {
                    break serde_json::from_str::<wire::ViewerEvent>(&text).unwrap();
                }
                tungstenite::Message::Ping(_) | tungstenite::Message::Pong(_) => (),
                message => panic!("unexpected WebSocket event {message:?}"),
            }
        }
    })
    .await
    .unwrap()
}
