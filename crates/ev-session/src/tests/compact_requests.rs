//! A compaction request runs one compaction and asks the model nothing.
use super::*;

fn compact_request() -> Input {
    Input {
        id: new_id(),
        mode: "queue".into(),
        compact: true,
        ..Input::default()
    }
}

fn count(session: &Session, kind: &str) -> usize {
    session
        .events()
        .iter()
        .filter(|e| text(e, "type") == kind)
        .count()
}

/// Wait until `turns` turns have ended and the session is idle.
fn ended(session: &Session, turns: usize) {
    wait(|| count(session, "turn.end") >= turns && text(&session.info(), "status") == "idle");
}

/// Run `turns` ordinary turns, each a question and an answer.
fn converse(session: &Arc<Session>, turns: usize) {
    converse_from(session, 1, turns);
}

/// Run ordinary turns `first..=last` of the session.
fn converse_from(session: &Arc<Session>, first: usize, last: usize) {
    for turn in first..=last {
        session
            .submit("client", input(&format!("question {turn}")))
            .unwrap();
        ended(session, turn);
    }
}

fn append_fixture_checkpoint(session: &Session, start: usize) {
    append_event(
        session,
        "compact",
        "compact",
        json!({"start":start,"replay":{"provider":"codex","model":"test-model","items":[{"type":"compaction","encrypted_content":"checkpoint-marker"}]}}),
    );
}

fn last_turn_end(session: &Session) -> Value {
    session
        .events()
        .iter()
        .rev()
        .find(|e| text(e, "type") == "turn.end")
        .unwrap()["turn_end"]
        .clone()
}

fn reasoning_reply(text: &str, reasoning: &str) -> Message {
    Message {
        role: "assistant".into(),
        text: text.into(),
        replay: Some(ev_protocol::model::Replay {
            provider: "router".into(),
            model: "test-model".into(),
            items: vec![json!({"reasoning_content":reasoning})],
            ..Default::default()
        }),
        ..Message::default()
    }
}

fn chat_fixture(script: &Script) -> (PathBuf, Manager, Arc<Session>) {
    fixture_as(
        Arc::new(script.clone()),
        Settings {
            provider: "router".into(),
            ..settings_for_test()
        },
    )
}

struct CheckpointFactory {
    factory: Arc<ev_provider::Factory>,
    requests: Arc<Mutex<Vec<Value>>>,
    compact_next: AtomicBool,
    reject_next: AtomicBool,
    unsupported_next: AtomicBool,
    hold_compact: Arc<Mutex<Option<std::sync::mpsc::Receiver<()>>>>,
}
impl RuntimeFactory for CheckpointFactory {
    fn provider(&self, settings: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(CheckpointWire {
            codex: codex_encoder(&self.factory, settings)?,
            requests: self.requests.clone(),
            automatic: self.compact_next.swap(false, Ordering::AcqRel),
            reject: AtomicBool::new(self.reject_next.swap(false, Ordering::AcqRel)),
            unsupported: self.unsupported_next.swap(false, Ordering::AcqRel),
            hold_compact: self.hold_compact.clone(),
        }))
    }
}

fn codex_encoder(
    factory: &ev_provider::Factory,
    settings: &Settings,
) -> std::result::Result<ev_provider::codex::Codex, Error> {
    let resolved = factory.provider(&settings.provider, &settings.model, &settings.effort)?;
    ev_provider::codex::Codex::new(ev_provider::codex::Config {
        model: resolved.model().into(),
        effort: settings.effort.clone(),
        home: factory.home.clone(),
        codex_home: factory.codex_home.clone(),
        version: factory.version.clone(),
    })
}

/// Exercise the wire encoder with the resolved model and synthetic replies.
struct CheckpointWire {
    codex: ev_provider::codex::Codex,
    requests: Arc<Mutex<Vec<Value>>>,
    automatic: bool,
    reject: AtomicBool,
    unsupported: bool,
    hold_compact: Arc<Mutex<Option<std::sync::mpsc::Receiver<()>>>>,
}
impl Provider for CheckpointWire {
    fn supports_native_replay(&self) -> bool {
        true
    }
    fn model(&self) -> &str {
        self.codex.model()
    }
    fn supports_commentary_phase(&self) -> bool {
        self.codex.supports_commentary_phase()
    }
    fn context_budget(&self) -> Option<(usize, usize)> {
        Some((1 << 20, if self.automatic { 1 } else { 900_000 }))
    }
    fn complete(
        &self,
        request: &Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
        lock(&self.requests).push(serde_json::from_slice(&self.codex.encode(request, false)?)?);
        if self.reject.swap(false, Ordering::AcqRel) {
            return Err(Error::ContextLimit("fixture context limit".into()));
        }
        Ok(Response {
            message: Message {
                role: "assistant".into(),
                text: "answer".into(),
                replay: Some(ev_protocol::model::Replay {
                    provider: "codex-output".into(),
                    model: self.model().into(),
                    items: vec![json!({
                        "type":"message","role":"assistant",
                        "content":[{"type":"output_text","text":"answer"}],
                    })],
                    ..Default::default()
                }),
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
        let hold = lock(&self.hold_compact).take();
        lock(&self.requests).push(serde_json::from_slice(&self.codex.encode(request, true)?)?);
        if self.unsupported {
            return Err(Error::CompactionUnsupported);
        }
        if let Some(release) = hold {
            release
                .recv_timeout(Duration::from_secs(5))
                .map_err(|error| Error::Protocol(error.to_string()))?;
        }
        Ok(Response {
            message: Message {
                role: "assistant".into(),
                replay: Some(ev_protocol::model::Replay {
                    provider: "codex".into(),
                    model: self.model().into(),
                    items: vec![json!({"type":"compaction","encrypted_content":"opaque-fixture"})],
                    ..Default::default()
                }),
                ..Message::default()
            },
            ..Response::default()
        })
    }
}

fn set_codex_models(factory: &ev_provider::Factory, models: Vec<String>) {
    let store = factory.store();
    let (mut config, revision) = store.config().unwrap();
    config
        .connections
        .iter_mut()
        .find(|connection| connection.id == "codex")
        .unwrap()
        .models = models;
    store.save(&revision, config).unwrap();
}

fn checkpoint_config(root: &Path) -> (Config, Arc<CheckpointFactory>) {
    let mut config = private_config(root.join("sessions"));
    set_codex_models(&config.provider, Vec::new());
    let capture = Arc::new(CheckpointFactory {
        factory: config.provider.clone(),
        requests: Arc::default(),
        compact_next: AtomicBool::new(false),
        reject_next: AtomicBool::new(false),
        unsupported_next: AtomicBool::new(false),
        hold_compact: Arc::default(),
    });
    config.runtime = Some(capture.clone());
    (config, capture)
}

fn inherited_volume(manager: &Manager, id: &str) -> Arc<Session> {
    manager
        .create_volumes(
            json!({"id":id,"settings":{"provider":"codex","permissions":"full-access"}}),
            Vec::new(),
            false,
            &tokio_util::sync::CancellationToken::new(),
            &|_| {},
        )
        .unwrap()
}

#[test]
fn reactive_compaction_omits_the_tool_preamble() {
    let root = std::env::temp_dir().join(format!("ev-preamble-compaction-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let (config, capture) = checkpoint_config(&root);
    let manager = Manager::open(config).unwrap();
    let session = inherited_volume(&manager, &new_id());
    converse(&session, 2);
    capture.reject_next.store(true, Ordering::Release);
    converse_from(&session, 3, 3);
    assert_eq!(last_turn_end(&session)["status"], "done");
    let requests = lock(&capture.requests);
    assert_eq!(requests.len(), 5);
    let has_preamble =
        |request| text(request, "instructions").contains("write a short commentary preamble");
    assert!(has_preamble(&requests[2]));
    assert!(!has_preamble(&requests[3]));
    assert!(has_preamble(&requests[4]));
    drop(requests);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn unsupported_native_compaction_keeps_its_opaque_checkpoint() {
    let root = std::env::temp_dir().join(format!("ev-native-contract-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let (config, capture) = checkpoint_config(&root);
    let manager = Manager::open(config).unwrap();
    let session = inherited_volume(&manager, &new_id());
    converse(&session, 3);
    session.submit("client", compact_request()).unwrap();
    ended(&session, 4);
    assert_eq!(last_turn_end(&session)["status"], "done");
    converse_from(&session, 5, 5);
    let before = lock(&capture.requests).len();
    capture.unsupported_next.store(true, Ordering::Release);
    session.submit("client", compact_request()).unwrap();
    ended(&session, 6);
    let end = last_turn_end(&session);
    assert_eq!(end["status"], "error", "{end}");
    assert!(
        text(&end, "error").contains("cannot summarize an opaque native checkpoint"),
        "{end}"
    );
    assert_eq!(count(&session, "compact"), 1);
    assert_eq!(
        lock(&capture.requests).len(),
        before + 1,
        "no text completion after the unsupported native attempt"
    );
    converse_from(&session, 7, 7);
    assert!(
        lock(&capture.requests).last().unwrap()["input"]
            .to_string()
            .contains("opaque-fixture")
    );
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn volume_checkpoint_follows_the_effective_model_across_reopen() {
    let root = std::env::temp_dir().join(format!("ev-effective-compaction-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let (config, capture) = checkpoint_config(&root);
    let default_provider = config.provider.provider("codex", "", "low").unwrap();
    let default_model = default_provider.model();
    let last_request = || lock(&capture.requests).last().unwrap().clone();
    let manager = Manager::open(config.clone()).unwrap();
    let id = new_id();
    let session = inherited_volume(&manager, &id);
    assert_eq!(lock(&session.inner).state.view.session.settings.model, "");
    session
        .configure(
            "client",
            Change {
                effort: "high".into(),
                ..Change::default()
            },
        )
        .unwrap();
    converse(&session, 3);
    let notice = session
        .events()
        .iter()
        .find_map(|event| {
            event["turn_start"]["notice"]
                .as_str()
                .filter(|notice| !notice.is_empty())
                .map(str::to_owned)
        })
        .unwrap();
    capture.compact_next.store(true, Ordering::Release);
    converse_from(&session, 4, 4);
    assert_eq!(count(&session, "compact"), 1);

    let expect_checkpoint = |request: &Value| {
        assert_eq!(request["model"], default_model);
        let input = request["input"].to_string();
        assert!(input.contains("opaque-fixture"), "{input}");
        assert!(!input.contains("question 1"), "{input}");
    };
    let request = last_request();
    expect_checkpoint(&request);
    assert!(request["input"].to_string().contains("question 4"));
    assert!(text(&request, "instructions").contains(&notice));

    session.submit("client", compact_request()).unwrap();
    ended(&session, 5);
    assert_eq!(count(&session, "compact"), 2);
    let request = last_request();
    expect_checkpoint(&request);
    assert!(request["input"].to_string().contains("compaction_trigger"));
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);

    let manager = Manager::open(config).unwrap();
    let session = manager.get(&id).unwrap();
    assert_eq!(lock(&session.inner).state.view.session.settings.model, "");
    converse_from(&session, 6, 6);
    let request = last_request();
    expect_checkpoint(&request);
    assert!(text(&request, "instructions").contains(&notice));

    set_codex_models(&capture.factory, vec!["alternate-fixture".into()]);
    converse_from(&session, 7, 7);
    let request = last_request();
    assert_eq!(request["model"], "alternate-fixture");
    assert_eq!(lock(&session.inner).state.view.session.settings.model, "");
    let input = request["input"].to_string();
    assert!(input.contains("question 1"), "{input}");
    assert!(!input.contains("opaque-fixture"), "{input}");
    assert!(!text(&request, "instructions").contains(&notice));

    session
        .configure(
            "client",
            Change {
                model: default_model.into(),
                ..Change::default()
            },
        )
        .unwrap();
    converse_from(&session, 8, 8);
    expect_checkpoint(&last_request());
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

fn context_page(session: &Arc<Session>, section: &str, after: usize) -> Value {
    let result = session.session_tool(
        &ToolCall {
            name: "session_context".into(),
            arguments: json!({"section":section,"after":after,"limit":1}),
            ..ToolCall::default()
        },
        &[],
        &AtomicBool::new(false),
    );
    assert!(!result.failed, "{}", result.text);
    serde_json::from_str(&result.text).unwrap()
}

fn assert_context_matches_wire(
    session: &Arc<Session>,
    factory: &ev_provider::Factory,
    expected_capture: &Value,
    checkpoint: bool,
) {
    let mut settings = lock(&session.inner).state.view.session.settings.clone();
    let encoder = codex_encoder(factory, &settings).unwrap();
    settings.model = encoder.model().into();
    let request = session.request(&settings, &session.toolset());
    let wire: Value = serde_json::from_slice(&encoder.encode(&request, false).unwrap()).unwrap();
    let input = wire["input"].as_array().unwrap();
    let overview = context_page(session, "overview", 0);
    let projection =
        json!({"source":"provider_configuration","provider":"codex","model":encoder.model()});
    assert_eq!(overview["projection"], projection);
    assert_eq!(overview["capture"], expected_capture["capture"]);
    assert_eq!(overview["messages"], input.len(), "{overview}");
    assert_eq!(overview["opaque_checkpoint"], checkpoint);
    assert_eq!(input[0]["type"] == "compaction", checkpoint);
    for (index, wire) in input.iter().enumerate() {
        let page = context_page(session, "messages", index);
        assert_eq!(page["projection"], projection);
        assert_eq!(page["total"], input.len());
        assert_eq!(page["next_after"], index + 1);
        assert_eq!(page["has_more"], index + 1 < input.len());
        let message = &page["messages"][0];
        let (origin, role) = if wire["type"] == "compaction" {
            assert_eq!(message["text"], "");
            assert!(!page.to_string().contains("opaque-fixture"));
            ("opaque_checkpoint", "assistant")
        } else {
            assert_eq!(message["text"], wire["content"][0]["text"]);
            match text(wire, "role") {
                "user" => ("human", "user"),
                "assistant" => ("assistant", "assistant"),
                role => panic!("unexpected fixture role {role}"),
            }
        };
        assert_eq!(message["index"], index);
        assert_eq!(message["role"], role);
        assert_eq!(message["origin"], origin);
    }
}

#[test]
fn context_inspector_matches_the_inherited_volume_after_reopen() {
    let root = std::env::temp_dir().join(format!("ev-context-inspector-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let (mut config, _) = checkpoint_config(&root);
    let manager = Manager::open(config.clone()).unwrap();
    let id = new_id();
    let session = inherited_volume(&manager, &id);
    converse(&session, 3);
    session.submit("client", compact_request()).unwrap();
    ended(&session, 4);
    assert_eq!(count(&session, "compact"), 1);
    let embedded = context_page(&session, "overview", 0);
    assert_eq!(
        embedded["projection"],
        json!({"source":"saved_settings","provider":"codex","model":""}),
    );
    assert_eq!(embedded["opaque_checkpoint"], false);
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);

    // The native inspector resolves the real configuration. The wire oracle
    // runs only the encoder, without sending a request.
    config.runtime = None;
    let factory = config.provider.clone();
    let manager = Manager::open(config).unwrap();
    let session = manager.get(&id).unwrap();
    assert_eq!(lock(&session.inner).state.view.session.settings.model, "");
    let pinned_model = factory.provider("codex", "", "low").unwrap();
    let recorded = context_page(&session, "instructions", 0);
    let recorded_tools = context_page(&session, "tools", 0);
    assert_context_matches_wire(&session, &factory, &recorded, true);

    set_codex_models(&factory, vec!["alternate-fixture".into()]);
    assert_context_matches_wire(&session, &factory, &recorded, false);
    assert_eq!(context_page(&session, "instructions", 0), recorded);
    assert_eq!(context_page(&session, "tools", 0), recorded_tools);
    assert_eq!(lock(&session.inner).state.view.session.settings.model, "");

    session
        .configure(
            "client",
            Change {
                model: pinned_model.model().into(),
                ..Change::default()
            },
        )
        .unwrap();
    assert_context_matches_wire(&session, &factory, &recorded, true);
    let store = factory.store();
    let (_, revision) = store.config().unwrap();
    store
        .set_auth(&revision, "codex", "logged-out", "")
        .unwrap();
    assert!(
        factory
            .provider("codex", pinned_model.model(), "low")
            .is_err()
    );
    assert_eq!(
        context_page(&session, "overview", 0)["opaque_checkpoint"],
        true
    );

    // The same connection ID and model no longer imply Codex replay support
    // when its configured adapter changes.
    let (mut providers, revision) = store.config().unwrap();
    let connection = providers
        .connections
        .iter_mut()
        .find(|c| c.id == "codex")
        .unwrap();
    connection.adapter = "chat".into();
    connection.base_url = "http://127.0.0.1:1".into();
    providers.defaults.work.model = pinned_model.model().into();
    providers.defaults.realtime.connection.clear();
    providers.defaults.realtime.enabled = false;
    providers.defaults.dictation.connection.clear();
    providers.defaults.dictation.enabled = false;
    store.save(&revision, providers).unwrap();
    let switched = context_page(&session, "overview", 0);
    assert_eq!(switched["opaque_checkpoint"], false);
    assert!(switched["messages"].as_u64().unwrap() > 0);

    session
        .configure(
            "client",
            Change {
                provider: "missing-fixture".into(),
                ..Change::default()
            },
        )
        .unwrap();
    let unresolved = context_page(&session, "overview", 0);
    assert_eq!(
        unresolved["projection"],
        json!({"source":"saved_settings","provider":"missing-fixture","model":pinned_model.model()}),
    );
    assert_eq!(unresolved["opaque_checkpoint"], false);
    assert_eq!(context_page(&session, "instructions", 0), recorded);
    assert_eq!(context_page(&session, "tools", 0), recorded_tools);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_turn_only_compacts_on_a_genuine_context_refusal() {
    // the Codex loopback tests cover the wire classifications and the send cap.
    for failure in [
        Error::Provider {
            status: 503,
            code: "context_length_exceeded".into(),
            message: "temporarily unavailable".into(),
            retry_after: None,
        },
        Error::ContextLimit("prompt too long".into()),
    ] {
        let expected_error = failure.to_string();
        let should_compact = matches!(failure, Error::ContextLimit(_));
        let script = Script::new(vec![]);
        let (root, manager, session) = fixture(&script);
        converse(&session, 2);
        *lock(&script.failure) = Some(failure);
        if should_compact {
            script.reply(reasoning_reply("checkpoint", "context recovery reasoning"));
        }

        converse_from(&session, 3, 3);
        let end = last_turn_end(&session);
        let requests = script.requests();
        let rejected = &requests[2];
        if should_compact {
            assert_eq!(end["status"], "done");
            assert_eq!(count(&session, "compact.attempt"), 2);
            assert_eq!(count(&session, "compact"), 1);
            assert_eq!(requests.len(), 5);
            assert!(requests[3].instructions.starts_with("Summarize"));
            assert!(requests[4].messages.len() < rejected.messages.len());
            assert!(requests[4].messages[0].text.ends_with("\ncheckpoint"));
        } else {
            assert_eq!(end["status"], "error");
            assert_eq!(end["error"], expected_error);
            assert_eq!(count(&session, "compact.attempt"), 0);
            assert_eq!(count(&session, "compact"), 0);
            assert_eq!(requests.len(), 3);

            converse_from(&session, 4, 4);
            let requests = script.requests();
            assert_eq!(requests.len(), 4);
            assert!(requests[3].messages.starts_with(&rejected.messages));
            assert!(requests[3].messages.iter().any(|m| m.text == "question 4"));
        }
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn a_compaction_request_compacts_once_and_sends_no_message() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    converse(&session, 2);
    let asked = script.requests().len();
    let request = compact_request();
    session.submit("client", request.clone()).unwrap();
    ended(&session, 3);
    // the fixture cannot compact natively, so the only call is the summary.
    let requests = script.requests();
    assert_eq!(requests.len(), asked + 1);
    assert!(requests[asked].instructions.starts_with("Summarize"));
    assert_eq!(count(&session, "compact"), 1);
    assert_eq!(
        count(&session, "turn.start"),
        3,
        "no turn delivers it later"
    );
    let end = last_turn_end(&session);
    assert_eq!(end["status"], "done");
    assert_eq!(end["reason"], "");
    let events = session.events();
    let discard = events
        .iter()
        .find(|e| text(e, "type") == "discard")
        .unwrap();
    assert_eq!(discard["discard"]["input"], request.id.as_str());
    assert_eq!(discard["discard"]["reason"], "compaction requested");
    assert!(
        !events
            .iter()
            .any(|e| e["message"]["input"] == request.id.as_str())
    );
    let owner = lock(&session.inner);
    assert_eq!(owner.state.queue(), [] as [Input; 0]);
    assert!(!owner.compact_turn);
    drop(owner);
    // the next turn sends the compacted conversation.
    session.submit("client", input("after")).unwrap();
    ended(&session, 4);
    let next = script.requests().pop().unwrap();
    assert!(next.messages.len() < requests[asked - 1].messages.len() + 2);
    // a retry of the request is the same request.
    session.submit("client", request).unwrap();
    assert_eq!(count(&session, "input"), 4);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn fallback_compaction_omits_foreign_replay_but_keeps_conversation() {
    let script = Script::new(vec![]);
    let (root, manager, session) = chat_fixture(&script);
    {
        let mut owner = lock(&session.inner);
        let oversized = "opaque-replay-marker".repeat(30_000);
        for (kind, key, payload) in [
            ("turn.start", "turn_start", json!({"id":"fixture"})),
            (
                "message",
                "message",
                json!({"role":"user","text":"original request"}),
            ),
            (
                "message",
                "message",
                json!({
                    "role":"assistant","text":"inspection",
                    "tool_calls":[{"id":"c","name":"read_file","arguments":{"path":"important.rs"}}],
                    "replay":{"provider":"codex-output","model":"old-model","items":[
                        {"type":"reasoning","encrypted_content":oversized},
                        {"type":"message","role":"assistant","content":[{"type":"output_text","text":"inspection"}]},
                        {"type":"function_call","call_id":"c","name":"read_file","arguments":r#"{"path":"important.rs"}"#}
                    ]}
                }),
            ),
            (
                "message",
                "message",
                json!({"role":"tool","tool_call_id":"c","text":"important result"}),
            ),
            (
                "message",
                "message",
                json!({"role":"assistant","text":"done"}),
            ),
            (
                "turn.end",
                "turn_end",
                json!({"id":"fixture","status":"done"}),
            ),
        ] {
            session
                .append(&mut owner, kind, key, payload, AppendClass::Normal)
                .unwrap();
        }
    }
    converse_from(&session, 2, 2);
    session.submit("client", compact_request()).unwrap();
    ended(&session, 3);
    assert_eq!(last_turn_end(&session)["status"], "done");
    let requests = script.requests();
    let summary = &requests.last().unwrap().messages[0].text;
    assert!(!summary.contains("opaque-replay-marker"));
    for expected in [
        "original request",
        "inspection",
        "important.rs",
        "important result",
    ] {
        assert!(summary.contains(expected), "missing {expected}");
    }
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn fallback_compaction_replays_raw_history_when_checkpoint_is_unsupported() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture_as(
        Arc::new(script.clone()),
        Settings {
            provider: "codex".into(),
            ..settings_for_test()
        },
    );
    converse(&session, 2);
    append_fixture_checkpoint(&session, 1);
    // A chat adapter with the same identity cannot consume the opaque replay.
    converse_from(&session, 3, 3);
    let normal = script.requests().last().unwrap().clone();
    let chat = ev_provider::chat::Chat::new(ev_provider::chat::Config::new(
        "codex".into(),
        "test-model".into(),
        "http://127.0.0.1:1".into(),
        Arc::new(|| unreachable!()),
    ))
    .unwrap();
    assert!(!chat.supports_native_replay());
    let body = chat.body(&normal).unwrap().to_string();
    assert!(body.contains("question 1"));
    assert!(!body.contains("checkpoint-marker"));
    script.reply(Message {
        role: "assistant".into(),
        text: "summary of question 1".into(),
        ..Message::default()
    });
    session.submit("client", compact_request()).unwrap();
    ended(&session, 4);
    assert_eq!(last_turn_end(&session)["status"], "done");
    let requests = script.requests();
    let summary = &requests.last().unwrap().messages[0].text;
    assert!(summary.contains("question 1"), "{summary}");
    assert!(!summary.contains("checkpoint-marker"), "{summary}");
    let id = text(&session.info(), "id").to_owned();
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(script.clone()));
    let manager = Manager::open(config).unwrap();
    let session = manager.get(&id).unwrap();
    converse_from(&session, 5, 5);
    let request = script.requests().pop().unwrap();
    assert!(
        request
            .messages
            .iter()
            .any(|message| message.text.contains("summary of question 1"))
    );
    assert!(
        !request
            .messages
            .iter()
            .any(|message| message.text.contains("checkpoint-marker"))
    );
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn automatic_compaction_replays_history_when_native_checkpoint_is_unsupported() {
    #[derive(Clone)]
    struct Threshold {
        script: Script,
        active: Arc<AtomicBool>,
    }
    impl Provider for Threshold {
        fn model(&self) -> &str {
            self.script.model()
        }
        fn context_budget(&self) -> Option<(usize, usize)> {
            Some((
                128_000,
                if self.active.load(Ordering::Acquire) {
                    1
                } else {
                    120_000
                },
            ))
        }
        fn complete(
            &self,
            request: &Request,
            cancel: &AtomicBool,
            progress: &mut dyn FnMut(Progress),
        ) -> std::result::Result<Response, Error> {
            self.script.complete(request, cancel, progress)
        }
    }
    impl RuntimeFactory for Threshold {
        fn provider(&self, _: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
            Ok(Box::new(self.clone()))
        }
    }
    let script = Script::new(vec![]);
    let active = Arc::new(AtomicBool::new(false));
    let runtime = Threshold {
        script: script.clone(),
        active: active.clone(),
    };
    let (root, manager, session) = fixture_as(
        Arc::new(runtime),
        Settings {
            provider: "codex".into(),
            ..settings_for_test()
        },
    );
    converse(&session, 2);
    append_fixture_checkpoint(&session, 1);
    active.store(true, Ordering::Release);
    converse_from(&session, 3, 3);
    assert_eq!(last_turn_end(&session)["status"], "done");
    let requests = script.requests();
    let summary = requests
        .iter()
        .find(|request| request.instructions.starts_with("Summarize"))
        .unwrap();
    assert!(summary.messages[0].text.contains("question 1"));
    assert!(!summary.messages[0].text.contains("checkpoint-marker"));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn non_native_adapter_uses_raw_checkpoint_boundary_for_memory_corrections() {
    let root = std::env::temp_dir().join(format!("ev-raw-memory-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let script = Script::new(vec![]);
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(script.clone()));
    config.memory = Some(Arc::new(
        ev_store::memory::Store::open(root.join("memory"), "fixture").unwrap(),
    ));
    let manager = Manager::open(config).unwrap();
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            Settings {
                provider: "codex".into(),
                ..settings_for_test()
            },
            None,
        )
        .unwrap();
    let fact = session
        .memory_add(
            "client",
            json!({"level":"session","text":"synthetic ferret marker"}),
        )
        .unwrap();
    let id = text(&fact, "id");
    converse(&session, 2);
    assert!(
        script
            .requests()
            .last()
            .unwrap()
            .messages
            .iter()
            .any(|m| m.text.contains("synthetic ferret marker"))
    );
    let start = lock(&session.inner).state.message_records.len() - 2;
    append_fixture_checkpoint(&session, start);
    correct_memory(&session, id, None);
    converse_from(&session, 3, 3);
    let request = script.requests().pop().unwrap();
    let text = request
        .messages
        .iter()
        .map(|m| m.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("synthetic ferret marker"), "{text}");
    assert!(
        text.contains(&format!("Forgotten since you saw them: {id}")),
        "{text}"
    );
    assert!(!text.contains("checkpoint-marker"));
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn fallback_compaction_keeps_only_its_summary_across_reopen() {
    let summary = "the work so far";
    let retained = "retained reply reasoning";
    let discarded = "discarded summary reasoning";
    let script = Script::new(vec![
        Message {
            role: "assistant".into(),
            text: "earlier reply".into(),
            ..Message::default()
        },
        reasoning_reply("retained reply", retained),
        reasoning_reply(summary, discarded),
    ]);
    let (root, manager, session) = chat_fixture(&script);
    let id = text(&session.info(), "id").to_owned();
    converse(&session, 2);
    session.submit("client", compact_request()).unwrap();
    ended(&session, 3);
    let end = last_turn_end(&session);
    assert_eq!(end["status"], "done", "{end}");
    let compact = session
        .events()
        .into_iter()
        .find(|event| text(event, "type") == "compact")
        .unwrap();
    assert_eq!(compact["compact"]["summary"], summary);
    assert!(compact["compact"]["replay"].is_null(), "{compact}");
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);

    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(script.clone()));
    let manager = Manager::open(config).unwrap();
    let session = manager.get(&id).unwrap();
    converse_from(&session, 4, 4);
    let request = script.requests().pop().unwrap();
    let chat = ev_provider::chat::Chat::new(ev_provider::chat::Config::new(
        "router".into(),
        "test-model".into(),
        "http://127.0.0.1:1".into(),
        Arc::new(|| panic!("encoding a body does not need credentials")),
    ))
    .unwrap();
    let body = chat.body(&request).unwrap();
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(
        &messages[1..],
        &[
            json!({"role":"assistant","content":format!("Summary of the earlier conversation:\n{summary}")}),
            json!({"role":"user","content":"question 2"}),
            json!({"role":"assistant","content":"retained reply","reasoning_content":retained}),
            json!({"role":"user","content":"question 4"}),
        ]
    );
    assert!(!body.to_string().contains(discarded));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn fallback_compaction_repeats_after_reopening_a_large_summary() {
    let script = Script::new(vec![]);
    let (root, manager, session) = chat_fixture(&script);
    let id = text(&session.info(), "id").to_owned();
    converse(&session, 2);
    script.reply(Message {
        role: "assistant".into(),
        text: format!("SUMMARY-START{}SUMMARY-END", "x".repeat(600_000)),
        ..Message::default()
    });
    session.submit("client", compact_request()).unwrap();
    ended(&session, 3);
    assert_eq!(last_turn_end(&session)["status"], "done");
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);

    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(script.clone()));
    let manager = Manager::open(config).unwrap();
    let session = manager.get(&id).unwrap();
    converse_from(&session, 4, 5);
    session.submit("client", compact_request()).unwrap();
    ended(&session, 6);
    assert_eq!(last_turn_end(&session)["status"], "done");
    let requests = script.requests();
    let transcript: Value =
        serde_json::from_str(&requests.last().unwrap().messages[0].text).unwrap();
    assert_eq!(transcript["checkpoints"][0]["truncated"], true);
    assert!(text(&transcript["checkpoints"][0], "text_head").contains("SUMMARY-START"));
    assert!(text(&transcript["checkpoints"][0], "text_tail").contains("SUMMARY-END"));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn fallback_compaction_keeps_initial_task_past_large_middle_result() {
    let script = Script::new(vec![]);
    let (root, manager, session) = chat_fixture(&script);
    fs::create_dir_all(root.join("home")).unwrap();
    fs::write(
        root.join("home/models-router.json"),
        br#"[{"id":"test-model","context_tokens":10000000,"auto_compact_tokens":9000000}]"#,
    )
    .unwrap();
    {
        let mut owner = lock(&session.inner);
        for (kind, key, payload) in [
            ("turn.start", "turn_start", json!({"id":"fixture"})),
            (
                "message",
                "message",
                json!({"role":"user","text":"never publish without approval"}),
            ),
            (
                "message",
                "message",
                json!({"role":"assistant","tool_calls":[{"id":"c","name":"read_file","arguments":{"path":"log"}}]}),
            ),
            (
                "message",
                "message",
                json!({"role":"tool","tool_call_id":"c","text":"x".repeat(700_000)}),
            ),
            (
                "message",
                "message",
                json!({"role":"assistant","text":"recent analysis"}),
            ),
            (
                "turn.end",
                "turn_end",
                json!({"id":"fixture","status":"done"}),
            ),
        ] {
            session
                .append(&mut owner, kind, key, payload, AppendClass::Normal)
                .unwrap();
        }
    }
    converse_from(&session, 2, 3);
    // The next turn selects a smaller context than the one that produced the tool result.
    fs::write(
        root.join("home/models-router.json"),
        br#"[{"id":"test-model","context_tokens":32000}]"#,
    )
    .unwrap();
    let before = script.requests().len();
    script.reply(Message {
        role: "assistant".into(),
        text: "summary with original task".into(),
        ..Message::default()
    });
    session.submit("client", compact_request()).unwrap();
    ended(&session, 4);
    assert_eq!(last_turn_end(&session)["status"], "done");
    let requests = script.requests();
    assert_eq!(requests.len(), before + 1);
    let summary = requests.last().unwrap();
    assert_eq!(summary.max_output_tokens, Some(8000));
    let prompt = &summary.messages[0].text;
    assert!(prompt.len() + summary.instructions.len() + 8000 + 256 <= 32_000);
    let transcript: Value = serde_json::from_str(prompt).unwrap();
    assert_eq!(
        transcript["records"][0]["text"],
        "never publish without approval"
    );
    assert!(
        transcript["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|record| { record["tool_call_id"] == "c" && record["truncated"] == true })
    );
    assert_eq!(transcript["records"][3]["text"], "recent analysis");
    let id = text(&session.info(), "id").to_owned();
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(script));
    let manager = Manager::open(config).unwrap();
    let session = manager.get(&id).unwrap();
    let (request, _) =
        session.request_without_tools(ev_protocol::authority::ReplayTarget::Native {
            provider: "router",
            model: "test-model",
        });
    assert!(
        request.messages[0]
            .text
            .contains("summary with original task")
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn automatic_compaction_keeps_the_fallback_summary() {
    let script = Script::new(vec![]);
    let (root, manager, session) = chat_fixture(&script);
    converse(&session, 2);
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(
        home.join("models-router.json"),
        br#"[{"id":"test-model","auto_compact_tokens":40}]"#,
    )
    .unwrap();
    script.reply(reasoning_reply(
        "checkpoint",
        "automatic compaction reasoning",
    ));

    converse_from(&session, 3, 3);
    assert_eq!(last_turn_end(&session)["status"], "done");
    assert_eq!(count(&session, "compact"), 1);
    let requests = script.requests();
    assert_eq!(requests.len(), 4);
    assert!(requests[2].instructions.starts_with("Summarize"));
    assert!(requests[3].messages[0].text.ends_with("\ncheckpoint"));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_failed_compaction_request_is_the_turns_error_and_does_not_pause() {
    let script = Script::new(vec![]);
    let (root, manager, session) = chat_fixture(&script);
    converse(&session, 2);
    script.reply(reasoning_reply("", "only summary reasoning"));
    session.submit("client", compact_request()).unwrap();
    ended(&session, 3);
    let end = last_turn_end(&session);
    assert_eq!(end["status"], "error");
    assert_eq!(end["reason"], "");
    assert_eq!(
        end["error"],
        "compaction failed: compaction returned an empty checkpoint"
    );
    assert!(lock(&session.inner).state.view.compaction_paused.is_none());
    assert_eq!(count(&session, "compact"), 0);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_short_conversation_refuses_without_a_model_call() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let refused = |session: &Arc<Session>| {
        let error = session.submit("client", compact_request()).unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert!(error.to_string().contains("too short"), "{error}");
    };
    refused(&session);
    converse(&session, 1);
    refused(&session);
    assert_eq!(count(&session, "input"), 1);
    // a second compaction right after the first sees only the summary and
    // the 2 messages kept, so the turn itself refuses.
    converse_from(&session, 2, 2);
    session.submit("client", compact_request()).unwrap();
    ended(&session, 3);
    assert_eq!(last_turn_end(&session)["status"], "done");
    let asked = script.requests().len();
    session.submit("client", compact_request()).unwrap();
    ended(&session, 4);
    let end = last_turn_end(&session);
    assert_eq!(end["status"], "error");
    assert_eq!(end["error"], "the conversation is too short to compact");
    assert_eq!(script.requests().len(), asked);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_second_queued_compaction_request_is_refused() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    converse(&session, 2);
    script.release.store(false, Ordering::Release);
    session.submit("client", input("hold the turn")).unwrap();
    wait(|| text(&session.info(), "status") != "idle");
    let first = compact_request();
    session.submit("client", first.clone()).unwrap();
    let error = session.submit("client", compact_request()).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(error.to_string().contains("already queued"), "{error}");
    // a retry of the queued one is the same request.
    session.submit("client", first).unwrap();
    script.release.store(true, Ordering::Release);
    ended(&session, 4);
    assert_eq!(count(&session, "compact"), 1);
    // nor may another start while one runs.
    converse_from(&session, 5, 6);
    script.release.store(false, Ordering::Release);
    let asked = script.requests().len();
    session.submit("client", compact_request()).unwrap();
    wait(|| script.requests().len() > asked);
    let error = session.submit("client", compact_request()).unwrap_err();
    assert!(error.to_string().contains("already running"), "{error}");
    script.release.store(true, Ordering::Release);
    ended(&session, 7);
    assert_eq!(count(&session, "compact"), 2);
    // and the next may once it is done.
    assert!(!lock(&session.inner).compact_turn);
    converse_from(&session, 8, 9);
    session.submit("client", compact_request()).unwrap();
    ended(&session, 10);
    assert_eq!(count(&session, "compact"), 3);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_compaction_request_retries_a_paused_compaction() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    converse(&session, 2);
    for (kind, field, value) in [
        ("turn.start", "turn_start", json!({"id":"stuck"})),
        (
            "turn.end",
            "turn_end",
            json!({"id":"stuck","status":"error","error":"compaction failed","reason":"compaction"}),
        ),
    ] {
        append_event(&session, kind, field, value);
    }
    session.submit("client", compact_request()).unwrap();
    assert!(lock(&session.inner).state.view.compaction_paused.is_none());
    ended(&session, 4);
    assert_eq!(last_turn_end(&session)["status"], "done");
    assert_eq!(count(&session, "compact"), 1);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn malformed_compaction_requests_are_invalid() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    converse(&session, 1);
    let mut steer = compact_request();
    steer.mode = "steer".into();
    let mut text = compact_request();
    text.text = "and say hi".into();
    let mut implementation = compact_request();
    implementation.mode = "steer".into();
    implementation.text = ev_protocol::IMPLEMENT_PLAN_TEXT.into();
    implementation.implementation = Some(ev_protocol::PlanImplementation {
        goal: false,
        version: "v1".into(),
        content: "# Plan".into(),
    });
    for request in [steer, text, implementation] {
        assert_eq!(
            session.submit("client", request).unwrap_err().code,
            ErrorCode::Invalid
        );
    }
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_claude_session_refuses_a_compaction_request() {
    let root = std::env::temp_dir().join(format!("ev-compact-claude-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let manager = Manager::open(private_config(root.join("sessions"))).unwrap();
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            Settings {
                provider: "claude".into(),
                model: "claude-sonnet-5-5".into(),
                permissions: "full-access".into(),
                ..Settings::default()
            },
            None,
        )
        .unwrap();
    for (kind, field, value) in [
        ("turn.start", "turn_start", json!({"id":"t"})),
        ("message", "message", json!({"role":"user","text":"hi"})),
        ("turn.end", "turn_end", json!({"id":"t","status":"done"})),
    ] {
        append_event(&session, kind, field, value);
    }
    let error = session.submit("client", compact_request()).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(error.to_string().contains("Claude"), "{error}");
    assert_eq!(count(&session, "input"), 0);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_interrupted_compaction_request_lets_queued_input_run_next() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    converse(&session, 2);
    let asked = script.requests().len();
    script.release.store(false, Ordering::Release);
    session.submit("client", compact_request()).unwrap();
    wait(|| script.requests().len() > asked);
    let mut after = input("after");
    after.mode = "queue".into();
    session.submit("client", after.clone()).unwrap();
    session.interrupt("client", "").unwrap();
    wait(|| count(&session, "turn.end") >= 3);
    let events = session.events();
    let end = events
        .iter()
        .filter(|e| text(e, "type") == "turn.end")
        .nth(2)
        .unwrap();
    assert_eq!(end["turn_end"]["status"], "interrupted");
    assert_eq!(end["turn_end"]["reason"], "");
    script.release.store(true, Ordering::Release);
    ended(&session, 4);
    assert!(lock(&session.inner).state.view.compaction_paused.is_none());
    let last = script.requests().pop().unwrap();
    assert_eq!(last.messages.last().unwrap().text, "after");
    assert_eq!(count(&session, "compact"), 0);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

fn use_model(session: &Session, model: &str) {
    let change = Change {
        model: model.into(),
        ..Change::default()
    };
    session.configure("client", change).unwrap();
}

/// Revises the fact `id` to `text`, or forgets it without one.
fn correct_memory(session: &Arc<Session>, id: &str, text: Option<&str>) {
    let change = text.map_or(json!({"forgotten":true}), |text| json!({"text":text}));
    let changed = session.memory_change("client", id, change).unwrap();
    match text {
        Some(text) => assert_eq!(changed["text"], text),
        None => assert_eq!(changed["forgotten"], true),
    }
    let facts = session.memory_facts(false);
    let fact = facts.iter().find(|f| f.id == id);
    assert_eq!(fact.map(|f| f.text.as_str()), text);
}

/// Where each checkpoint model's conversation starts, and whether the
/// recall that model a's conversation retains still holds the fact `id`.
fn checkpoint_starts(session: &Session, id: &str) -> (usize, usize, bool) {
    let owner = lock(&session.inner);
    let a = owner
        .state
        .conversation_start(ev_protocol::authority::ReplayTarget::Native {
            provider: "codex",
            model: "checkpoint-model-a",
        });
    let b = owner
        .state
        .conversation_start(ev_protocol::authority::ReplayTarget::Native {
            provider: "codex",
            model: "checkpoint-model-b",
        });
    let has = owner.state.memory_records(a).any(|message| {
        message.value()["memory"]["facts"]
            .as_array()
            .is_some_and(|facts| facts.iter().any(|fact| text(fact, "id") == id))
    });
    (a, b, has)
}

#[test]
fn switching_checkpoint_model_preserves_memory_corrections() {
    use ev_store::memory::Store;
    const MARKER: &str = "synthetic ferret marker";
    const UPDATED: &str = "synthetic accurate pangolin marker";
    const TOMBSTONE: &str = "Forgotten since you saw them:";
    for (fills_fresh_budget, switch, update, compact_again) in [
        (false, true, false, false),
        (true, false, false, false),
        (true, true, false, false),
        (true, true, true, false),
        (true, true, false, true),
        (true, true, true, true),
    ] {
        let root = std::env::temp_dir().join(format!("ev-audit-memory-switch-{}", new_id()));
        fs::create_dir(&root).unwrap();
        let (mut config, capture) = checkpoint_config(&root);
        config.memory = Some(Arc::new(
            Store::open(root.join("memory"), "fixture").unwrap(),
        ));
        let manager = Manager::open(config).unwrap();
        let session = inherited_volume(&manager, &new_id());
        use_model(&session, "checkpoint-model-a");
        let old = session
            .memory_add(
                "client",
                json!({"level":"session","text":format!("{MARKER} {}", "🦦".repeat(175))}),
            )
            .unwrap();
        let old_id = text(&old, "id");
        let last = || lock(&capture.requests).last().unwrap().clone();
        // The user questions never include the marker. Only recall does.
        converse(&session, 3);
        assert!(last()["input"].to_string().contains(MARKER));

        if fills_fresh_budget {
            for i in 0..5 {
                let padding = char::from_u32(0x1f400 + i).unwrap().to_string().repeat(280);
                session.memory_add("client", json!({
                    "force":true,"level":"session","pinned":true,"text":format!("priority {i} {padding}")
                })).unwrap();
            }
        }
        session.submit("client", compact_request()).unwrap();
        ended(&session, 4);
        assert_eq!(count(&session, "compact"), 1);
        let compact_input = last()["input"].to_string();
        assert!(compact_input.contains(MARKER), "{compact_input}");
        let (a_start, b_start, old_is_in_retained_recall) = checkpoint_starts(&session, old_id);
        assert!(a_start > 0);
        assert_eq!(b_start, 0);
        assert_eq!(old_is_in_retained_recall, !fills_fresh_budget);

        correct_memory(&session, old_id, update.then_some(UPDATED));
        if switch {
            use_model(&session, "checkpoint-model-b");
        }
        let next_turn = if compact_again {
            session.submit("client", compact_request()).unwrap();
            ended(&session, 5);
            assert_eq!(count(&session, "compact"), 2);
            6
        } else {
            5
        };
        converse_from(&session, next_turn, next_turn);
        let request = last();
        let wire = request["input"].to_string();
        let has_checkpoint = wire.contains("opaque-fixture");
        let has_old = wire.contains(MARKER);
        let adds_tombstone = wire.contains(&format!("{TOMBSTONE} {old_id}"));
        assert_eq!(
            request["model"],
            if switch {
                "checkpoint-model-b"
            } else {
                "checkpoint-model-a"
            }
        );
        assert_eq!(has_checkpoint, !switch || compact_again);
        let shows_update = wire.contains(UPDATED);
        // Incompatible replay shows the old note again; compatible replay
        // uses the checkpoint's prefix as evidence that it was shown.
        assert_eq!(
            has_old,
            switch && !compact_again,
            "original note visibility"
        );
        assert_eq!(adds_tombstone, !update, "matching forget notice");
        assert_eq!(shows_update, update, "revised fact");
        manager.shutdown().unwrap();
        drop(session);
        drop(manager);
        fs::remove_dir_all(root).unwrap();
    }
}

/// The recall matrix's compaction-crossing arm (#1198): a fact the model
/// saw is corrected while it is still in the retained prefix, then explicit
/// compaction runs. Observe the compaction input and the next completion
/// separately; the opaque fixture checkpoint says nothing about retention.
#[test]
fn explicit_compaction_baselines_pending_memory_corrections() {
    use ev_store::memory::Store;
    const MARKER: &str = "synthetic ferret marker";
    const UPDATED: &str = "synthetic accurate pangolin marker";
    let mut rows = Vec::new();
    // the existing switch test covers both edit and forget after compaction.
    for (update, switch) in [(false, false), (true, false), (false, true)] {
        let root = std::env::temp_dir().join(format!("ev-memory-crossing-{}", new_id()));
        fs::create_dir(&root).unwrap();
        let (mut config, capture) = checkpoint_config(&root);
        config.memory = Some(Arc::new(
            Store::open(root.join("memory"), "fixture").unwrap(),
        ));
        let manager = Manager::open(config).unwrap();
        let session = inherited_volume(&manager, &new_id());
        use_model(&session, "checkpoint-model-a");
        let old = session
            .memory_add("client", json!({"level":"session","text":MARKER}))
            .unwrap();
        let old_id = text(&old, "id");
        let last = || lock(&capture.requests).last().unwrap().clone();
        converse(&session, 3);
        assert!(last()["input"].to_string().contains(MARKER));
        correct_memory(&session, old_id, update.then_some(UPDATED));
        let before = lock(&capture.requests).len();
        session.submit("client", compact_request()).unwrap();
        ended(&session, 4);
        assert_eq!(count(&session, "compact"), 1);
        assert_eq!(lock(&capture.requests).len(), before + 1);
        let compact_input = last()["input"].to_string();
        if switch {
            use_model(&session, "checkpoint-model-b");
        }
        converse_from(&session, 5, 5);
        let completion_input = last()["input"].to_string();
        assert_eq!(lock(&capture.requests).len(), before + 2);
        assert_eq!(completion_input.contains("opaque-fixture"), !switch);
        let forgotten = format!("Forgotten since you saw them: {old_id}");
        let presence = |input: &str| {
            format!(
                "old={} revised={} forget_notice={}",
                u8::from(input.contains(MARKER)),
                u8::from(input.contains(UPDATED)),
                u8::from(input.contains(&forgotten)),
            )
        };
        rows.push(format!(
            "crossing {:<6} {:<6} compact: {}; completion: {}",
            if update { "edit" } else { "forget" },
            if switch { "switch" } else { "same" },
            presence(&compact_input),
            presence(&completion_input),
        ));
        manager.shutdown().unwrap();
        drop(session);
        drop(manager);
        fs::remove_dir_all(root).unwrap();
    }
    println!("{}", rows.join("\n"));
    // this records plaintext only, not what the provider retains.
    assert_eq!(
        rows,
        [
            "crossing forget same   compact: old=1 revised=0 forget_notice=1; completion: old=0 revised=0 forget_notice=1",
            "crossing edit   same   compact: old=1 revised=1 forget_notice=0; completion: old=0 revised=1 forget_notice=0",
            "crossing forget switch compact: old=1 revised=0 forget_notice=1; completion: old=1 revised=0 forget_notice=1",
        ]
    );
}

const STALE_FACT: &str = "synthetic stale ferret fact";
const REVISED_FACT: &str = "synthetic corrected pangolin fact";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CorrectionReplay {
    Compatible,
    Incompatible,
    SuffixOnly,
}

#[test]
fn repeat_compaction_corrects_a_compatible_checkpoint() {
    for after_snapshot in [false, true] {
        for update in [false, true] {
            repeat_compaction_correction(CorrectionReplay::Compatible, after_snapshot, update);
        }
    }
}

#[test]
fn repeat_compaction_correction_controls() {
    for replay in [CorrectionReplay::Incompatible, CorrectionReplay::SuffixOnly] {
        for after_snapshot in [false, true] {
            for update in [false, true] {
                repeat_compaction_correction(replay, after_snapshot, update);
            }
        }
    }
}

fn repeat_compaction_correction(replay: CorrectionReplay, after_snapshot: bool, update: bool) {
    let root = std::env::temp_dir().join(format!("ev-memory-repeat-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let (mut config, capture) = checkpoint_config(&root);
    config.memory = Some(Arc::new(
        ev_store::memory::Store::open(root.join("memory"), "fixture").unwrap(),
    ));
    let manager = Manager::open(config.clone()).unwrap();
    let session_id = new_id();
    let session = inherited_volume(&manager, &session_id);
    use_model(&session, "checkpoint-model-a");
    let suffix_only = replay == CorrectionReplay::SuffixOnly;
    let prefix_fact = (!suffix_only).then(|| {
        session
            .memory_add(
                "client",
                json!({"level":"session","text":format!("{STALE_FACT} {}", "🦦".repeat(175))}),
            )
            .unwrap()
    });
    converse(&session, 3);
    if !suffix_only {
        // fill fresh recall's budget so the first checkpoint alone represents the old fact.
        for i in 0..5 {
            let padding = char::from_u32(0x1f400 + i).unwrap().to_string().repeat(280);
            session.memory_add("client", json!({
                "force":true,"level":"session","pinned":true,"text":format!("priority {i} {padding}")
            })).unwrap();
        }
    }
    session.submit("client", compact_request()).unwrap();
    ended(&session, 4);
    assert_eq!(count(&session, "compact"), 1);

    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    let manager = Manager::open(config).unwrap();
    let session = manager.get(&session_id).unwrap();
    let fact = prefix_fact.unwrap_or_else(|| {
        session
            .memory_add("client", json!({"level":"session","text":STALE_FACT}))
            .unwrap()
    });
    let id = text(&fact, "id");
    if suffix_only {
        record_paired_suffix(&session, Some(&fact));
    } else {
        assert!(
            lock(&capture.requests).last().unwrap()["input"]
                .to_string()
                .contains(STALE_FACT)
        );
        let (start, incompatible_start, in_suffix) = checkpoint_starts(&session, id);
        assert!(start > 0 && incompatible_start == 0 && !in_suffix);
    }
    if replay == CorrectionReplay::Incompatible {
        use_model(&session, "checkpoint-model-b");
    }
    let correct = || correct_memory(&session, id, update.then_some(REVISED_FACT));
    if !after_snapshot {
        correct();
    }
    let before = lock(&capture.requests).len();
    let (release, held) = std::sync::mpsc::channel();
    *lock(&capture.hold_compact) = Some(held);
    session.submit("client", compact_request()).unwrap();
    wait(|| lock(&capture.requests).len() > before);
    let prefix = lock(&capture.requests)[before]["input"].to_string();
    if after_snapshot {
        correct();
    }
    release.send(()).unwrap();
    let compact_turn = 5 + usize::from(suffix_only);
    ended(&session, compact_turn);
    assert_eq!(count(&session, "compact"), 2);
    converse_from(&session, compact_turn + 1, compact_turn + 1);
    let requests = lock(&capture.requests);
    assert_eq!(requests.len(), before + 2);
    let items = requests[before + 1]["input"].as_array().unwrap().clone();
    drop(requests);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();

    let correction = if update {
        format!("{id}: {REVISED_FACT} (changed)")
    } else {
        format!("Forgotten since you saw them: {id}")
    };
    assert_repeat_correction(replay, after_snapshot, &correction, &prefix, &items);
}

#[test]
fn checkpoint_correction_does_not_suppress_fresh_recall() {
    let root = std::env::temp_dir().join(format!("ev-memory-first-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let (mut config, capture) = checkpoint_config(&root);
    config.memory = Some(Arc::new(
        ev_store::memory::Store::open(root.join("memory"), "fixture").unwrap(),
    ));
    let manager = Manager::open(config).unwrap();
    let session = inherited_volume(&manager, &new_id());
    use_model(&session, "checkpoint-model-a");
    let add = |text| {
        session
            .memory_add("client", json!({"level":"session","text":text}))
            .unwrap()
    };
    let stale = add(STALE_FACT);
    converse(&session, 1);
    let start = lock(&session.inner).state.message_records.len();
    append_event(
        &session,
        "compact",
        "compact",
        json!({"start":start,"replay":{
            "provider":"codex","model":"checkpoint-model-a",
            "items":[{"type":"compaction","encrypted_content":"opaque-fixture"}]
        }}),
    );
    let id = text(&stale, "id");
    correct_memory(&session, id, None);
    let fresh = "unrelated fresh narwhal fact";
    add(fresh);
    converse_from(&session, 2, 2);
    let input = lock(&capture.requests).last().unwrap()["input"].to_string();
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(
        input.contains(fresh),
        "checkpoint correction suppressed ordinary recall: {input}"
    );
    assert!(input.contains(&format!("Forgotten since you saw them: {id}")));
}

fn assert_repeat_correction(
    replay: CorrectionReplay,
    after_snapshot: bool,
    correction: &str,
    prefix: &str,
    items: &[Value],
) {
    let next = serde_json::to_string(items).unwrap();
    let suffix_only = replay == CorrectionReplay::SuffixOnly;
    let incompatible = replay == CorrectionReplay::Incompatible;
    assert_eq!(prefix.contains("opaque-fixture"), !incompatible);
    assert_eq!(prefix.contains(STALE_FACT), incompatible);
    assert_eq!(next.matches(STALE_FACT).count(), usize::from(suffix_only));
    assert!(next.contains("opaque-fixture"));
    assert_eq!(
        prefix.matches(correction).count(),
        usize::from(!after_snapshot && !suffix_only),
        "{replay:?}, after_snapshot={after_snapshot}: missing or extra {correction} in {prefix}"
    );
    assert_eq!(
        next.matches(correction).count(),
        1,
        "{replay:?}, after_snapshot={after_snapshot}: missing or extra {correction} in {next}"
    );
    if suffix_only {
        assert!(!prefix.contains("call_fixture"));
        let pair: Vec<_> = items
            .iter()
            .filter(|item| item["call_id"] == "call_fixture")
            .collect();
        assert_eq!(pair.len(), 2);
        assert_eq!(pair[0]["type"], "function_call");
        assert_eq!(pair[1]["type"], "function_call_output");
        assert_eq!(pair[1]["output"], STALE_FACT);
        assert!(next.find(STALE_FACT).unwrap() < next.find(correction).unwrap());
    }
}

fn same_model_compaction(automatic: bool, seen: bool, update: bool) {
    let root = std::env::temp_dir().join(format!("ev-memory-compaction-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let (mut config, capture) = checkpoint_config(&root);
    config.memory = Some(Arc::new(
        ev_store::memory::Store::open(root.join("memory"), "fixture").unwrap(),
    ));
    let manager = Manager::open(config).unwrap();
    let session = inherited_volume(&manager, &new_id());
    use_model(&session, "checkpoint-model-a");
    let add_fact = || {
        session
            .memory_add("client", json!({"level":"session","text":STALE_FACT}))
            .unwrap()
    };
    let old = seen.then(add_fact);
    converse(&session, 3);
    let old = old.unwrap_or_else(add_fact);
    let id = text(&old, "id");
    let before = lock(&capture.requests).clone();
    let prior = before.last().unwrap()["input"].as_array().unwrap();
    assert_eq!(
        Value::Array(prior.clone()).to_string().contains(STALE_FACT),
        seen
    );
    let pair = seen && !automatic;
    if pair {
        record_paired_suffix(&session, None);
    }
    let next_turn = 4 + usize::from(pair);
    correct_memory(&session, id, update.then_some(REVISED_FACT));
    if automatic {
        capture.compact_next.store(true, Ordering::Release);
        converse_from(&session, 4, 4);
    } else {
        session.submit("client", compact_request()).unwrap();
        ended(&session, next_turn);
        converse_from(&session, next_turn + 1, next_turn + 1);
    }
    let requests = lock(&capture.requests).clone();
    assert_eq!(count(&session, "compact"), 1);
    assert_eq!(requests.len(), before.len() + 2);
    let compact = &requests[before.len()];
    let complete = &requests[before.len() + 1];
    for request in [compact, complete] {
        assert_eq!(request["model"], "checkpoint-model-a");
    }
    let prefix = compact["input"].to_string();
    let next = complete["input"].to_string();
    assert!(next.contains("opaque-fixture"));
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    fs::remove_dir_all(root).unwrap();

    if seen {
        let correction = if update {
            format!("{id}: {REVISED_FACT} (changed)")
        } else {
            format!("Forgotten since you saw them: {id}")
        };
        assert!(
            prefix.contains(STALE_FACT),
            "fixture must compact the old fact"
        );
        assert_eq!(
            prefix.matches(&correction).count(),
            1,
            "compactor saw the stale fact without exactly one correction: {prefix}"
        );
        assert!(!next.contains(STALE_FACT), "{next}");
        assert_eq!(next.matches(&correction).count(), 1, "{next}");
        if pair {
            assert!(!prefix.contains("call_fixture"), "{prefix}");
            assert_paired_suffix(complete["input"].as_array().unwrap(), &correction);
        }
    } else {
        let compact_items = compact["input"].as_array().unwrap();
        let next_items = complete["input"].as_array().unwrap();
        // with no stale prefix fact, the wire input is exactly the ordinary
        // split: the prior turn's answer is identical to the one before it.
        let boundary = prior.len() - usize::from(!automatic);
        assert_eq!(compact_items.last().unwrap()["type"], "compaction_trigger");
        assert_eq!(
            &compact_items[..compact_items.len() - 1],
            &prior[..boundary]
        );
        assert_eq!(next_items.len(), if automatic { 3 } else { 4 });
        let retained = &next_items[1..];
        assert_eq!(&retained[..prior.len() - boundary], &prior[boundary..]);
        assert_eq!(retained[prior.len() - boundary], prior[prior.len() - 2]);
        let question = if automatic {
            "question 4"
        } else {
            "question 5"
        };
        assert_eq!(retained.last().unwrap()["content"][0]["text"], question);
    }
}

fn record_paired_suffix(session: &Session, fact: Option<&Value>) {
    // the recall will sit after this exchange, so retaining its result
    // also requires retaining the preceding call outside the nominal cut.
    let turn = new_id();
    append_event(session, "turn.start", "turn_start", json!({"id":turn}));
    session
        .record(json!({"role":"assistant","tool_calls":[{
            "id":"call_fixture","name":"read_file","arguments":{"path":"fixture.txt"}
        }]}))
        .unwrap();
    let mut result = json!({"role":"tool","tool_call_id":"call_fixture","text":"fixture output"});
    if let Some(fact) = fact {
        result["text"] = fact["text"].clone();
        result["facts"] = json!({"memory":{"facts":[fact]}});
    }
    session.record(result).unwrap();
    append_event(
        session,
        "turn.end",
        "turn_end",
        json!({"id":turn,"status":"done"}),
    );
}

fn assert_paired_suffix(items: &[Value], correction: &str) {
    assert_eq!(items.len(), 5, "{items:?}");
    assert_eq!(items[1]["type"], "function_call");
    assert_eq!(items[2]["type"], "function_call_output");
    assert_eq!(items[1]["call_id"], "call_fixture");
    assert_eq!(items[2]["call_id"], "call_fixture");
    assert_eq!(items[2]["output"], "fixture output");
    assert!(items[3].to_string().contains(correction));
    assert_eq!(items[4]["content"][0]["text"], "question 6");
}

#[test]
fn explicit_compaction_corrects_a_seen_fact() {
    same_model_compaction(false, true, true);
}

#[test]
fn explicit_compaction_forgets_a_seen_fact() {
    same_model_compaction(false, true, false);
}

#[test]
fn threshold_compaction_corrects_a_seen_fact() {
    same_model_compaction(true, true, true);
}

#[test]
fn threshold_compaction_forgets_a_seen_fact() {
    same_model_compaction(true, true, false);
}

#[test]
fn compaction_without_a_stale_fact_keeps_the_ordinary_split() {
    for automatic in [false, true] {
        same_model_compaction(automatic, false, false);
    }
}
