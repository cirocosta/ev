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
    app.shared_mut().sessions = manager.clone();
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
        .uri(format!("/v1/sessions/{id}/commands"))
        .header("X-Ev-Client", "telemetry-test")
        .body(Body::from(
            serde_json::json!({"type":"input.submit","id":ev_session::new_id(),"text":"start the background command","mode":"queue"})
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
