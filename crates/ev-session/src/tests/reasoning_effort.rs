//! These sessions capture the production Codex encoding without a service call.
use super::*;
use ev_provider::{ReasoningEffort, codex};

const SOL: &str = "gpt-6.2-sol";

#[derive(Clone, Default)]
struct Capture {
    requests: Arc<Mutex<Vec<Vec<u8>>>>,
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
        Ok(Response {
            message: Message {
                role: "assistant".into(),
                text: "done".into(),
                ..Message::default()
            },
            ..Response::default()
        })
    }

    fn compact(
        &self,
        _: &Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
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
                }),
                ..Message::default()
            },
            ..Response::default()
        })
    }
}

fn fixture() -> (Capture, PathBuf, Manager, Arc<Session>) {
    let capture = Capture::default();
    let (root, manager, session) = fixture_as(
        Arc::new(capture.clone()),
        Settings {
            provider: "codex".into(),
            model: SOL.into(),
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
    session.submit("client", input(prompt)).unwrap();
    done(session);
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
    configure(&session, SOL, "low");
    turn(&session, "after return to the supported model");

    let encoded = lock(&capture.requests);
    let requests: Vec<Value> = encoded
        .iter()
        .map(|bytes| serde_json::from_slice(bytes).unwrap())
        .collect();
    assert_eq!(requests.len(), 5);
    assert_eq!(requests[2]["reasoning"]["effort"], "high");
    assert_eq!(updates(&requests[2]), ["medium", "high", "high"]);
    assert_eq!(requests[3]["reasoning"]["effort"], "high");
    assert!(updates(&requests[3]).is_empty());
    assert_eq!(requests[4]["reasoning"]["effort"], "low");
    assert_eq!(updates(&requests[4]), ["medium", "high", "high", "low"]);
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
fn reasoning_effort_retires_only_after_a_durable_compaction() {
    let (capture, root, manager, session) = fixture();
    let compact = || {
        session
            .submit(
                "client",
                Input {
                    id: new_id(),
                    mode: "queue".into(),
                    compact: true,
                    ..Input::default()
                },
            )
            .unwrap();
        done(&session);
    };
    turn(&session, "first");
    configure(&session, "", "high");
    turn(&session, "second");
    capture.fail_compaction.store(true, Ordering::Release);
    compact();
    turn(&session, "keep the pin after failed compaction");
    capture.fail_compaction.store(false, Ordering::Release);
    compact();
    turn(&session, "start a new pin");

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
