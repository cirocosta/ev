//! Real HTTP/backend coverage; no provider or Git credentials are used.
use super::*;
use gpui::TestAppContext;
use std::{
    fs,
    io::Write as _,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

struct Server {
    root: PathBuf,
    client: Client,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Server {
    fn start(root: PathBuf) -> Self {
        fs::create_dir_all(root.join("config")).unwrap();
        fs::write(
            root.join("config/settings.json"),
            r#"{"tailscale":false,"memory":false}"#,
        )
        .unwrap();
        let client = Client::new(
            ev_client::Endpoint::Socket(root.join("state/ev.sock")),
            "viewer",
        );
        let mut config =
            ev_server::Config::new(root.join("state"), root.join("config"), root.clone());
        config.tailscale = Some(false);
        let (stop, rx) = tokio::sync::oneshot::channel();
        let worker = thread::spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap()
                .block_on(ev_server::run_until(config, async {
                    let _ = rx.await;
                }))
                .unwrap();
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while client.info().is_err() {
            assert!(Instant::now() < deadline, "isolated server did not start");
            thread::sleep(Duration::from_millis(10));
        }
        Self {
            root,
            client,
            stop: Some(stop),
            worker: Some(worker),
        }
    }
    fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

fn panel(
    cx: &mut TestAppContext,
    server: &Server,
    session: &str,
) -> Entity<super::super::SessionView> {
    let inspection = server.client.workspace_inspect(session).unwrap();
    cx.new(|cx| {
        let (_tx, rx) = async_channel::unbounded();
        let mut view = super::super::SessionView::with_feed(
            "fixture".into(),
            session.into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        );
        view.client = server.client.clone();
        view.workspace_panel.update(cx, |panel, _| {
            panel.client = server.client.clone();
            panel.inspection = Some(inspection);
            panel.intent_path = Some(server.root.join("intent"));
        });
        view
    })
}
fn settled(cx: &mut TestAppContext, view: &Entity<super::super::SessionView>) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        cx.run_until_parked();
        let busy = view.read_with(cx, |v, cx| v.workspace_panel.read(cx).busy);
        if !busy {
            return;
        }
        assert!(Instant::now() < deadline, "panel action did not settle");
        thread::sleep(Duration::from_millis(10));
    }
}

#[gpui::test]
fn attachment_actions_confirm_takeover_and_use_ordered_steering(cx: &mut TestAppContext) {
    let root = std::env::temp_dir().join(format!("ev-panel-{}", ev_client::new_input_id()));
    let server = Server::start(root.clone());
    let session = server
        .client
        .create(&ev_client::Create {
            id: ev_client::new_input_id(),
            blank: true,
            permissions: "ask".into(),
            ..Default::default()
        })
        .unwrap();
    let other = Client::new(server.client.endpoint().clone(), "other-cli");
    let mut request = super::tests::request();
    request.source.endpoint = "https://127.0.0.1:9/repo".into();
    server
        .client
        .mutate_git_source(&ev_protocol::SourceMutation::Create {
            source: request.source.clone(),
        })
        .unwrap();
    let view = panel(cx, &server, &session.id);
    for action in [
        Action::Attach(request),
        Action::Retry("stable".into()),
        Action::Cancel("stable".into()),
    ] {
        other.claim(&session.id).unwrap();
        view.update(cx, |v, _| v.steering.set_controller("other-cli".into()));
        let workspace = view.read_with(cx, |v, _| v.workspace_panel.clone());
        workspace.update(cx, |panel, cx| panel.run(action.clone(), cx));
        view.read_with(cx, |v, cx| {
            assert!(matches!(
                v.confirm,
                Some(super::super::composing::Confirm::Workspace(_))
            ));
            assert!(!v.workspace_panel.read(cx).busy);
        });
        // The first click cannot even reserve a destination or persist an intent.
        if matches!(action, Action::Attach(_)) {
            assert!(
                server
                    .client
                    .workspace_inspect(&session.id)
                    .unwrap()
                    .operation
                    .is_none()
            );
            assert!(!root.join("intent").exists());
        }
        workspace.update(cx, |panel, cx| panel.run(action, cx));
        settled(cx, &view);
        view.read_with(cx, |v, cx| {
            assert!(v.confirm.is_none());
            assert_eq!(v.steering.controller, "viewer");
            assert!(
                !v.workspace_panel
                    .read(cx)
                    .message
                    .contains("not controller")
            );
        });
    }
    let op = server
        .client
        .workspace_inspect(&session.id)
        .unwrap()
        .operation
        .unwrap();
    assert_eq!(op.request.operation, "stable");
    assert_eq!(op.phase, AttachmentPhase::Canceled);
    drop(view);
    drop(server);
    fs::remove_dir_all(root).unwrap();
}

#[gpui::test]
fn restarted_provisioning_resumes_same_id_through_panel_and_http(cx: &mut TestAppContext) {
    let root = std::env::temp_dir().join(format!("ev-resume-{}", ev_client::new_input_id()));
    fs::create_dir_all(root.join("config")).unwrap();
    let mut config = ev_session::Config::new(root.join("state/sessions"));
    config.user_home = root.join("home");
    config.config_directory = root.join("config");
    config.machine = Some(std::sync::Arc::new(|| "local".into()));
    let manager = ev_session::Manager::open(config).unwrap();
    let id = ev_client::new_input_id();
    let session = manager
        .create_blank(
            &id,
            vec![],
            ev_session::Settings {
                permissions: "ask".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let mut request = super::tests::request();
    request.source.endpoint = "https://127.0.0.1:9/repo".into();
    manager
        .git_sources()
        .unwrap()
        .mutate(
            ev_protocol::SourceMutation::Create {
                source: request.source.clone(),
            },
            true,
        )
        .unwrap();
    session.attachment_admit("viewer", request).unwrap();
    let last = session.events().last().unwrap().clone();
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    // Crash fixture: the Start append was synced but no worker survives restart.
    let mut event = last;
    event["seq"] = serde_json::json!(event["seq"].as_u64().unwrap() + 1);
    event["attachment"] = serde_json::json!({"action":"start","operation":"stable"});
    let mut journal = fs::OpenOptions::new()
        .append(true)
        .open(root.join(format!("state/sessions/{id}.jsonl")))
        .unwrap();
    writeln!(journal, "{event}").unwrap();
    journal.sync_all().unwrap();
    drop(journal);
    let server = Server::start(root.clone());
    let inspection = server.client.workspace_inspect(&id).unwrap();
    assert_eq!(
        inspection.operation.as_ref().unwrap().phase,
        AttachmentPhase::Provisioning
    );
    assert!(can_resume(inspection.operation.as_ref().unwrap()));
    let view = panel(cx, &server, &id);
    let workspace = view.read_with(cx, |v, _| v.workspace_panel.clone());
    workspace.update(cx, |panel, cx| {
        panel.run(Action::Retry("stable".into()), cx);
    });
    settled(cx, &view);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let op = server.client.volume_operation_get(&id, "stable").unwrap();
        assert_eq!(op.request.operation, "stable");
        if op.phase == AttachmentPhase::Failed {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "retry never scheduled the retained operation"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(server.client.list().unwrap().len(), 1);
    drop(view);
    drop(server);
    fs::remove_dir_all(root).unwrap();
}
