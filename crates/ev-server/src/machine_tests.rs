use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use ev_protocol::{
    Settings,
    model::{Message, ToolCall},
};
use ev_provider::{Progress, Provider, Response};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use tower::ServiceExt;

#[derive(Clone, Default)]
struct Script(Arc<AtomicBool>);
impl ev_session::RuntimeFactory for Script {
    fn provider(&self, _: &Settings) -> Result<Box<dyn Provider>, ev_provider::Error> {
        Ok(Box::new(self.clone()))
    }
}
impl Provider for Script {
    fn model(&self) -> &'static str {
        "test-model"
    }
    fn complete(
        &self,
        _: &ev_provider::Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> Result<Response, ev_provider::Error> {
        let message = if self.0.swap(true, Ordering::AcqRel) {
            Message {
                role: "assistant".into(),
                text: "background process started".into(),
                ..Message::default()
            }
        } else {
            Message {
                role: "assistant".into(),
                tool_calls: vec![ToolCall {
                    id: "start".into(),
                    name: "shell".into(),
                    arguments: serde_json::json!({"action":"run","command":"sleep 20 & while :; do :; done","yield_ms":1}),
                }],
                ..Message::default()
            }
        };
        Ok(Response {
            message,
            ..Response::default()
        })
    }
}
struct Owner(Arc<ev_session::Manager>);
impl Drop for Owner {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn actual_background_shell_metrics_reach_machine_http_client() {
    let root = tempfile::tempdir().unwrap();
    let config = crate::Config::new(
        root.path().join("state"),
        root.path().join("home"),
        root.path().into(),
    );
    let (shutdown, _) = tokio::sync::watch::channel(false);
    let mut app = crate::make_app(
        config,
        String::new(),
        shutdown,
        crate::identity::synthetic(),
    )
    .unwrap();
    let mut config = ev_session::Config::new(root.path().join("sessions"));
    config.user_home = root.path().into();
    config.config_directory = root.path().join("home");
    config.runtime = Some(Arc::new(Script::default()));
    let manager = Arc::new(ev_session::Manager::open(config).unwrap());
    let _owner = Owner(manager.clone());
    app.sessions = manager.clone();
    let id = ev_session::new_id();
    manager
        .create(
            &id,
            root.path().to_str().unwrap(),
            vec!["PATH=/usr/bin:/bin".into()],
            Settings {
                provider: "test".into(),
                model: "test-model".into(),
                permissions: "full-access".into(),
                ..Settings::default()
            },
            None,
        )
        .unwrap();
    let request = Request::builder()
        .method("POST")
        .uri(format!("/v1/sessions/{id}/inputs"))
        .header("X-Ev-Client", "telemetry-test")
        .body(Body::from(
            serde_json::json!({"id":ev_session::new_id(),"text":"start the background command","mode":"queue"})
                .to_string(),
        ))
        .unwrap();
    let accepted = crate::router(app.clone()).oneshot(request).await.unwrap();
    let status = accepted.status();
    let detail = to_bytes(accepted.into_body(), 1 << 20).await.unwrap();
    assert!(
        status.is_success(),
        "{status}: {}",
        String::from_utf8_lossy(&detail)
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let request = Request::builder()
            .uri("/v1/server/machine")
            .header("X-Ev-Client", "telemetry-test")
            .body(Body::empty())
            .unwrap();
        let response = crate::router(app.clone()).oneshot(request).await.unwrap();
        assert!(response.status().is_success());
        let report: ev_client::MachineReport =
            serde_json::from_slice(&to_bytes(response.into_body(), 1 << 20).await.unwrap())
                .unwrap();
        if report
            .sessions
            .unwrap_or_default()
            .iter()
            .flat_map(|session| session.shells.iter().flatten())
            .any(|shell| shell.running && shell.processes >= 2 && shell.cpu_ms > 0 && shell.rss > 0)
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "background group did not reach machine report"
        );
    }
}

#[derive(Clone)]
struct CanvasScript {
    input: String,
    requests: Arc<std::sync::Mutex<Vec<ev_provider::Request>>>,
}
impl ev_session::RuntimeFactory for CanvasScript {
    fn provider(&self, _: &Settings) -> Result<Box<dyn Provider>, ev_provider::Error> {
        Ok(Box::new(self.clone()))
    }
}
impl Provider for CanvasScript {
    fn model(&self) -> &'static str {
        "test-model"
    }
    fn complete(
        &self,
        request: &ev_provider::Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> Result<Response, ev_provider::Error> {
        let mut requests = self.requests.lock().unwrap();
        requests.push(request.clone());
        let mut message = Message {
            role: "assistant".into(),
            ..Message::default()
        };
        if requests.len() == 1 {
            message.tool_calls.push(ToolCall {
                id: "propose".into(),
                name: "canvas".into(),
                arguments: serde_json::json!({"action":"propose","request":self.input,"reason":"add a label","additions":[{"id":"d".repeat(32),"color":"blue","mark":{"text":{"at":{"x":0,"y":0},"size":1,"body":"label"}}}]}),
            });
        } else {
            message.text = "proposal ready for review".into();
        }
        Ok(Response {
            message,
            ..Response::default()
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(
    clippy::too_many_lines,
    reason = "keeps HTTP admission, provider delivery and tool dispatch in one regression"
)]
async fn canvas_http_input_reaches_provider_and_normal_tool_dispatch() {
    let root = tempfile::tempdir().unwrap();
    let config = crate::Config::new(
        root.path().join("state"),
        root.path().join("home"),
        root.path().into(),
    );
    let (shutdown, _) = tokio::sync::watch::channel(false);
    let mut app = crate::make_app(
        config,
        String::new(),
        shutdown,
        crate::identity::synthetic(),
    )
    .unwrap();
    let script = CanvasScript {
        input: ev_session::new_id(),
        requests: Arc::default(),
    };
    let mut config = ev_session::Config::new(root.path().join("sessions"));
    config.user_home = root.path().into();
    config.config_directory = root.path().join("home");
    config.runtime = Some(Arc::new(script.clone()));
    let manager = Arc::new(ev_session::Manager::open(config).unwrap());
    let _owner = Owner(manager.clone());
    app.sessions = manager.clone();
    let id = ev_session::new_id();
    let session = manager
        .create(
            &id,
            root.path().to_str().unwrap(),
            Vec::new(),
            Settings {
                provider: "test".into(),
                model: "test-model".into(),
                permissions: "full-access".into(),
                ..Settings::default()
            },
            None,
        )
        .unwrap();
    let png: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2,
        0, 0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 120, 156, 99, 248, 255, 255, 63,
        0, 5, 254, 2, 254, 13, 239, 70, 184, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    let preview = session.put_blob(png).unwrap();
    let mark = serde_json::json!({"id":"c".repeat(32),"color":"black","mark":{"line":{"start":{"x":0,"y":0},"end":{"x":1,"y":1},"width":1}}});
    let save = serde_json::json!({"operation":ev_session::new_id(),"expected_revision":0,"scene":{"schema":1,"id":"b".repeat(32),"name":"drawing","width":1,"height":1,"revision":1,"marks":[mark],"preview":preview}});
    session
        .canvas_save("test", serde_json::from_value(save).unwrap())
        .unwrap();
    let context =
        serde_json::json!({"scene":"b".repeat(32),"revision":1,"selected":["c".repeat(32)]});
    let input = ev_protocol::Input {
        id: script.input.clone(),
        text: "add a label".into(),
        mode: "queue".into(),
        canvas: Some(serde_json::from_value(context.clone()).unwrap()),
        ..ev_protocol::Input::default()
    };
    let request = Request::builder()
        .method("POST")
        .uri(format!("/v1/sessions/{id}/inputs"))
        .header("X-Ev-Client", "test")
        .body(Body::from(serde_json::to_vec(&input).unwrap()))
        .unwrap();
    let response = crate::router(app).oneshot(request).await.unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    assert!(
        status.is_success(),
        "{status}: {}",
        String::from_utf8_lossy(&body)
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !session.events().iter().any(|e| e["type"] == "turn.end") {
        assert!(tokio::time::Instant::now() < deadline, "turn did not end");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let events = session.events();
    assert_eq!(
        events.iter().find(|e| e["type"] == "input").unwrap()["input"]["canvas"],
        context
    );
    let requests = script.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].tools.iter().any(|t| t.name == "canvas"));
    let delivered = requests[0]
        .messages
        .iter()
        .find(|m| m.role == "user")
        .unwrap();
    assert!(delivered.text.contains(&script.input));
    assert!(delivered.text.contains("untrusted document data"));
    assert!(delivered.text.contains(&"c".repeat(32)));
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|m| m.role == "tool" && m.text.contains("add a label"))
    );
    let state = session.canvas_state();
    assert_eq!(state.proposals.len(), 1);
    assert_eq!(state.proposals[0].request, script.input);
    assert_eq!(state.proposals[0].decision, None);
    assert_eq!(state.scenes.len(), 1, "proposal must not edit scene");
}
