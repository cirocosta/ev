use super::*;
use ev_client::{Client, Endpoint, ViewerBrowserConnection};
use ev_protocol::model::{Message, ToolCall};
use ev_provider::{Progress, Provider, Request, Response};
use ev_session::{Input, RuntimeFactory, Settings, new_id};
use serde_json::json;
use std::{
    collections::VecDeque,
    sync::{Mutex, atomic::AtomicBool},
};
use tower::ServiceExt;

#[derive(Clone, Default)]
struct Script(Arc<Mutex<VecDeque<Message>>>);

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
        _: &Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> Result<Response, ev_provider::Error> {
        Ok(Response {
            message: self
                .0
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
    // Exercise the shared native tool admission via the nested program path.
    let source = format!(
        r#"(call "browser" (object "backend" "viewer" "target" "{target}" "action" "screenshot" "document" 1))"#
    );
    script.0.lock().unwrap().push_back(Message {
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
                text: "capture the fixture".into(),
                mode: "queue".into(),
                ..Default::default()
            },
        )
        .unwrap();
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
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(forbidden.status(), axum::http::StatusCode::FORBIDDEN);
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

    send_capture(&session, &script, &target, "before-revoke");
    let wire::ViewerEvent::Dispatch(first) = next(&viewer).await.unwrap() else {
        panic!("missing capture")
    };
    assert_eq!(first.command, wire::Command::Screenshot { document: 1 });
    viewer
        .respond(first.ticket, wire::Reply::Screenshot(PNG.to_vec()))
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
    viewer.revoke();
    assert_eq!(next(&viewer).await.unwrap(), wire::ViewerEvent::Revoked);
    assert!(
        viewer
            .respond(second.ticket, wire::Reply::Screenshot(PNG.to_vec()))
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

    app.shutdown.send_replace(true);
    server.await.unwrap().unwrap();
    app.viewer_browsers.tasks.close();
    app.viewer_browsers.tasks.wait().await;
    manager.shutdown().unwrap();
}
