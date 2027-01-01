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
}
impl RuntimeFactory for CheckpointFactory {
    fn provider(&self, settings: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(CheckpointWire {
            codex: codex_encoder(&self.factory, settings)?,
            requests: self.requests.clone(),
            automatic: self.compact_next.swap(false, Ordering::AcqRel),
            reject: AtomicBool::new(self.reject_next.swap(false, Ordering::AcqRel)),
            unsupported: self.unsupported_next.swap(false, Ordering::AcqRel),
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
        lock(&self.requests).push(serde_json::from_slice(&self.codex.encode(request, true)?)?);
        if self.unsupported {
            return Err(Error::CompactionUnsupported);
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
    });
    config.runtime = Some(capture.clone());
    (config, capture)
}

fn inherited_volume(manager: &Manager, id: &str) -> Arc<Session> {
    manager
        .create_volumes(
            json!({"id":id,"settings":{"provider":"codex"}}),
            Vec::new(),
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
fn non_native_adapter_uses_raw_checkpoint_boundary() {
    let root = std::env::temp_dir().join(format!("ev-raw-boundary-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let script = Script::new(vec![]);
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(script.clone()));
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
    converse(&session, 2);
    let start = lock(&session.inner).state.message_records.len() - 2;
    append_fixture_checkpoint(&session, start);
    converse_from(&session, 3, 3);
    let request = script.requests().pop().unwrap();
    let text = request
        .messages
        .iter()
        .map(|m| m.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("question 1"), "{text}");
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

/// Claude Code, as ev runs it: it answers a summary request, which has a
/// system prompt of ev's, and refuses a longer conversation than it takes.
const CLAUDE: &str = r#"#!/bin/sh
kind=turn
for argument; do test "$argument" = --system-prompt && kind=summary; done
IFS= read -r initialize
printf '%s\n' '{"type":"control_response","response":{"request_id":"ev-initialize","subtype":"success"}}'
IFS= read -r request
printf '%s %s\n' "$kind" "$request" >> "$EV_FIXTURE_LOG"
while test -f "$EV_FIXTURE_LOG.hold"; do sleep 0.01; done
if test $kind = summary; then
  printf '%s' "$CLAUDE_CODE_MAX_OUTPUT_TOKENS" > "$EV_FIXTURE_LOG.limit"
  test -f "$EV_FIXTURE_LOG.broken" && exit 1
  printf '%s\n' '{"type":"assistant","message":{"id":"s","role":"assistant","content":[{"type":"text","text":"what was agreed"}]}}'
elif test -s "$EV_FIXTURE_LOG.started"; then
  cat "$EV_FIXTURE_LOG.started"
  printf '%s\n' '{"type":"result","subtype":"success","is_error":true,"terminal_reason":"prompt_too_long","usage":{"input_tokens":7}}'
  exit
elif test ${#request} -gt 60000; then
  printf '%s\n' '{"type":"result","subtype":"success","is_error":true,"terminal_reason":"prompt_too_long","usage":{"input_tokens":1}}'
  exit
else
  printf '%s\n' '{"type":"assistant","message":{"id":"m","role":"assistant","content":[{"type":"text","text":"answer"}]}}'
fi
printf '%s\n' '{"type":"result","subtype":"success","usage":{"input_tokens":3,"output_tokens":2}}'
"#;
/// A session on `CLAUDE`, and the log of what it was sent.
fn claude_fixture(window: Option<usize>) -> (PathBuf, Manager, Arc<Session>, PathBuf) {
    claude_fixture_with_skills(window, &[])
}
fn claude_fixture_with_skills(
    window: Option<usize>,
    skills: &[&str],
) -> (PathBuf, Manager, Arc<Session>, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!("ev-compact-claude-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let executable = root.join("claude-fixture");
    fs::write(&executable, CLAUDE).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let mut config = private_config(root.join("sessions"));
    config.claude_executable = Some(executable);
    for name in skills {
        let directory = config.config_directory.join("skills").join(name);
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("SKILL.md"), format!("apply {name}")).unwrap();
    }
    if let Some(window) = window {
        fs::create_dir_all(&config.provider.home).unwrap();
        fs::write(
            config.provider.home.join("models-claude.json"),
            json!([{"id":"claude-sonnet-5-5","context_tokens":window}]).to_string(),
        )
        .unwrap();
    }
    let manager = Manager::open(config).unwrap();
    let log = root.join("requests");
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![
                "PATH=/usr/bin:/bin".into(),
                format!("EV_FIXTURE_LOG={}", log.display()),
            ],
            Settings {
                provider: "claude".into(),
                model: "claude-sonnet-5-5".into(),
                effort: "medium".into(),
            },
            None,
        )
        .unwrap();
    (root, manager, session, log)
}
fn kinds(log: &Path) -> Vec<String> {
    fs::read_to_string(log)
        .unwrap()
        .lines()
        .map(|line| line.split(' ').next().unwrap().into())
        .collect()
}

#[test]
fn a_claude_session_compacts_on_request() {
    let (root, manager, session, log) = claude_fixture(None);
    converse(&session, 3);
    session.submit("client", compact_request()).unwrap();
    ended(&session, 4);
    assert_eq!(last_turn_end(&session)["status"], "done");
    assert_eq!(count(&session, "compact"), 1);
    converse_from(&session, 5, 5);
    assert_eq!(kinds(&log), ["turn", "turn", "turn", "summary", "turn"]);
    assert_eq!(
        fs::read_to_string(log.with_extension("limit")).unwrap(),
        "8192"
    );
    let sent = fs::read_to_string(&log).unwrap();
    let last = sent.lines().last().unwrap();
    assert!(last.contains("what was agreed"), "{last}");
    assert!(last.contains("question 5"), "{last}");
    assert!(!last.contains("question 1"), "{last}");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_claude_refusal_after_output_does_not_repeat_the_turn() {
    for frame in [
        json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"partial"}}}),
        json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"partial"}}}),
        json!({"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"thinking"}}}),
        json!({"type":"assistant","message":{"id":"w","content":[{"type":"tool_use","id":"call","name":"Read","input":{}}]}}),
    ] {
        let (root, manager, session, log) = claude_fixture(None);
        converse(&session, 3);
        fs::write(log.with_extension("started"), format!("{frame}\n")).unwrap();
        converse_from(&session, 4, 4);
        let end = last_turn_end(&session);
        let requests = kinds(&log);
        let compacted = count(&session, "compact");
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
        assert_eq!(end["status"], "error");
        assert_eq!(requests, ["turn"; 4], "{frame}");
        assert_eq!(compacted, 0);
        assert!(text(&end, "error").contains("after starting work"), "{end}");
        assert_eq!(end["usage"]["input_tokens"], 7, "{end}");
    }
}

#[test]
fn a_claude_session_too_long_for_its_model_is_compacted_and_goes_on() {
    // a window that ev knows, and one that Claude Code turns out to have.
    for (window, expected) in [
        (
            Some(36_000),
            &["turn", "turn", "turn", "summary", "turn"][..],
        ),
        (None, &["turn", "turn", "turn", "turn", "summary", "turn"]),
    ] {
        let (root, manager, session, log) = claude_fixture(window);
        for turn in 1..5 {
            let text = format!("part {turn} {}", "word ".repeat(3_500));
            session.submit("client", input(&text)).unwrap();
            ended(&session, turn);
            assert_eq!(last_turn_end(&session)["status"], "done", "{window:?}");
        }
        assert_eq!(kinds(&log), expected, "{window:?}");
        assert_eq!(count(&session, "compact"), 1);
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn claude_compaction_keeps_the_unsent_question_image_and_skills() {
    for window in [Some(36_000), None] {
        let (root, manager, session, log) = claude_fixture_with_skills(window, &["one", "two"]);
        let words = "word ".repeat(3_500);
        for turn in 1..=3 {
            session.submit("client", input(&words)).unwrap();
            ended(&session, turn);
        }
        // the two skill bodies follow the user's message in the journal.
        let (mut question, _) = save_attachment::attached_input(&session, save_attachment::GIF);
        question.text = format!("Use $one and $two to describe this chart. {words}");
        session.submit("client", question).unwrap();
        ended(&session, 4);
        let sent = fs::read_to_string(log).unwrap();
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();

        let mut requests = sent.lines().rev();
        let turn = requests.next().unwrap().strip_prefix("turn ").unwrap();
        let summary = requests.next().unwrap().strip_prefix("summary ").unwrap();
        // only an unknown window needs a refused turn before the summary.
        assert_eq!(requests.count(), if window.is_some() { 3 } else { 4 });
        assert!(turn.contains("what was agreed"));
        assert!(turn.contains("apply one") && turn.contains("apply two"));
        assert_eq!(
            (
                turn.matches("describe this chart").count(),
                turn.matches(r#""type":"image""#).count(),
            ),
            (1, 1),
            "{window:?}"
        );
        assert!(!summary.contains("describe this chart"));
    }
}

#[test]
fn claude_compaction_keeps_all_steering_since_the_last_run() {
    let (root, manager, session, log) = claude_fixture(None);
    let hold = log.with_extension("hold");
    fs::write(&hold, "").unwrap();
    let words = "word ".repeat(3_500);
    session
        .submit("client", input(&format!("opening {words}")))
        .unwrap();
    wait(|| log.exists());
    for number in 1..=3 {
        session
            .submit("client", input(&format!("steer {number} {words}")))
            .unwrap();
    }
    fs::remove_file(hold).unwrap();
    ended(&session, 1);
    let requests = kinds(&log);
    let sent = fs::read_to_string(log).unwrap();
    let end = last_turn_end(&session);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
    assert_eq!(requests, ["turn", "turn", "summary", "turn"]);
    assert_eq!(end["status"], "done", "{end}");
    // both successful runs, the refusal and the summary.
    assert_eq!(end["usage"]["input_tokens"], 3 + 1 + 3 + 3);
    let last = sent.lines().last().unwrap();
    assert!(!last.contains("opening"));
    assert_eq!(last.matches("steer ").count(), 3);
}

#[test]
fn claude_compaction_stops_when_only_the_summary_and_unsent_input_remain() {
    let (root, manager, session, log) = claude_fixture_with_skills(Some(36_000), &["one", "two"]);
    for turn in 1..=2 {
        session
            .submit("client", input(&"word ".repeat(3_500)))
            .unwrap();
        ended(&session, turn);
    }
    // even on its own, the new input exceeds the fixture's limit.
    let large = format!("Use $one and $two. {}", "word ".repeat(13_000));
    session.submit("client", input(&large)).unwrap();
    ended(&session, 3);
    let requests = kinds(&log);
    let end = last_turn_end(&session);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
    assert_eq!(requests, ["turn", "turn", "summary", "turn"]);
    assert_eq!(end["status"], "error", "{end}");
}

#[test]
fn claude_compaction_keeps_the_question_of_a_turn_that_got_no_answer() {
    for interrupted in [false, true] {
        let (root, manager, session, log) = claude_fixture_with_skills(None, &["one", "two"]);
        let words = "word ".repeat(3_500);
        for turn in 1..=3 {
            session.submit("client", input(&words)).unwrap();
            ended(&session, turn);
        }
        // the summary fails, or the user stops the run before its answer.
        let block = log.with_extension(if interrupted { "hold" } else { "broken" });
        fs::write(&block, "").unwrap();
        let before = kinds(&log).len();
        let (mut question, _) = save_attachment::attached_input(&session, save_attachment::GIF);
        question.text = format!("Use $one and $two to describe this chart. {words}");
        session.submit("client", question).unwrap();
        if interrupted {
            wait(|| kinds(&log).len() > before);
            session.interrupt("client", "").unwrap();
        }
        ended(&session, 4);
        fs::remove_file(block).unwrap();
        session.submit("client", input("try again")).unwrap();
        ended(&session, 5);
        let end = last_turn_end(&session);
        let requests = kinds(&log);
        let sent = fs::read_to_string(log).unwrap();
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
        assert_eq!(end["status"], "done", "{end}");
        assert_eq!(requests[requests.len() - 2..], ["summary", "turn"]);
        let last = sent.lines().last().unwrap();
        assert_eq!(last.matches("describe this chart").count(), 1);
        assert_eq!(last.matches(r#""type":"image""#).count(), 1);
    }
}

#[test]
fn claude_compaction_keeps_an_unanswered_question_that_fits() {
    // the question alone is over the threshold, or earlier conversation that
    // an assistant inherited can be summarized instead.
    for (window, inherited, retry) in [(Some(16_000), false, 0), (None, true, 6_000)] {
        let (root, manager, session, log) = claude_fixture_with_skills(window, &["one", "two"]);
        if inherited {
            let id = session.id();
            let mut owner = lock(&session.inner);
            let mut description = owner.state.session.clone();
            description["assistant"] = json!({"chapter":2,"previous":id});
            owner.state.session = description;
            drop(owner);
            let old = ["user", "assistant", "user"].map(|role| {
                Arc::new(ev_protocol::model::Message {
                    role: role.into(),
                    text: "old ".repeat(2_000),
                    ..Default::default()
                })
            });
            session.assistant_history.set(old.to_vec()).unwrap();
        }
        let hold = log.with_extension("hold");
        fs::write(&hold, "").unwrap();
        let (mut question, _) = save_attachment::attached_input(&session, save_attachment::GIF);
        let words = "word ".repeat(if inherited { 3_500 } else { 6_000 });
        question.text = format!("Use $one and $two to describe this chart. {words}");
        session.submit("client", question).unwrap();
        wait(|| log.exists() && !kinds(&log).is_empty());
        session.interrupt("client", "").unwrap();
        ended(&session, 1);
        fs::remove_file(hold).unwrap();
        let again = format!("try again {}", "word ".repeat(retry));
        session.submit("client", input(&again)).unwrap();
        ended(&session, 2);
        let end = last_turn_end(&session);
        let sent = fs::read_to_string(log).unwrap();
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
        assert_eq!(end["status"], "done", "{end}");
        let last = sent.lines().last().unwrap();
        assert_eq!(last.matches("describe this chart").count(), 1);
        assert_eq!(last.matches(r#""type":"image""#).count(), 1);
    }
}

#[test]
fn claude_compaction_can_summarize_one_message_before_several_unsent_ones() {
    // the first turn never fits its model, or fits but leaves too little room.
    for (window, words, expected) in [
        (None, 13_000, ["turn", "turn", "summary", "turn"].as_slice()),
        (Some(16_000), 7_000, &["turn", "summary", "turn"]),
    ] {
        let (root, manager, session, log) = claude_fixture_with_skills(window, &["one", "two"]);
        session
            .submit("client", input(&"word ".repeat(words)))
            .unwrap();
        ended(&session, 1);
        session
            .submit("client", input("Use $one and $two on the first part only"))
            .unwrap();
        ended(&session, 2);
        let end = last_turn_end(&session);
        let requests = kinds(&log);
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
        assert_eq!(end["status"], "done", "{end}");
        assert_eq!(requests, expected);
    }
}

#[test]
fn a_claude_session_that_cannot_be_compacted_says_so_and_tries_again() {
    let (root, manager, session, log) = claude_fixture(None);
    let broken = root.join("requests.broken");
    fs::write(&broken, "").unwrap();
    let send = |turn| {
        let text = format!("part {turn} {}", "word ".repeat(3_500));
        session.submit("client", input(&text)).unwrap();
        ended(&session, turn);
        last_turn_end(&session)
    };
    for turn in 1..4 {
        assert_eq!(send(turn)["status"], "done");
    }
    let end = send(4);
    assert_eq!(end["status"], "error");
    let error = end["error"].as_str().unwrap();
    assert!(error.starts_with("compaction failed: "), "{error}");
    assert_eq!(kinds(&log)[3..], ["turn", "summary"]);
    fs::remove_file(broken).unwrap();
    assert_eq!(send(5)["status"], "done");
    assert_eq!(kinds(&log)[5..], ["turn", "summary", "turn"]);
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

#[test]
fn compaction_keeps_the_ordinary_split() {
    for automatic in [false, true] {
        let root = std::env::temp_dir().join(format!("ev-split-compaction-{}", new_id()));
        fs::create_dir(&root).unwrap();
        let (config, capture) = checkpoint_config(&root);
        let manager = Manager::open(config).unwrap();
        let session = inherited_volume(&manager, &new_id());
        use_model(&session, "checkpoint-model-a");
        converse(&session, 3);
        let before = lock(&capture.requests).clone();
        let prior = before.last().unwrap()["input"].as_array().unwrap();
        if automatic {
            capture.compact_next.store(true, Ordering::Release);
            converse_from(&session, 4, 4);
        } else {
            session.submit("client", compact_request()).unwrap();
            ended(&session, 4);
            converse_from(&session, 5, 5);
        }
        let requests = lock(&capture.requests).clone();
        assert_eq!(count(&session, "compact"), 1);
        assert_eq!(requests.len(), before.len() + 2);
        let compact = &requests[before.len()];
        let complete = &requests[before.len() + 1];
        for request in [compact, complete] {
            assert_eq!(request["model"], "checkpoint-model-a");
        }
        assert!(complete["input"].to_string().contains("opaque-fixture"));
        manager.shutdown().unwrap();
        drop(session);
        drop(manager);
        fs::remove_dir_all(root).unwrap();

        // the wire input is exactly the ordinary split: the prior turn's
        // answer is identical to the one before it.
        let compact_items = compact["input"].as_array().unwrap();
        let next_items = complete["input"].as_array().unwrap();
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
