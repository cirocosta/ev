use super::*;
use crate::journal::AppendClass;
use crate::{Config, Input, Manager, Settings, new_id};
use ev_protocol::model::{Message, ToolCall};
use ev_provider::{Error, Progress, Provider, Request, Response};
use std::{collections::VecDeque, path::PathBuf, sync::Mutex};

/// Answers in order and keeps the instructions of each request.
struct Script(
    Mutex<VecDeque<std::result::Result<Response, Error>>>,
    Mutex<Vec<String>>,
);
impl Script {
    fn messages(messages: Vec<Message>) -> Self {
        Self(
            Mutex::new(
                messages
                    .into_iter()
                    .map(|message| {
                        Ok(Response {
                            message,
                            usage: Usage {
                                output_tokens: 3,
                                ..Default::default()
                            },
                            ..Default::default()
                        })
                    })
                    .collect(),
            ),
            Mutex::default(),
        )
    }
}
impl Provider for Script {
    fn model(&self) -> &'static str {
        "fixture"
    }
    fn complete(
        &self,
        request: &Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
        assert_eq!(request.tools, []);
        assert!(request.single_attempt);
        assert_eq!(request.max_output_tokens, Some(4096));
        assert!(
            request
                .messages
                .iter()
                .any(|message| message.text.starts_with("[harness diagram repair]"))
        );
        lock(&self.1).push(request.instructions.clone());
        lock(&self.0)
            .pop_front()
            .expect("unexpected repair request")
    }
}
struct Fixture {
    root: PathBuf,
    manager: Manager,
    session: Arc<Session>,
    settings: Settings,
    seq: u64,
}
impl Fixture {
    fn new(markdown: &str) -> Self {
        let root = std::env::temp_dir().join(format!("ev-diagrams-{}", new_id()));
        std::fs::create_dir(&root).unwrap();
        let mut config = Config::new(root.join("sessions"));
        config.user_home = root.clone();
        config.config_directory = root.join("home");
        let manager = Manager::open(config).unwrap();
        let settings = Settings {
            provider: "fixture".into(),
            model: "fixture".into(),
            permissions: "full-access".into(),
            ..Default::default()
        };
        let session = manager
            .create(
                &new_id(),
                root.to_str().unwrap(),
                vec![],
                settings.clone(),
                None,
            )
            .unwrap();
        let mut owner = lock(&session.inner);
        let input = Input {
            id: new_id(),
            text: "draw a diagram".into(),
            mode: "queue".into(),
            ..Default::default()
        };
        session
            .append(
                &mut owner,
                "input",
                "input",
                json!(input),
                AppendClass::Normal,
            )
            .unwrap();
        session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                json!({"id":new_id()}),
                AppendClass::Normal,
            )
            .unwrap();
        session
            .append(
                &mut owner,
                "message",
                "message",
                json!({"role":"user","input":input.id,"text":input.text}),
                AppendClass::Normal,
            )
            .unwrap();
        drop(owner);
        let seq = session
            .record_with_sequence(json!({"role":"assistant","text":markdown}))
            .unwrap();
        Self {
            root,
            manager,
            session,
            settings,
            seq,
        }
    }
    fn repair(&self, provider: &dyn Provider, markdown: &str) -> Result<Usage> {
        self.session.repair_diagrams(
            provider,
            ev_protocol::authority::ReplayTarget::Text,
            None,
            self.seq,
            markdown,
            &AtomicBool::new(false),
        )
    }
    fn outcomes(&self) -> Vec<serde_json::Value> {
        self.session
            .events()
            .into_iter()
            .filter(|event| text(event, "type") == "diagram.repair")
            .map(|event| event["diagram_repair"].clone())
            .collect()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.manager.shutdown();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn answer(text: &str) -> Message {
    Message {
        role: "assistant".into(),
        text: text.into(),
        ..Default::default()
    }
}
const INVALID: &str = "```svg\n<svg><unclosed>\n```";
const VALID: &str = "```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\"><rect width=\"10\" height=\"10\"/></svg>\n```";

#[test]
fn invalid_visual_records_tool_free_repair_and_exact_replacement_reference() {
    let fixture = Fixture::new(INVALID);
    let script = Script::messages(vec![answer(VALID)]);
    let usage = fixture.repair(&script, INVALID).unwrap();
    assert_eq!(usage.output_tokens, 3);
    let outcomes = fixture.outcomes();
    assert_eq!(outcomes.len(), 2);
    assert_eq!(outcomes[0]["status"], "requested");
    assert_eq!(outcomes[1]["status"], "corrected");
    let events = fixture.session.events();
    let replacement = events
        .iter()
        .find(|event| event["seq"] == outcomes[1]["replacement_seq"])
        .unwrap();
    assert_eq!(replacement["message"]["call"]["usage"]["output_tokens"], 3);
    assert_eq!(outcomes[0]["message_seq"], fixture.seq);
    let replacement = outcomes[1]["replacement_seq"].as_u64().unwrap();
    assert!(replacement > fixture.seq);
    assert!(
        fixture
            .session
            .events()
            .iter()
            .any(|event| event["seq"] == replacement && event["message"]["text"] == VALID)
    );
    // a repair offers no tool, so its prompt instructs about none; the
    // rules for visuals stay.
    let dispatched = lock(&script.1);
    let [instructions] = dispatched.as_slice() else {
        panic!("{} repair requests", dispatched.len());
    };
    let turn = fixture
        .session
        .request(&fixture.settings, &fixture.session.toolset());
    assert!(turn.instructions.contains("Code mode:"));
    assert!(!instructions.contains("Code mode:"), "{instructions}");
    for tool in &turn.tools {
        let named = format!("`{}`", tool.name);
        assert!(!instructions.contains(&named), "{named}: {instructions}");
    }
    assert!(instructions.contains("## Visual explanations"));
    assert!(fixture.session.events().iter().any(|event| {
        event["prompt"]["scope"] == "diagram" && event["prompt"]["instructions"] == **instructions
    }));
}
#[test]
fn unexpected_tool_calls_are_rejected_and_never_retained() {
    let fixture = Fixture::new(INVALID);
    let mut message = answer(VALID);
    message.tool_calls.push(ToolCall {
        id: "bad-call".into(),
        name: "shell".into(),
        arguments: json!({"command":"touch forbidden"}),
    });
    fixture
        .repair(&Script::messages(vec![message]), INVALID)
        .unwrap();
    assert_eq!(fixture.outcomes().last().unwrap()["status"], "stopped");
    assert!(
        fixture
            .session
            .events()
            .iter()
            .all(|event| event["message"]["tool_calls"].is_null())
    );
    assert!(!fixture.root.join("forbidden").exists());
}
#[test]
fn changed_invalid_replacements_stop_after_two_attempts() {
    let fixture = Fixture::new(INVALID);
    let script = Script::messages(vec![
        answer("```svg\n<svg><still-open>\n```"),
        answer("```svg\n<svg><also-open>\n```"),
    ]);
    let usage = fixture.repair(&script, INVALID).unwrap();
    assert_eq!(usage.output_tokens, 6);
    assert_eq!(fixture.outcomes().len(), 4);
    assert_eq!(fixture.outcomes().last().unwrap()["attempt"], 2);
    assert!(lock(&script.0).is_empty());
}
#[test]
fn valid_visual_and_cancelled_work_make_no_provider_calls() {
    let fixture = Fixture::new(VALID);
    let script = Script::messages(vec![]);
    fixture.repair(&script, VALID).unwrap();
    assert_eq!(fixture.outcomes(), [] as [serde_json::Value; 0]);
    fixture
        .session
        .repair_diagrams(
            &script,
            ev_protocol::authority::ReplayTarget::Text,
            None,
            fixture.seq,
            INVALID,
            &AtomicBool::new(true),
        )
        .unwrap();
    assert_eq!(fixture.outcomes(), [] as [serde_json::Value; 0]);
}
#[test]
fn stale_original_hash_is_rejected_before_model_and_partial_usage_is_preserved() {
    let fixture = Fixture::new(INVALID);
    assert!(
        fixture
            .repair(&Script::messages(vec![]), "```svg\n<different>\n```")
            .is_err()
    );
    let script = Script(
        Mutex::new(VecDeque::from([Err(Error::Partial {
            usage: Usage {
                output_tokens: 9,
                ..Default::default()
            },
            source: Box::new(Error::Transport("fixture failure".into())),
        })])),
        Mutex::default(),
    );
    let usage = fixture.repair(&script, INVALID).unwrap();
    assert_eq!(usage.output_tokens, 9);
    assert_eq!(fixture.outcomes().last().unwrap()["status"], "unavailable");
}

#[test]
fn stopped_batch_does_not_restart_on_a_new_answer_in_the_same_turn() {
    let fixture = Fixture::new(INVALID);
    fixture
        .repair(
            &Script::messages(vec![answer("No diagram replacement")]),
            INVALID,
        )
        .unwrap();
    assert_eq!(fixture.outcomes().last().unwrap()["status"], "stopped");
    let next = "```svg\n<svg><another-invalid>\n```";
    let seq = fixture
        .session
        .record_with_sequence(json!({"role":"assistant","text":next}))
        .unwrap();
    fixture
        .session
        .repair_diagrams(
            &Script::messages(vec![]),
            ev_protocol::authority::ReplayTarget::Text,
            None,
            seq,
            next,
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(fixture.outcomes().len(), 2);
}

#[test]
fn steering_cancels_a_blocked_repair_without_cancelling_the_main_turn() {
    struct Blocking(std::sync::mpsc::SyncSender<()>);
    impl Provider for Blocking {
        fn model(&self) -> &'static str {
            "blocked"
        }
        fn complete(
            &self,
            _: &Request,
            cancel: &AtomicBool,
            _: &mut dyn FnMut(Progress),
        ) -> std::result::Result<Response, Error> {
            self.0.send(()).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !cancel.load(Ordering::Acquire) {
                assert!(
                    std::time::Instant::now() < deadline,
                    "steering did not cancel repair"
                );
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            Err(Error::Cancelled)
        }
    }
    let fixture = Fixture::new(INVALID);
    let (entered, receive) = std::sync::mpsc::sync_channel(1);
    let main_cancel = AtomicBool::new(false);
    let latency = std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            fixture.session.repair_diagrams(
                &Blocking(entered),
                ev_protocol::authority::ReplayTarget::Text,
                None,
                fixture.seq,
                INVALID,
                &main_cancel,
            )
        });
        receive
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        let start = std::time::Instant::now();
        fixture
            .session
            .append(
                &mut lock(&fixture.session.inner),
                "input",
                "input",
                json!(Input {
                    id: new_id(),
                    text: "stop repairing and explain".into(),
                    mode: "steer".into(),
                    ..Default::default()
                }),
                AppendClass::Normal,
            )
            .unwrap();
        worker.join().unwrap().unwrap();
        start.elapsed()
    });
    assert!(!main_cancel.load(Ordering::Acquire));
    assert_eq!(fixture.outcomes().last().unwrap()["status"], "stopped");
    // the append's signal wakes the repair's watcher, not its recheck.
    assert!(
        latency < std::time::Duration::from_millis(100),
        "{latency:?}"
    );
}
