use ev_protocol::{
    Goal, Input, Settings, Verdict,
    model::{Message, ToolCall},
};
use ev_provider::{Error, Progress, Provider, Request, Response};
use ev_session::{Config, GoalAuditor, Manager, RuntimeFactory, Session};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone)]
struct Script(Arc<Mutex<VecDeque<Message>>>);
impl Provider for Script {
    fn model(&self) -> &'static str {
        "fixture"
    }
    fn complete(
        &self,
        _: &Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> Result<Response, Error> {
        Ok(Response {
            message: self
                .0
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Message {
                    role: "assistant".into(),
                    text: "done".into(),
                    ..Message::default()
                }),
            ..Response::default()
        })
    }
}
impl RuntimeFactory for Script {
    fn provider(&self, _: &Settings) -> Result<Box<dyn Provider>, Error> {
        Ok(Box::new(self.clone()))
    }
}
fn root() -> PathBuf {
    // parallel tests can read the same clock value on macOS.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!(
        "ev-owner-review-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir(&root).unwrap();
    root
}
fn config(root: &std::path::Path, script: Script) -> Config {
    let mut config = Config::new(root.join("sessions"));
    config.runtime = Some(Arc::new(script));
    config.user_home = root.into();
    config.config_directory = root.join("home");
    config
}
fn create(manager: &Manager, root: &std::path::Path) -> Arc<Session> {
    let session = manager
        .create(
            &"a".repeat(32),
            root.to_str().unwrap(),
            vec!["PATH=/usr/bin:/bin".into()],
            Settings {
                provider: "fixture".into(),
                model: "fixture".into(),
                permissions: "full-access".into(),
                ..Settings::default()
            },
            None,
        )
        .unwrap();
    session.claim("review").unwrap();
    session
}
fn wait(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !condition() {
        assert!(Instant::now() < deadline, "runtime did not settle");
        thread::sleep(Duration::from_millis(5));
    }
}
#[test]
fn closing_loaded_session_reaps_retained_shell_owners() {
    let root = root();
    let script = Script(Arc::new(Mutex::new(
        vec![Message {
            role: "assistant".into(),
            tool_calls: vec![ToolCall {
                id: "background".into(),
                name: "shell".into(),
                arguments: json!({"action":"run","command":"sleep 30","yield_ms":0}),
            }],
            ..Message::default()
        }]
        .into(),
    )));
    let manager = Manager::open(config(&root, script)).unwrap();
    let session = create(&manager, &root);
    session
        .submit(
            "review",
            Input {
                id: "b".repeat(32),
                text: "start background task".into(),
                mode: "queue".into(),
                ..Input::default()
            },
        )
        .unwrap();
    wait(|| session.info()["ended"].is_object());
    assert!(session.shells().iter().any(|shell| shell.running));
    session.close("review").unwrap();
    let retained = session.shells();
    manager.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
    assert!(
        retained.iter().all(|shell| !shell.running),
        "closed session retained a running process group"
    );
}
struct PanicAudit(Arc<AtomicBool>);
impl GoalAuditor for PanicAudit {
    fn audit(&self, _: &[Value], _: &Goal, _: &AtomicBool) -> ev_session::Result<Verdict> {
        self.0.store(true, Ordering::Release);
        panic!("injected auditor panic")
    }
}
#[test]
fn auditor_panic_cannot_leave_worker_liveness_claimed() {
    let root = root();
    let entered = Arc::new(AtomicBool::new(false));
    let mut config = config(&root, Script(Arc::default()));
    config.auditor = Some(Arc::new(PanicAudit(entered.clone())));
    let manager = Manager::open(config).unwrap();
    let session = create(&manager, &root);
    session
        .goal(
            "review",
            json!({"id":ev_session::new_id(),"action":"set","objective":"complete fixture"}),
        )
        .unwrap();
    wait(|| entered.load(Ordering::Acquire));
    let closing = session.clone();
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let result = closing.close("review");
        let _ = sender.send(result);
    });
    receiver
        .recv_timeout(Duration::from_secs(2))
        .expect("auditor panic stranded the runtime cancellation owner")
        .unwrap();
    manager.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

struct ReadGate {
    started: std::sync::atomic::AtomicUsize,
    active: std::sync::atomic::AtomicUsize,
    maximum: std::sync::atomic::AtomicUsize,
    release: AtomicBool,
}
impl ev_tools::ToolExtension for ReadGate {
    fn specs(&self) -> Vec<ev_protocol::model::ToolSpec> {
        vec![ev_protocol::model::ToolSpec {
            name: "fixture_read".into(),
            description: "blocking read fixture".into(),
            parameters: json!({"type":"object"}),
        }]
    }
    fn effect(&self, call: &ToolCall) -> Option<ev_tools::Result<Option<String>>> {
        (call.name == "fixture_read").then_some(Ok(None))
    }
    fn read_policy(&self, call: &ToolCall) -> Option<ev_tools::ReadPolicy> {
        (call.name == "fixture_read").then_some(ev_tools::ReadPolicy::Independent)
    }
    fn execute(&self, call: &ToolCall, cancel: &AtomicBool) -> Option<ev_tools::ToolResult> {
        if call.name != "fixture_read" {
            return None;
        }
        self.started.fetch_add(1, Ordering::AcqRel);
        let active = self.active.fetch_add(1, Ordering::AcqRel) + 1;
        self.maximum.fetch_max(active, Ordering::AcqRel);
        while !self.release.load(Ordering::Acquire) && !cancel.load(Ordering::Acquire) {
            thread::sleep(Duration::from_millis(2));
        }
        self.active.fetch_sub(1, Ordering::AcqRel);
        Some(ev_tools::ToolResult::text("read completed"))
    }
}
#[test]
fn parallel_read_admission_is_bounded_and_steering_retires_unstarted_calls() {
    let root = root();
    let calls = (0..12)
        .map(|index| ToolCall {
            id: format!("read-{index}"),
            name: "fixture_read".into(),
            arguments: json!({}),
        })
        .collect();
    let script = Script(Arc::new(Mutex::new(
        vec![Message {
            role: "assistant".into(),
            tool_calls: calls,
            ..Message::default()
        }]
        .into(),
    )));
    let gate = Arc::new(ReadGate {
        started: std::sync::atomic::AtomicUsize::new(0),
        active: std::sync::atomic::AtomicUsize::new(0),
        maximum: std::sync::atomic::AtomicUsize::new(0),
        release: AtomicBool::new(false),
    });
    let mut config = config(&root, script);
    let extension = gate.clone();
    config.tool_extensions = Some(Arc::new(move |_| vec![extension.clone()]));
    let manager = Manager::open(config).unwrap();
    let session = create(&manager, &root);
    session
        .submit(
            "review",
            Input {
                id: "b".repeat(32),
                text: "read".into(),
                mode: "queue".into(),
                ..Input::default()
            },
        )
        .unwrap();
    wait(|| gate.started.load(Ordering::Acquire) >= 4);
    thread::sleep(Duration::from_millis(50));
    let admitted = gate.started.load(Ordering::Acquire);
    session
        .submit(
            "review",
            Input {
                id: "c".repeat(32),
                text: "new direction".into(),
                mode: "steer".into(),
                ..Input::default()
            },
        )
        .unwrap();
    gate.release.store(true, Ordering::Release);
    wait(|| session.info()["ended"].is_object());
    let events = session.events();
    let skipped = events
        .iter()
        .filter(|event| event["message"]["skipped"] == true)
        .count();
    manager.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
    assert_eq!(admitted, 4);
    assert_eq!(gate.maximum.load(Ordering::Acquire), 4);
    assert_eq!(gate.started.load(Ordering::Acquire), 4);
    assert_eq!(skipped, 8);
}
