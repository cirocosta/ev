//! A turn's provider calls reuse the messages its earlier calls decoded,
//! and the Codex adapter the encoding of what they sent; each request
//! still sends the bytes a fresh decode and encoding build.
use super::*;
use std::sync::{Weak, atomic::AtomicUsize};

/// Replies in turn, and compares each request with fresh builds.
#[derive(Clone)]
struct Comparing {
    replies: Arc<Mutex<VecDeque<Message>>>,
    session: Arc<OnceLock<Weak<Session>>>,
    compared: Arc<Mutex<Vec<Compared>>>,
    /// One adapter for every call, whose encodings each later call reuses.
    codex: Arc<ev_provider::codex::Codex>,
}
#[derive(Debug, Clone, Copy)]
struct Compared {
    messages: usize,
    /// The request's body is the body of the request the session builds
    /// afresh, decoding every message again.
    decoded: bool,
    /// What the adapter sends is the encoding of a body built afresh.
    encoded: bool,
}
impl Provider for Comparing {
    fn model(&self) -> &'static str {
        "test-model"
    }
    fn complete(
        &self,
        request: &Request,
        _cancel: &AtomicBool,
        _progress: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
        let session = self.session.get().and_then(Weak::upgrade).unwrap();
        let settings: Settings =
            serde_json::from_value(lock(&session.inner).state.session["settings"].clone()).unwrap();
        let fresh = session.request(&settings, &session.toolset());
        let codex = codex(&settings.model);
        let body = |request: &Request| serde_json::to_vec(&codex.body(request).unwrap()).unwrap();
        lock(&self.compared).push(Compared {
            messages: request.messages.len(),
            decoded: body(request) == body(&fresh),
            encoded: self.codex.encode(request, false).unwrap() == body(request),
        });
        Ok(Response {
            message: lock(&self.replies).pop_front().unwrap_or_else(|| Message {
                role: "assistant".into(),
                text: "done".into(),
                ..Message::default()
            }),
            ..Response::default()
        })
    }
}
fn codex(model: &str) -> ev_provider::codex::Codex {
    ev_provider::codex::Codex::new(ev_provider::codex::Config {
        model: model.into(),
        effort: String::new(),
        home: PathBuf::from("/nonexistent"),
        codex_home: PathBuf::from("/nonexistent"),
        version: "test".into(),
    })
    .unwrap()
}
impl RuntimeFactory for Comparing {
    fn provider(&self, _settings: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(self.clone()))
    }
}

impl Comparing {
    fn new(replies: Vec<Message>) -> Self {
        Self {
            replies: Arc::new(Mutex::new(replies.into())),
            session: Arc::default(),
            compared: Arc::default(),
            codex: Arc::new(codex("test-model")),
        }
    }
    /// A manager whose sessions this answers, and a session to answer.
    fn start(&self) -> (PathBuf, Manager, Arc<Session>) {
        let root = std::env::temp_dir().join(format!("ev-session-test-{}", new_id()));
        fs::create_dir(&root).unwrap();
        let mut config = private_config(root.join("sessions"));
        config.runtime = Some(Arc::new(self.clone()));
        let manager = Manager::open(config).unwrap();
        let session = manager
            .create(
                &new_id(),
                root.to_str().unwrap(),
                vec!["PATH=/usr/bin:/bin".into()],
                settings_for_test(),
                None,
            )
            .unwrap();
        self.session.set(Arc::downgrade(&session)).unwrap();
        (root, manager, session)
    }
}

#[test]
fn a_turns_requests_match_fresh_ones_byte_for_byte() {
    let call = |n: usize| Message {
        role: "assistant".into(),
        text: format!("step {n}"),
        tool_calls: vec![ToolCall {
            id: format!("call-{n}"),
            name: "shell".into(),
            arguments: json!({"action":"run","command":format!("printf 'output {n}'"),"yield_ms":1000}),
        }],
        ..Default::default()
    };
    let comparing = Comparing::new((0..4).map(call).collect());
    let (root, manager, session) = comparing.start();
    session.submit("client", input("run four steps")).unwrap();
    done(&session);
    let compared = lock(&comparing.compared).clone();
    // one call per step and the last; each sends more messages.
    assert_eq!(compared.len(), 5, "{compared:?}");
    assert!(
        compared
            .windows(2)
            .all(|pair| pair[0].messages < pair[1].messages)
    );
    assert!(
        compared.iter().all(|call| call.decoded && call.encoded),
        "{compared:?}"
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_message_changed_in_place_is_encoded_again() {
    let reply = |text: &str| Message {
        role: "assistant".into(),
        text: text.into(),
        ..Default::default()
    };
    let invalid = "```svg\n<svg><unclosed>\n```";
    let valid = "```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\"><rect width=\"10\" height=\"10\"/></svg>\n```";
    let comparing = Comparing::new(vec![reply(invalid), reply(valid), reply("done")]);
    let (root, manager, session) = comparing.start();
    // the repair request becomes a record of its outcome once it ends,
    // where the next turn's requests send it.
    session.submit("client", input("draw a diagram")).unwrap();
    done(&session);
    assert!(
        session
            .events()
            .iter()
            .any(|event| event["diagram_repair"]["status"] == "corrected")
    );
    session.submit("client", input("thanks")).unwrap();
    wait(|| lock(&comparing.compared).len() == 3);
    let compared = lock(&comparing.compared).clone();
    assert!(compared.iter().all(|call| call.encoded), "{compared:?}");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// Tool schemas are kept for the whole process, but what a session is
/// offered follows the session, whichever kind asked first or last.
#[test]
fn kept_schemas_offer_each_session_only_its_own() {
    let script = Script::default();
    let (root, manager, session) = fixture(&script);
    let tools = session.toolset();
    let plain = lock(&session.inner).state.session.clone();
    let with = |key: &str, value: Value| {
        let mut session = plain.clone();
        session[key] = value;
        session
    };
    let standing = with("assistant", json!({}));
    let named = with("assistant", json!({"owner":"a".repeat(32)}));
    let child = with("parent", json!({"session":new_id()}));
    // the same session, once it is the standing assistant and once not.
    for (description, all) in [
        (&plain, false),
        (&standing, true),
        (&named, false),
        (&standing, true),
        (&child, false),
        (&plain, false),
    ] {
        let specs = session.tool_specs(description, &tools);
        let offers = |name: &str| specs.iter().any(|tool| tool.name == name);
        for name in [
            ev_tools::sessions::SUBMIT,
            ev_tools::sessions::ANSWER,
            ev_tools::sessions::ARCHIVE_PREVIEW,
            ev_tools::sessions::ARCHIVE_APPLY,
        ] {
            assert_eq!(offers(name), all, "{name}: {description}");
        }
        assert_eq!(offers("ask"), description["parent"].is_null());
        let update = specs
            .iter()
            .find(|tool| tool.name == ev_tools::sessions::UPDATE)
            .unwrap();
        let edits = update.parameters["properties"].get("edits");
        assert_eq!(edits.is_some(), all, "{description}");
        assert_eq!(update.description.contains("edits"), all);
    }
    // the schema grants nothing: a call for the field it leaves out is
    // refused where it would run.
    let info = session.info();
    script.reply(Message {
        role: "assistant".into(),
        tool_calls: vec![ToolCall {
            id: "c".into(),
            name: ev_tools::sessions::UPDATE.into(),
            arguments: json!({"edits":[{
                "session":info["id"],"incarnation":info["incarnation"],"operation_id":new_id(),
                "title":{"revision":0,"text":"Taken over"},
            }]}),
        }],
        ..Message::default()
    });
    session.submit("client", input("rename it")).unwrap();
    done(&session);
    let requests = script.requests();
    let result = requests.last().unwrap().messages.last().unwrap();
    assert_eq!(result.role, "tool");
    assert!(
        result.text.contains("only the standing assistant"),
        "{}",
        result.text
    );
    assert_ne!(text(&session.info()["meta"], "title"), "Taken over");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
/// A prompt is recorded again whenever what the model is offered differs
/// from the latest record, and the record holds just what it was offered.
#[test]
fn a_changed_tool_list_is_recorded_as_offered() {
    let (root, manager, session) = fixture(&Script::default());
    session
        .append(
            &mut lock(&session.inner),
            "turn.start",
            "turn_start",
            json!({"id":"capture"}),
            AppendClass::Normal,
        )
        .unwrap();
    let tool = |name: &str, field: &str| ev_protocol::model::ToolSpec {
        name: name.into(),
        description: "d".into(),
        parameters: json!({"properties":{field:{"type":"string"}}}).into(),
    };
    let fixed = tool("fixed", "path");
    let shared = fixed.clone();
    let records = || {
        let events = session.events();
        events
            .iter()
            .filter(|event| event["type"] == "prompt")
            .map(|event| event["prompt"].clone())
            .collect::<Vec<_>>()
    };
    let mut expected = 0;
    for (tools, scope) in [
        (vec![fixed.clone(), tool("connector", "secret")], "system"),
        // a connector's schema loses a field, then the connector goes.
        (vec![fixed.clone(), tool("connector", "public")], "system"),
        (vec![fixed.clone()], "system"),
        (vec![], "system"),
        // the same tools again, by another name, in another order.
        (vec![shared, tool("connector", "secret")], "system"),
        (vec![fixed.clone(), tool("other", "secret")], "system"),
        (vec![tool("other", "secret"), fixed.clone()], "system"),
        (vec![tool("other", "secret"), fixed], "diagram"),
    ] {
        let request = Request {
            instructions: "policy".into(),
            tools,
            ..Request::default()
        };
        expected += 1;
        for _ in 0..2 {
            session.capture_prompt(&request, scope).unwrap();
            let records = records();
            assert_eq!(records.len(), expected);
            let latest = records.last().unwrap();
            assert_eq!(latest["tools"], json!(request.tools));
            assert_eq!(latest["scope"], scope);
        }
    }
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_prompt_with_unchanged_tools_still_tracks_its_instruction_sources() {
    let (root, manager, session) = fixture(&Script::default());
    let request = Request {
        instructions: "policy".into(),
        tools: vec![ev_protocol::model::ToolSpec {
            name: "read_fixture".into(),
            description: "read fixture".into(),
            parameters: json!({"type":"object"}).into(),
        }],
        ..Request::default()
    };
    for path in ["first", "second"] {
        append_event(&session, "turn.start", "turn_start", json!({"id":path}));
        lock(&session.inner).named_turn_sources = Some(crate::assistant::TurnSources {
            instructions: request.instructions.clone(),
            sources: vec![ev_protocol::InstructionSource {
                path: path.into(),
                text: request.instructions.clone(),
            }],
        });
        session.capture_prompt(&request, "system").unwrap();
        let prompt = &session.events().pop().unwrap()["prompt"];
        assert_eq!(prompt["turn"], path);
        assert_eq!(prompt["instruction_sources"][0]["path"], path);
        let captured = session.events().len();
        session.capture_prompt(&request, "system").unwrap();
        assert_eq!(session.events().len(), captured);
        append_event(
            &session,
            "turn.end",
            "turn_end",
            json!({"id":path, "status":"done"}),
        );
    }
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn recovery_keeps_the_usage_its_open_turn_recorded() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    // an earlier turn's spend is already in that turn's total.
    session.submit("client", input("earlier")).unwrap();
    done(&session);
    let before = lock(&session.inner).state.view.usage;
    append_event(&session, "turn.start", "turn_start", json!({"id":"open"}));
    let reply = |input_tokens| json!({"role":"assistant","text":"partial","call":{"start":"2026-01-01T00:00:00Z","usage":{"input_tokens":input_tokens,"output_tokens":1}}});
    session.record(reply(10)).unwrap();
    session.record(reply(20)).unwrap();
    append_event(
        &session,
        "compact.attempt",
        "compact_attempt",
        json!({"turn":"open","started":"2026-01-01T00:00:00Z","attempt":1,"phase":"finished","timeout_ms":1,
            "call":{"start":"2026-01-01T00:00:00Z","usage":{"input_tokens":5,"output_tokens":1}}}),
    );
    session.recover(&mut lock(&session.inner)).unwrap();
    let events = session.events();
    let end = events.iter().rfind(|event| event["type"] == "turn.end");
    assert_eq!(end.unwrap()["turn_end"]["usage"]["input_tokens"], 35);
    assert_eq!(
        lock(&session.inner).state.view.usage.input_tokens,
        before.input_tokens + 35
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// Makes providers of a script, each holding `alive` for as long as it lives.
struct Lent {
    script: Script,
    alive: Arc<()>,
    made: Arc<AtomicUsize>,
}
struct Loan(Script, #[expect(dead_code)] Arc<()>);
impl Provider for Loan {
    fn model(&self) -> &'static str {
        "test-model"
    }
    fn complete(
        &self,
        request: &Request,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
        self.0.complete(request, cancel, progress)
    }
}
impl RuntimeFactory for Lent {
    fn provider(&self, _settings: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        self.made.fetch_add(1, Ordering::AcqRel);
        Ok(Box::new(Loan(self.script.clone(), self.alive.clone())))
    }
}
/// An adapter keeps the encoded history of its calls, so it has to go when
/// its turn does.
#[test]
fn a_turn_ends_with_its_provider_dropped() {
    let script = Script::default();
    let alive = Arc::new(());
    let made = Arc::new(AtomicUsize::new(0));
    let (root, manager, session) = fixture_with(Arc::new(Lent {
        script: script.clone(),
        alive: alive.clone(),
        made: made.clone(),
    }));
    // the test's and the factory's.
    let gone = || wait(|| Arc::strong_count(&alive) == 2);
    for (turn, end) in ["answered", "failed", "cancelled", "answered"]
        .into_iter()
        .enumerate()
    {
        if end == "failed" {
            *lock(&script.failure) = Some(Error::Protocol("broken".into()));
        }
        script.release.store(end != "cancelled", Ordering::Release);
        let sent = input(end);
        session.submit("client", sent.clone()).unwrap();
        if end == "cancelled" {
            wait(|| script.requests().len() == turn + 1);
            assert_eq!(Arc::strong_count(&alive), 3);
            session.interrupt("client", "").unwrap();
        }
        wait_for_input_turn(&session, &sent.id);
        gone();
        assert_eq!(made.load(Ordering::Acquire), turn + 1, "{end}");
    }
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// What an adapter keeps of an image goes with the turn, which a close ends
/// before the session, and with it the image's file, can be deleted.
#[test]
fn a_deleted_sessions_images_are_kept_nowhere() {
    let script = Script::default();
    script.release.store(false, Ordering::Release);
    let alive = Arc::new(());
    let (root, manager, session) = fixture_with(Arc::new(Lent {
        script: script.clone(),
        alive: alive.clone(),
        made: Arc::default(),
    }));
    let gif: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";
    let image = session.put_blob(gif).unwrap();
    let reference = text(&image, "ref").to_owned();
    let mut sent = input("look");
    sent.attachments = vec![serde_json::from_value(image).unwrap()];
    session.submit("client", sent).unwrap();
    wait(|| script.requests().len() == 1);
    let request = script.requests().pop().unwrap();
    let blobs = request.blobs.clone().unwrap();
    assert!(blobs.read(&reference).is_ok());
    // a warm adapter must see the same bytes as a fresh read, even if the
    // file disappears or its contents change before the turn ends.
    let adapter = codex("test-model");
    let encode = || adapter.encode(&request, false).unwrap();
    let shown = encode();
    assert_eq!(shown, encode());
    let path = session.blob_directory().join(&reference);
    fs::remove_file(&path).unwrap();
    let missing = serde_json::to_vec(&adapter.body(&request).unwrap()).unwrap();
    assert_ne!(missing, shown);
    assert_eq!(encode(), missing);
    session.put_blob(gif).unwrap();
    assert_eq!(encode(), shown);
    fs::write(&path, vec![0; gif.len()]).unwrap();
    assert_eq!(encode(), missing);
    session.put_blob(gif).unwrap();
    assert_eq!(encode(), shown);
    let id = session.id();
    // the test's, the factory's and the provider's.
    assert_eq!(Arc::strong_count(&alive), 3);
    assert!(manager.delete(&id).is_err(), "deleted with a turn open");
    session.close("client").unwrap();
    wait(|| Arc::strong_count(&alive) == 2);
    manager.delete(&id).unwrap();
    assert!(!root.join(format!("sessions/{id}.blobs")).exists());
    assert!(blobs.read(&reference).is_err());
    assert_eq!(encode(), missing);
    assert_eq!(script.requests().len(), 1);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
