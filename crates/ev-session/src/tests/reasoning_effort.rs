//! These sessions capture the production Codex encoding without a service call.
use super::*;
use ev_provider::{ReasoningEffort, codex};

const SOL: &str = "gpt-6.2-sol";

#[derive(Clone, Default)]
struct Capture {
    requests: Arc<Mutex<Vec<Vec<u8>>>>,
    compactions: Arc<Mutex<Vec<Vec<u8>>>>,
    replies: Arc<Mutex<VecDeque<&'static str>>>,
    context_limit: Arc<AtomicBool>,
    fail_compaction: Arc<AtomicBool>,
}

struct Adapter {
    codex: codex::Codex,
    capture: Capture,
}

impl RuntimeFactory for Capture {
    fn provider(&self, settings: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(Adapter {
            codex: codex::Codex::new(codex::Config {
                model: settings.model.clone(),
                effort: settings.effort.clone(),
                home: PathBuf::from("/nonexistent"),
                codex_home: PathBuf::from("/nonexistent"),
                version: "test".into(),
            })?,
            capture: self.clone(),
        }))
    }
}

impl Provider for Adapter {
    fn supports_native_replay(&self) -> bool {
        self.codex.supports_native_replay()
    }

    fn model(&self) -> &str {
        self.codex.model()
    }

    fn history_effort(&self) -> Option<ReasoningEffort> {
        self.codex.history_effort()
    }

    fn complete(
        &self,
        request: &Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
        let encoded = self.codex.encode(request, false)?;
        assert_eq!(serde_json::to_vec(&self.codex.body(request)?)?, encoded);
        lock(&self.capture.requests).push(encoded);
        if self.capture.context_limit.swap(false, Ordering::AcqRel) {
            return Err(Error::ContextLimit("fixture context limit".into()));
        }
        let text = lock(&self.capture.replies).pop_front().unwrap_or("done");
        Ok(Response {
            message: Message {
                role: "assistant".into(),
                text: text.into(),
                ..Message::default()
            },
            ..Response::default()
        })
    }

    fn compact(
        &self,
        request: &Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
        let encoded = self.codex.encode(request, true)?;
        lock(&self.capture.compactions).push(encoded);
        if self.capture.fail_compaction.load(Ordering::Acquire) {
            return Err(Error::Protocol("fixture compaction failure".into()));
        }
        Ok(Response {
            message: Message {
                role: "assistant".into(),
                replay: Some(ev_provider::Replay {
                    provider: "codex".into(),
                    model: self.model().into(),
                    items: vec![json!({"type":"compaction","encrypted_content":"checkpoint"})],
                    ..Default::default()
                }),
                ..Message::default()
            },
            ..Response::default()
        })
    }
}

fn fixture() -> (Capture, PathBuf, Manager, Arc<Session>) {
    fixture_for(SOL)
}

fn fixture_for(model: &str) -> (Capture, PathBuf, Manager, Arc<Session>) {
    let capture = Capture::default();
    let (root, manager, session) = fixture_as(
        Arc::new(capture.clone()),
        Settings {
            provider: "codex".into(),
            model: model.into(),
            effort: "medium".into(),
            ..settings_for_test()
        },
    );
    (capture, root, manager, session)
}

fn configure(session: &Session, model: &str, effort: &str) {
    session
        .configure(
            "client",
            ev_protocol::Change {
                model: model.into(),
                effort: effort.into(),
                ..ev_protocol::Change::default()
            },
        )
        .unwrap();
}

fn turn(session: &Arc<Session>, prompt: &str) {
    let request = input(prompt);
    let id = request.id.clone();
    session.submit("client", request).unwrap();
    let end = wait_for_input_turn(session, &id);
    assert_eq!(end["turn_end"]["status"], "done", "{end}");
}

fn updates(request: &Value) -> Vec<&str> {
    request["input"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["type"] == "configuration_update")
        .map(|item| item["reasoning"]["effort"].as_str().unwrap())
        .collect()
}

#[test]
fn reasoning_effort_changes_append_to_the_exact_request_prefix() {
    let (capture, root, manager, session) = fixture();
    turn(&session, "first message");
    configure(&session, "", "high");
    turn(&session, "second message");
    turn(&session, "third message");
    configure(&session, "", "low");
    turn(&session, "fourth message");

    let encoded = lock(&capture.requests);
    assert_eq!(encoded.len(), 4);
    let requests: Vec<Value> = encoded
        .iter()
        .map(|bytes| serde_json::from_slice(bytes).unwrap())
        .collect();
    let expected: [&[&str]; 4] = [
        &["medium"],
        &["medium", "high"],
        &["medium", "high"],
        &["medium", "high", "low"],
    ];
    for (body, expected) in requests.iter().zip(expected) {
        assert_eq!(body["reasoning"]["effort"], "medium");
        assert_eq!(updates(body), expected);
    }
    for (pair, bodies) in encoded.windows(2).zip(requests.windows(2)) {
        let input = bodies[0]["input"].as_array().unwrap();
        assert!(bodies[1]["input"].as_array().unwrap().starts_with(input));
        let tag = b"\"input\":[";
        let begin = pair[0]
            .windows(tag.len())
            .position(|bytes| bytes == tag)
            .unwrap()
            + tag.len()
            - 1;
        let end = begin + serde_json::to_vec(input).unwrap().len() - 1;
        assert_eq!(pair[0][..end], pair[1][..end]);
        assert_eq!((pair[0][end], pair[1][end]), (b']', b','));
        let envelope = |body: &Value| {
            let mut copy = body.clone();
            copy["input"] = Value::Null;
            copy
        };
        assert_eq!(envelope(&bodies[0]), envelope(&bodies[1]));
    }
    let count = |kind: &str| {
        session
            .events()
            .iter()
            .filter(|event| event["type"] == kind)
            .count()
    };
    assert_eq!(count("message"), 8);
    assert_eq!(count("reasoning.effort"), 3);
    drop(encoded);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn reasoning_effort_resume_and_model_switch_keep_durable_milestones() {
    let (capture, root, manager, session) = fixture();
    let id = text(&session.info(), "id").to_owned();
    turn(&session, "before switch");
    configure(&session, "", "high");
    turn(&session, "changed");
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);

    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(capture.clone()));
    let manager = Manager::open(config).unwrap();
    let session = manager.get(&id).unwrap();
    turn(&session, "after resume with unchanged selection");
    configure(&session, "gpt-6-luna", "");
    turn(&session, "unsupported in-history update");
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(capture.clone()));
    let manager = Manager::open(config).unwrap();
    let session = manager.get(&id).unwrap();
    configure(&session, SOL, "low");
    turn(&session, "after return to the supported model");

    let encoded = lock(&capture.requests);
    let requests: Vec<Value> = encoded
        .iter()
        .map(|bytes| serde_json::from_slice(bytes).unwrap())
        .collect();
    assert_eq!(requests.len(), 5);
    let mut before = requests[1].clone();
    let mut resumed = requests[2].clone();
    let before_input = before["input"].take();
    let resumed_input = resumed["input"].take();
    assert_eq!(before, resumed, "resumption changed the request envelope");
    assert!(
        resumed_input
            .as_array()
            .unwrap()
            .starts_with(before_input.as_array().unwrap()),
        "resumption changed the request prefix"
    );
    assert_eq!(updates(&requests[2]), ["medium", "high"]);
    assert_eq!(requests[3]["reasoning"]["effort"], "high");
    assert_eq!(updates(&requests[3]), [] as [&str; 0]);
    assert_eq!(requests[4]["reasoning"]["effort"], "low");
    assert_eq!(updates(&requests[4]), ["medium", "high", "low"]);
    assert!(
        requests
            .iter()
            .all(|request| request["prompt_cache_key"] == requests[0]["prompt_cache_key"])
    );
    drop(encoded);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn terra_preserves_the_cached_prefix_on_resume_and_fork() {
    let (capture, root, manager, session) = fixture_for("gpt-6.1-terra");
    let id = text(&session.info(), "id").to_owned();
    turn(&session, "first");
    configure(&session, "", "high");
    turn(&session, "second");
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(capture.clone()));
    let manager = Manager::open(config).unwrap();
    let session = manager.get(&id).unwrap();
    turn(&session, "third");
    let boundary = session
        .events()
        .into_iter()
        .rev()
        .find(|event| event["type"] == "message")
        .unwrap()["seq"]
        .as_u64()
        .unwrap();
    let fork = manager.fork(&id, &new_id(), boundary).unwrap();
    turn(&fork, "independent branch");
    let requests = lock(&capture.requests);
    let before: Value = serde_json::from_slice(&requests[1]).unwrap();
    let after: Value = serde_json::from_slice(&requests[2]).unwrap();
    assert_eq!(before["reasoning"], after["reasoning"]);
    assert!(
        after["input"]
            .as_array()
            .unwrap()
            .starts_with(before["input"].as_array().unwrap())
    );
    assert_eq!(updates(&after), ["medium", "high"]);
    let branch: Value = serde_json::from_slice(&requests[3]).unwrap();
    assert_eq!(branch["reasoning"], after["reasoning"]);
    assert_eq!(branch["prompt_cache_key"], after["prompt_cache_key"]);
    assert!(
        branch["input"]
            .as_array()
            .unwrap()
            .starts_with(after["input"].as_array().unwrap())
    );
    assert_eq!(updates(&branch), ["medium", "high"]);
    drop(requests);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn reasoning_effort_retires_only_after_a_durable_compaction() {
    let (capture, root, manager, session) = fixture();
    let compact = |status: &str| {
        let id = new_id();
        session
            .submit(
                "client",
                Input {
                    id: id.clone(),
                    mode: "queue".into(),
                    compact: true,
                    ..Input::default()
                },
            )
            .unwrap();
        let end = wait_for_input_turn(&session, &id);
        assert_eq!(end["turn_end"]["status"], status, "{end}");
        if status == "error" {
            assert!(text(&end["turn_end"], "error").contains("fixture compaction failure"));
        }
        let checkpoints = session
            .events()
            .iter()
            .rev()
            .skip_while(|event| event["seq"] != end["seq"])
            .take_while(|event| event["type"] != "turn.start")
            .filter(|event| event["type"] == "compact")
            .count();
        assert_eq!(checkpoints, usize::from(status == "done"));
    };
    turn(&session, "first");
    turn(&session, "second");
    capture.fail_compaction.store(true, Ordering::Release);
    configure(&session, "gpt-6.2-astra", "max");
    compact("error");
    configure(&session, SOL, "high");
    compact("error");
    turn(&session, "keep the pin after failed compaction");
    capture.fail_compaction.store(false, Ordering::Release);
    compact("done");
    turn(&session, "start a new pin");

    let compactions = lock(&capture.compactions);
    assert_eq!(compactions.len(), 3);
    let expected = [("gpt-6.2-astra", "max"), (SOL, "medium"), (SOL, "medium")];
    for (encoded, (model, effort)) in compactions.iter().zip(expected) {
        let wire: Value = serde_json::from_slice(encoded).unwrap();
        assert_eq!(wire["model"], model);
        assert_eq!(wire["reasoning"]["effort"], effort);
        assert_eq!(updates(&wire), ["medium"]);
        assert_eq!(
            wire["input"].as_array().unwrap().last().unwrap()["type"],
            "compaction_trigger"
        );
    }
    drop(compactions);
    let encoded = lock(&capture.requests);
    let before: Value = serde_json::from_slice(&encoded[2]).unwrap();
    let after: Value = serde_json::from_slice(&encoded[3]).unwrap();
    assert_eq!(before["reasoning"]["effort"], "medium");
    assert_eq!(updates(&before), ["medium", "high"]);
    assert_eq!(after["reasoning"]["effort"], "high");
    assert_eq!(updates(&after), ["high"]);
    assert_eq!(
        session
            .events()
            .iter()
            .filter(|event| event["type"] == "reasoning.effort")
            .count(),
        3
    );
    drop(encoded);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn reasoning_effort_diagram_repair_follows_the_request_generation() {
    let (capture, root, manager, session) = fixture();
    let diagram = "```svg\n<svg><unclosed>\n```";
    let corrected = "```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\"><rect width=\"10\" height=\"10\"/></svg>\n```";
    turn(&session, "first");
    configure(&session, "", "high");
    lock(&capture.replies).extend([diagram, corrected]);
    turn(&session, "repair a diagram before compaction");
    capture.context_limit.store(true, Ordering::Release);
    lock(&capture.replies).extend([diagram, corrected]);
    turn(&session, "repair after context-limit recovery");

    let encoded = lock(&capture.requests);
    let requests: Vec<Value> = encoded
        .iter()
        .map(|bytes| serde_json::from_slice(bytes).unwrap())
        .collect();
    assert_eq!(requests.len(), 6);
    for (index, envelope, markers) in [
        (2, "medium", ["medium", "high"].as_slice()),
        (5, "high", &[]),
    ] {
        let repair = &requests[index];
        let ordinary = &requests[index - 1];
        assert_eq!(ordinary["reasoning"]["effort"], envelope);
        assert_eq!(repair["reasoning"], ordinary["reasoning"]);
        assert_eq!(repair["max_output_tokens"], 4096);
        assert_eq!(updates(repair), markers);
    }
    assert_eq!(lock(&capture.compactions).len(), 1);
    drop(encoded);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
