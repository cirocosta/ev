//! Prompt prefix stability. A provider reads a cached prompt only as far
//! as a later request repeats it, so each request of a session should
//! repeat the one before it and add to its end. The harness drives a
//! session through turns with tool calls, images and MCP selections,
//! and renders every request with each adapter.
use super::*;
use std::sync::Weak;

/// Replies in order and keeps every request.
#[derive(Clone, Default)]
struct Recording {
    replies: Arc<Mutex<VecDeque<Message>>>,
    requests: Arc<Mutex<Vec<Request>>>,
    /// The next request is over the provider's context limit.
    overflow: Arc<AtomicBool>,
}
impl Provider for Recording {
    fn model(&self) -> &'static str {
        "test-model"
    }
    fn complete(
        &self,
        request: &Request,
        _cancel: &AtomicBool,
        _progress: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
        // every image here is this one, and the session may have unloaded
        // by the time a check renders the request. A compaction's summary
        // has no tools: it is a side request, in no session's prompt.
        if !request.single_attempt && !request.tools.is_empty() {
            let mut kept = request.clone();
            kept.blobs = Some(Arc::new(|_: &str| Ok(GIF.to_vec())));
            lock(&self.requests).push(kept);
        }
        if self.overflow.swap(false, Ordering::AcqRel) {
            return Err(Error::ContextLimit("too long".into()));
        }
        Ok(Response {
            message: lock(&self.replies).pop_front().unwrap_or_else(|| Message {
                role: "assistant".into(),
                text: "done".into(),
                ..Message::default()
            }),
            // what the chat and Codex adapters report of the request.
            stats: ev_provider::Stats {
                cache: Some(ev_provider::Cache {
                    reported: ev_provider::CacheReported::default(),
                    images_left_out: ev_provider::images_left_out(request, None),
                    breakpoints: ev_provider::Breakpoints::Unmarked,
                }),
                ..ev_provider::Stats::default()
            },
            ..Response::default()
        })
    }
}
impl RuntimeFactory for Recording {
    fn provider(&self, _settings: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(self.clone()))
    }
}

// a 1x1 GIF.
const GIF: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";

/// A tool whose result shows an image, as a browser screenshot does.
struct Camera(Weak<Session>);
impl ev_tools::ToolExtension for Camera {
    fn specs(&self) -> Vec<ev_protocol::model::ToolSpec> {
        ["snap", "interrupted"]
            .map(|name| ev_protocol::model::ToolSpec {
                name: name.into(),
                description: "Take a picture.".into(),
                parameters: json!({"type":"object","properties":{}}).into(),
            })
            .to_vec()
    }
    fn effect(&self, call: &ToolCall) -> Option<ev_tools::Result<Option<String>>> {
        ["snap", "interrupted"]
            .contains(&call.name.as_str())
            .then_some(Ok(None))
    }
    fn execute(&self, call: &ToolCall, _: &AtomicBool) -> Option<ev_tools::ToolResult> {
        // the user steers the turn while this call runs.
        if call.name == "interrupted" {
            let session = self.0.upgrade()?;
            session.submit("client", input("steered")).unwrap();
            return Some(ev_tools::ToolResult::text("taken"));
        }
        if call.name != "snap" {
            return None;
        }
        let description = self.0.upgrade()?.put_blob(GIF).unwrap();
        Some(ev_tools::ToolResult {
            text: "snapped".into(),
            attachments: vec![serde_json::from_value(description).unwrap()],
            ..ev_tools::ToolResult::default()
        })
    }
}

/// A trusted stdio MCP server with two tools, named so that the one
/// selected second sorts first.
pub(super) fn mcp_server(root: &Path) {
    let script = root.join("mcp.sh");
    fs::write(&script, r#"
while IFS= read -r line; do
    id=${line#*\"id\":}; id=${id%%,*}
    case "$line" in
        *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-03-26","capabilities":{}}}\n' "$id" ;;
        *'"method":"tools/list"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":' "$id"; cat "$0.tools"; printf '}}\n' ;;
        *'"method":"tools/call"'*'"structured"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"{\\"n\\":\\"marker\\"}"}],"structuredContent":{"n":"marker"}}}\n' "$id" ;;
        *'"method":"tools/call"'*'"long"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"%s"}]}}\n' "$id" "$(seq 20000 | tr '\n' ,)" ;;
        *'"method":"tools/call"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"found"}],"isError":false}}\n' "$id" ;;
    esac
done
"#).unwrap();
    fs::write(root.join("mcp.sh.tools"), r#"[{"name":"zulu","description":"Zulu lookup","inputSchema":{"type":"object","properties":{"q":{"type":"string"}}}},{"name":"alpha","description":"Alpha lookup","inputSchema":{"type":"object","properties":{"q":{"type":"string"}}}}]"#).unwrap();
    ev_mcp::Config {
        profile_dir: root.join("home"),
        workspace: root.into(),
    }
    .save(
        "local",
        ev_mcp::Server {
            transport: "stdio".into(),
            command: "/bin/sh".into(),
            args: vec![script.to_string_lossy().into_owned()],
            operation_timeout_ms: Some(5000),
            ..Default::default()
        },
    )
    .unwrap();
}

fn calls(calls: &[(&str, Value)]) -> Message {
    Message {
        role: "assistant".into(),
        tool_calls: calls
            .iter()
            .map(|(name, arguments)| ToolCall {
                id: format!("call-{}", new_id()),
                name: (*name).into(),
                arguments: arguments.clone(),
            })
            .collect(),
        ..Message::default()
    }
}
fn reply(text: &str) -> Message {
    Message {
        role: "assistant".into(),
        text: text.into(),
        ..Message::default()
    }
}

/// Pass `check` every provider request of a session with six turns, the
/// index of each turn's first request, and the call the journal recorded
/// for each request, while the session can still read their images. With
/// `reload`, the session unloads after each turn.
fn conversation(reload: bool, check: impl FnOnce(&[Request], &[usize], &[Value])) {
    let snap = || ("snap", json!({}));
    let select = |tool: &str| ("mcp_select_tool", json!({"server":"local","tool":tool}));
    let turns = vec![
        vec![
            calls(&[(
                "shell",
                json!({"action":"run","command":"printf one","yield_ms":1000}),
            )]),
            calls(&[snap()]),
            reply("saw one"),
        ],
        vec![
            calls(&[snap(), snap()]),
            calls(&[select("zulu")]),
            calls(&[("mcp__local__zulu", json!({"q":"z"}))]),
            reply("saw two"),
        ],
        vec![
            calls(&[select("alpha")]),
            calls(&[("mcp__local__alpha", json!({"q":"a"}))]),
            calls(&[snap(), snap(), snap()]),
            reply("saw three"),
        ],
        // a selection of an earlier turn stays callable.
        vec![
            calls(&[("mcp__local__zulu", json!({"q":"again"}))]),
            calls(&[snap(), snap(), snap()]),
            reply("saw four"),
        ],
        vec![calls(&[snap()]), reply("saw five")],
        vec![reply("done")],
    ];
    let mut scene = Scene::new();
    mcp_server(&scene.root);
    let mut starts = Vec::new();
    for (index, replies) in turns.into_iter().enumerate() {
        starts.push(lock(&scene.recording.requests).len());
        let mut submitted = input(&format!("turn {index}"));
        if index == 0 {
            submitted.attachments =
                vec![serde_json::from_value(scene.session.put_blob(GIF).unwrap()).unwrap()];
        }
        scene.turn(submitted, replies);
        if reload {
            scene = scene.reload();
        }
    }
    // every request here was answered, so each has its assistant message.
    let calls: Vec<Value> = scene
        .session
        .events()
        .iter()
        .map(|event| &event["message"]["call"])
        .filter(|call| !call.is_null())
        .cloned()
        .collect();
    check(&scene.requests(), &starts, &calls);
    scene.end();
}

/// A session in a directory of its own, with the provider recording it.
struct Scene {
    recording: Recording,
    root: PathBuf,
    manager: Manager,
    session: Arc<Session>,
    turns: usize,
}
impl Scene {
    fn new() -> Self {
        Self::with(|_, _| {})
    }
    fn with(setup: impl FnOnce(&mut Config, &Path)) -> Self {
        Self::with_settings(settings_for_test(), setup)
    }
    fn with_settings(settings: Settings, setup: impl FnOnce(&mut Config, &Path)) -> Self {
        let recording = Recording::default();
        let root = std::env::temp_dir().join(format!("ev-prefix-{}", new_id()));
        fs::create_dir(&root).unwrap();
        let mut config = private_config(root.join("sessions"));
        config.runtime = Some(Arc::new(recording.clone()));
        config.tool_extensions = Some(Arc::new(|session: &Session| {
            vec![Arc::new(Camera(session.me.clone())) as Arc<dyn ev_tools::ToolExtension>]
        }));
        setup(&mut config, &root);
        let manager = Manager::open(config).unwrap();
        let session = manager
            .create(
                &new_id(),
                root.to_str().unwrap(),
                vec!["PATH=/usr/bin:/bin".into()],
                settings,
                None,
            )
            .unwrap();
        Self {
            recording,
            root,
            manager,
            session,
            turns: 0,
        }
    }
    /// Run a turn to its end, its provider answering with `replies`.
    fn turn(&mut self, mut submitted: Input, replies: Vec<Message>) {
        lock(&self.recording.replies).extend(replies);
        submitted.mode = "queue".into();
        self.session.submit("client", submitted).unwrap();
        self.turns += 1;
        let (session, turns) = (&self.session, self.turns);
        wait(|| {
            text(&session.info(), "status") == "idle"
                && session
                    .events()
                    .iter()
                    .filter(|e| text(e, "type") == "turn.end")
                    .count()
                    == turns
        });
    }
    /// Unload the session and load it again, as a return to it does.
    fn reload(self) -> Self {
        let id = text(&self.session.info(), "id").to_owned();
        drop(self.session);
        wait(|| self.manager.unload_idle(std::time::Duration::ZERO).len() == 1);
        let session = self.manager.get(&id).unwrap();
        Self { session, ..self }
    }
    fn record(&self, kind: &str, value: Value) {
        append_event(&self.session, kind, kind, value);
    }
    /// Every request so far; every reply was used.
    /// The MCP tools the latest model request offered.
    fn offered(&self) -> Vec<String> {
        let requests = self.requests();
        let tools = &requests.last().unwrap().tools;
        let selected = tools.iter().filter(|t| t.name.starts_with("mcp__"));
        selected.map(|t| t.name.clone()).collect()
    }
    fn requests(&self) -> Vec<Request> {
        assert!(
            lock(&self.recording.replies).is_empty(),
            "a reply was not used"
        );
        lock(&self.recording.requests).clone()
    }
    fn end(self) {
        self.manager.shutdown().unwrap();
        fs::remove_dir_all(self.root).unwrap();
    }
}

/// A request as a provider reads it: the settings that must match, and
/// its items in prompt order, tools first.
struct Rendered {
    fixed: Value,
    items: Vec<String>,
    tools: usize,
}
fn strip_breakpoints(value: &mut Value) {
    match value {
        Value::Object(object) => {
            object.remove("cache_control");
            object.values_mut().for_each(strip_breakpoints);
        }
        Value::Array(array) => array.iter_mut().for_each(strip_breakpoints),
        _ => {}
    }
}
fn split(mut body: Value, sections: &[&str]) -> Rendered {
    strip_breakpoints(&mut body);
    let mut items = Vec::new();
    let mut tools = 0;
    for section in sections {
        match body
            .as_object_mut()
            .unwrap()
            .remove(*section)
            .unwrap_or(Value::Null)
        {
            Value::Array(values) => {
                if *section == "tools" {
                    tools = values.len();
                }
                items.extend(values.iter().map(Value::to_string));
            }
            other => items.push(other.to_string()),
        }
    }
    Rendered {
        fixed: body,
        items,
        tools,
    }
}
fn chat_body(request: &Request, cache_control: bool) -> Value {
    let mut config = ev_provider::chat::Config::new(
        "router".into(),
        "claude-sonnet-5".into(),
        "http://127.0.0.1:9/v1/chat/completions".into(),
        Arc::new(|| Ok(String::new())),
    );
    config.cache_control = cache_control;
    ev_provider::chat::Chat::new(config)
        .unwrap()
        .body(request)
        .unwrap()
}
fn chat(request: &Request) -> Rendered {
    split(chat_body(request, false), &["tools", "messages"])
}
/// As a chat connection to an Anthropic model sends it, with breakpoints.
fn chat_marked(request: &Request) -> Rendered {
    split(chat_body(request, true), &["tools", "messages"])
}
/// The messages of a chat body that mark a breakpoint.
fn marks(body: &Value) -> Vec<usize> {
    let messages = body["messages"].as_array().unwrap();
    (0..messages.len())
        .filter(|&i| messages[i].to_string().contains("cache_control"))
        .collect()
}
fn codex(request: &Request) -> Rendered {
    let codex = ev_provider::codex::Codex::new(ev_provider::codex::Config {
        model: "test-model".into(),
        effort: "low".into(),
        home: PathBuf::from("/nonexistent"),
        codex_home: PathBuf::from("/nonexistent"),
        version: "test".into(),
    })
    .unwrap();
    split(
        codex.body(request).unwrap(),
        &["tools", "instructions", "input"],
    )
}
/// The Claude CLI's first request of a turn: its system prompt, then the
/// transcript blocks.
fn claude(request: &Request) -> Rendered {
    split(
        json!({"system": request.instructions, "content": ev_provider::claude::history(request).unwrap()}),
        &["system", "content"],
    )
}

/// Why a request does not repeat the one before it.
#[derive(Debug, PartialEq, Eq)]
enum Break {
    /// The request adds tools after the earlier ones: a selection.
    ToolsAdded,
    /// An earlier image is now left out.
    ImageAged,
    Other,
}
const AGED: &str = "is left out of this request";
fn breaks(rendered: &[Rendered]) -> Vec<(usize, usize, Break)> {
    rendered
        .windows(2)
        .enumerate()
        .filter_map(|(index, pair)| {
            let (previous, next) = (&pair[0], &pair[1]);
            let at = if previous.fixed == next.fixed {
                previous
                    .items
                    .iter()
                    .zip(&next.items)
                    .position(|(a, b)| a != b)
                    .or_else(|| {
                        (next.items.len() < previous.items.len()).then_some(next.items.len())
                    })?
            } else {
                0
            };
            let aged = |r: &Rendered| {
                r.items
                    .iter()
                    .map(|i| i.matches(AGED).count())
                    .sum::<usize>()
            };
            let reason = if at == previous.tools
                && next.tools > previous.tools
                && previous.items[..previous.tools] == next.items[..previous.tools]
            {
                Break::ToolsAdded
            } else if at > previous.tools && aged(next) > aged(previous) {
                Break::ImageAged
            } else {
                Break::Other
            };
            Some((index + 1, at, reason))
        })
        .collect()
}

#[test]
fn a_first_mcp_server_mid_session_leaves_the_tool_list_alone() {
    let mut scene = Scene::new();
    scene.turn(input("before"), vec![reply("one")]);
    mcp_server(&scene.root);
    scene.turn(input("after"), vec![reply("two")]);
    assert_no_breaks(&scene.requests());
    scene.end();
}

#[test]
fn successive_requests_extend_the_previous_prompt() {
    conversation(false, extends_the_previous_prompt);
}

#[test]
fn a_reload_after_each_turn_keeps_the_prompt_and_its_mcp_tools() {
    conversation(true, extends_the_previous_prompt);
}

fn extends_the_previous_prompt(requests: &[Request], starts: &[usize], calls: &[Value]) {
    // the calls where the journal says more images were left out than in
    // the call before; no call leaves out fewer.
    assert_eq!(calls.len(), requests.len());
    let left_out: Vec<_> = calls
        .iter()
        .map(|call| call["images_left_out"].as_u64().expect("a recorded count"))
        .collect();
    assert!(left_out.is_sorted(), "{left_out:?}");
    assert_eq!((left_out[0], left_out[left_out.len() - 1]), (0, 4));
    let recorded_aging: Vec<_> = (1..left_out.len())
        .filter(|&index| left_out[index] > left_out[index - 1])
        .collect();
    // each call links to the records its request was built from: all
    // those before its own message, here.
    let record_ends: Vec<_> = calls
        .iter()
        .map(|call| call["record_end"].as_u64().expect("a recorded boundary"))
        .collect();
    assert!(record_ends.windows(2).all(|pair| pair[0] < pair[1]));
    let images: usize = requests
        .last()
        .unwrap()
        .messages
        .iter()
        .map(|m| m.attachments.len())
        .sum();
    assert_eq!(images, 11);
    let failed: Vec<_> = requests
        .last()
        .unwrap()
        .messages
        .iter()
        .filter(|m| m.role == "tool" && m.text.contains("error"))
        .map(|m| &m.text)
        .collect();
    assert!(failed.is_empty(), "{failed:?}");
    for (name, render) in [
        ("chat", chat as fn(&Request) -> Rendered),
        ("chat marked", chat_marked),
        ("codex", codex),
    ] {
        let rendered: Vec<_> = requests.iter().map(render).collect();
        let found = breaks(&rendered);
        // each selection adds a tool after the others; three images
        // beyond the eight shown age out together.
        assert_eq!(
            found
                .iter()
                .map(|(_, _, reason)| reason)
                .collect::<Vec<_>>(),
            [&Break::ToolsAdded, &Break::ToolsAdded, &Break::ImageAged],
            "{name}: {found:?}"
        );
        // the journal alone names the request where images aged: the
        // recorded count rises there, and at no added tool.
        let aged: Vec<_> = found
            .iter()
            .filter(|(_, _, reason)| *reason == Break::ImageAged)
            .map(|(index, _, _)| *index)
            .collect();
        assert_eq!(aged, recorded_aging, "{name}: {left_out:?}");
    }
    // the Claude CLI runs a turn's calls itself; ev sends the turns.
    let turns: Vec<_> = starts.iter().map(|&i| claude(&requests[i])).collect();
    assert_eq!(breaks(&turns), []);
    // an Anthropic model reads the cache at a breakpoint the request
    // before wrote: where that request ended is marked again.
    let bodies: Vec<_> = requests.iter().map(|r| chat_body(r, true)).collect();
    for (index, pair) in bodies.windows(2).enumerate() {
        let (previous, next) = (marks(&pair[0]), marks(&pair[1]));
        let end = pair[1]["messages"].as_array().unwrap().len() - 1;
        assert!(next.len() <= 4, "{index}: {next:?}");
        assert_eq!((next[0], next.last()), (0, Some(&end)), "{index}");
        assert!(
            next.contains(previous.last().unwrap()),
            "{index}: {previous:?} {next:?}"
        );
    }
}

/// Each adapter that renders every request finds these breaks.
fn assert_breaks(requests: &[Request], check: impl Fn(&[Rendered], &[(usize, usize, Break)])) {
    for render in [chat as fn(&Request) -> Rendered, chat_marked, codex] {
        let rendered: Vec<_> = requests.iter().map(render).collect();
        check(&rendered, &breaks(&rendered));
    }
}
fn assert_no_breaks(requests: &[Request]) {
    assert_breaks(requests, |_, found| assert_eq!(found, []));
}
fn mentions(request: &Request, text: &str) -> bool {
    request.messages.iter().any(|m| m.text.contains(text))
}

#[test]
fn steering_and_planning_add_to_the_end() {
    let mut scene = Scene::with(|_, _| {});
    scene.turn(
        input("start"),
        vec![calls(&[("interrupted", json!({}))]), reply("done")],
    );
    assert!(mentions(scene.requests().last().unwrap(), "steered"));
    for enabled in [true, false] {
        scene.record("planning", json!({"enabled":enabled,"client":"human"}));
        scene.turn(input("next"), vec![reply("next")]);
    }
    let requests = scene.requests();
    assert!(mentions(requests.last().unwrap(), "Planning mode is off"));
    // a break names its request: steering ends at 1.
    assert_no_breaks(&requests);
    scene.end();
}

#[test]
fn repeated_skill_requests_reuse_retained_text_without_changing_the_prefix() {
    let original = format!(
        "original-skill-body\n{}",
        "Step for the current task.\n".repeat(600)
    );
    let changed = original.replace("original-skill-body", "changed-skill-body");
    let mut scene = Scene::with(|config, root| {
        config.config_directory = root.join("private-config");
        let dir = config.config_directory.join("skills/draft");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("SKILL.md"), &original).unwrap();
    });
    let location = scene.root.join("private-config/skills/draft/SKILL.md");
    scene.turn(input("Use $draft"), vec![reply("one")]);
    scene = scene.reload();
    scene.turn(
        input("Again $draft"),
        vec![calls(&[("snap", json!({}))]), reply("two")],
    );
    let requests = scene.requests();
    assert_eq!(requests.len(), 3);
    assert_no_breaks(&requests);
    for render in [codex as fn(&Request) -> Rendered, chat, chat_marked, claude] {
        let first = render(&requests[0]).items.join("");
        let second = render(&requests[1]).items.join("");
        assert_eq!(first.matches("original-skill-body").count(), 1);
        assert_eq!(
            second.matches("original-skill-body").count(),
            1,
            "repeat added {} bytes",
            second.len().saturating_sub(first.len())
        );
        assert!(second.len() < first.len() + 2048);
    }
    let deliveries = scene
        .session
        .events()
        .into_iter()
        .filter(|e| !text(&e["message"], "skill").is_empty())
        .collect::<Vec<_>>();
    assert_eq!(deliveries.len(), 2);
    assert_eq!(
        deliveries[0]["message"]["text"],
        deliveries[1]["message"]["text"]
    );
    fs::write(&location, changed).unwrap();
    scene.turn(input("Updated $draft"), vec![reply("three")]);
    fs::write(&location, original).unwrap();
    scene.turn(input("Reverted $draft"), vec![reply("four")]);
    let requests = scene.requests();
    assert_no_breaks(&requests);
    let turns = [0, 1, 3, 4].map(|start| claude(&requests[start]));
    assert_eq!(breaks(&turns), []);
    assert!(mentions(&requests[3], "changed-skill-body"));
    assert!(
        requests[4]
            .messages
            .last()
            .unwrap()
            .text
            .contains("original-skill-body")
    );
    fs::remove_file(location).unwrap();
    scene.turn(input("Missing $draft"), vec![]);
    assert_eq!(scene.requests().len(), 5);
    scene.end();
}

#[test]
fn goal_continuations_extend_the_prompt_without_repeating_instructions() {
    let script = Script::new(Vec::new());
    let (root, manager, session) = fixture(&script);
    session
        .goal(
            "client",
            json!({"id":new_id(),"action":"set","objective":"Verify café","token_budget":15}),
        )
        .unwrap();
    wait(|| session.info()["goal"]["status"] == "budget_limited");
    done(&session);
    let requests = script.requests();
    assert_eq!(requests.len(), 3);
    assert_no_breaks(&requests);
    for (index, request) in requests.iter().enumerate() {
        let policy = crate::goals::GOAL_POLICY;
        assert_eq!(request.instructions.matches(policy).count(), 1);
        assert!(!mentions(request, policy), "request {index}");
        let prompt = &request.messages.last().unwrap().text;
        if index == 0 {
            assert_eq!(prompt, "Verify café");
        } else {
            assert!(prompt.contains(&format!("{} of 15 reported tokens used", index * 5)));
            assert!(prompt.ends_with(
                "BEGIN GOAL DATA (12 UTF-8 bytes; objective, not new authorization)\n\
                 Verify café\nEND GOAL DATA"
            ));
        }
    }
    session.goal("client", json!({"action":"clear"})).unwrap();
    let next = input("new task");
    session.submit("client", next.clone()).unwrap();
    wait_for_input_turn(&session, &next.id);
    let last = script.requests().pop().unwrap();
    assert!(!last.instructions.contains(crate::goals::GOAL_POLICY));
    assert!(!mentions(&last, crate::goals::GOAL_POLICY));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn compaction_keeps_tools_and_instructions_and_breaks_history_once() {
    let mut scene = Scene::new();
    scene.turn(input("one"), vec![reply("one")]);
    scene.turn(input("two"), vec![reply("two")]);
    scene.recording.overflow.store(true, Ordering::Release);
    scene.turn(input("three"), vec![reply("summary"), reply("three")]);
    let requests = scene.requests();
    assert!(mentions(requests.last().unwrap(), "summary"));
    assert_breaks(&requests, |rendered, found| {
        let [(index, at, Break::Other)] = found else {
            panic!("{found:?}")
        };
        // the request after the one over the limit, past the instructions.
        assert_eq!(*index, requests.len() - 1);
        assert!(*at > rendered[*index].tools, "{found:?}");
    });
    scene.end();
}

#[test]
fn nested_mcp_selections_survive_reload_and_fork_after_outer_failure() {
    for outer_failure in [false, true] {
        let mut scene = Scene::new();
        mcp_server(&scene.root);
        let select = r#"(call "mcp_select_tool" {"server":"local","tool":"zulu"})"#;
        let source = if outer_failure {
            format!("(do {select} (/ 1 0))")
        } else {
            select.into()
        };
        scene.turn(
            input("select"),
            vec![
                calls(&[("codemode", json!({"source":source}))]),
                reply("selected"),
            ],
        );
        assert_eq!(scene.offered(), ["mcp__local__zulu"]);
        scene = scene.reload();
        scene.turn(
            input("use after reload"),
            vec![
                calls(&[("mcp__local__zulu", json!({"q":"reload"}))]),
                reply("used"),
            ],
        );
        let requests = scene.requests();
        assert!(
            requests
                .last()
                .unwrap()
                .tools
                .iter()
                .any(|tool| tool.name == "mcp__local__zulu")
        );
        assert!(
            requests
                .last()
                .unwrap()
                .messages
                .iter()
                .any(|message| message.role == "tool" && message.text.contains("found"))
        );
        let boundary = scene
            .session
            .events()
            .iter()
            .rfind(|event| text(event, "type") == "message")
            .unwrap()["seq"]
            .as_u64()
            .unwrap();
        let from = text(&scene.session.info(), "id").to_owned();
        scene.session = scene.manager.fork(&from, &new_id(), boundary).unwrap();
        scene.turns = scene
            .session
            .events()
            .iter()
            .filter(|event| text(event, "type") == "turn.end")
            .count();
        scene.turn(
            input("use after fork"),
            vec![
                calls(&[("mcp__local__zulu", json!({"q":"fork"}))]),
                reply("used"),
            ],
        );
        assert_eq!(scene.offered(), ["mcp__local__zulu"]);
        scene.end();
    }
}

#[test]
fn regression_selection_errors_do_not_evict_definitions_on_reload() {
    let mut scene = Scene::new();
    mcp_server(&scene.root);
    let mut names = vec!["zulu".to_owned()];
    names.extend((0..31).map(|i| format!("missing-{i}-{}", "x".repeat(1100))));
    scene.turn(
        input("select"),
        vec![
            calls(&[("mcp_select_tool", json!({"server":"local","tools":names}))]),
            reply("selected"),
        ],
    );
    assert_eq!(scene.offered(), ["mcp__local__zulu"]);
    scene = scene.reload();
    scene.turn(input("use after reload"), vec![reply("done")]);
    assert_eq!(scene.offered(), ["mcp__local__zulu"]);
    scene.end();
}

#[test]
fn regression_subagent_inherits_resolved_turn_model() {
    let mut settings = settings_for_test();
    settings.model.clear();
    let scene = Scene::with_settings(settings, |_, _| {});
    lock(&scene.recording.replies).push_back(calls(&[(
        "subagent",
        json!({"task":"test","model":"inherit","provider":"override","effort":"high"}),
    )]));
    scene.session.submit("client", input("delegate")).unwrap();
    let launch = || {
        scene.session.events().into_iter().find_map(|mut event| {
            (event["delegation"]["action"] == "start").then(|| event["delegation"].take())
        })
    };
    wait(|| launch().is_some());
    let intent = launch().unwrap();
    scene.end();
    assert_eq!(intent["model"], "test-model");
    assert_eq!(intent["provider"], "override");
    assert_eq!(intent["effort"], "high");
}

#[test]
fn a_selection_too_large_for_the_log_lasts_until_a_reload_and_says_so() {
    for nested in [false, true] {
        let mut scene = Scene::new();
        mcp_server(&scene.root);
        let tool = |name: &str, reply: usize| {
            let empty = json!({"name":format!("mcp__local__{name}"),"description":"","parameters":{"type":"object","pad":""}});
            let pad = "x".repeat(reply - empty.to_string().len());
            json!({"name":name,"inputSchema":{"type":"object","pad":pad}})
        };
        let limit = ev_tools::MAX_OUTPUT;
        let catalog = json!([tool("fits", limit), tool("over", limit + 1)]);
        fs::write(scene.root.join("mcp.sh.tools"), catalog.to_string()).unwrap();
        let select = |tool: &str| {
            let arguments = json!({"server":"local","tool":tool});
            if nested {
                let source = format!(r#"(get (call "mcp_select_tool" {arguments}) "text")"#);
                ("codemode", json!({"source":source}))
            } else {
                ("mcp_select_tool", arguments)
            }
        };
        let last_tool_text = |scene: &Scene| -> String {
            let requests = scene.requests();
            let messages = &requests.last().unwrap().messages;
            let tool = messages.iter().rfind(|m| m.role == "tool").unwrap();
            tool.text.clone()
        };
        scene.turn(
            input("select"),
            vec![calls(&[select("fits"), select("over")]), reply("selected")],
        );
        assert_eq!(scene.offered(), ["mcp__local__fits", "mcp__local__over"]);
        assert!(last_tool_text(&scene).contains("select it again"));
        scene.turn(
            input("use"),
            vec![calls(&[("mcp__local__over", json!({}))]), reply("used")],
        );
        assert_eq!(last_tool_text(&scene), "found");
        scene = scene.reload();
        scene.turn(
            input("use after reload"),
            vec![calls(&[("mcp__local__fits", json!({}))]), reply("used")],
        );
        assert_eq!(scene.offered(), ["mcp__local__fits"]);
        assert_eq!(last_tool_text(&scene), "found");
        scene.end();
    }
}

#[test]
fn a_program_reads_structured_content_as_data() {
    let mut scene = Scene::new();
    mcp_server(&scene.root);
    let source = r#"(get (call "mcp__local__zulu" {"q":"structured"}) "data" "n")"#;
    scene.turn(
        input("read"),
        vec![
            calls(&[("mcp_select_tool", json!({"server":"local","tool":"zulu"}))]),
            calls(&[("codemode", json!({"source":source}))]),
            reply("read"),
        ],
    );
    assert!(mentions(scene.requests().last().unwrap(), "marker"));
    scene.end();
}

#[test]
fn a_program_reads_long_text_whole_and_the_log_keeps_it_cut() {
    let mut scene = Scene::new();
    mcp_server(&scene.root);
    let source = r#"(len (split (get (call "mcp__local__zulu" {"q":"long"}) "text") ","))"#;
    scene.turn(
        input("count"),
        vec![
            calls(&[("mcp_select_tool", json!({"server":"local","tool":"zulu"}))]),
            calls(&[("codemode", json!({"source":source}))]),
            reply("counted"),
        ],
    );
    assert!(mentions(scene.requests().last().unwrap(), "20001"));
    let events = scene.session.events();
    let recorded = events
        .iter()
        .rfind(|e| text(e, "type") == "codemode.result")
        .unwrap();
    assert!(text(&recorded["codemode_result"], "text").len() <= ev_tools::MAX_OUTPUT);
    scene.end();
}

#[test]
fn a_fork_repeats_its_source_under_the_source_key() {
    let mut scene = Scene::new();
    mcp_server(&scene.root);
    scene.turn(
        input("one"),
        vec![
            calls(&[("mcp_select_tool", json!({"server":"local","tool":"zulu"}))]),
            reply("one"),
        ],
    );
    let source = text(&scene.session.info(), "id").to_owned();
    for _ in 0..2 {
        let boundary = scene
            .session
            .events()
            .iter()
            .rfind(|event| text(event, "type") == "message")
            .and_then(|event| event["seq"].as_u64())
            .unwrap();
        let from = text(&scene.session.info(), "id").to_owned();
        let target = new_id();
        scene.session = scene.manager.fork(&from, &target, boundary).unwrap();
        scene.turns = scene
            .session
            .events()
            .iter()
            .filter(|e| text(e, "type") == "turn.end")
            .count();
        let before = scene.requests().len();
        scene.turn(input("next"), vec![reply("next")]);
        let requests = scene.requests();
        assert_eq!(requests.len(), before + 1);
        let request = requests.last().unwrap();
        // a fork's fork still reads its first source's cache; a transport
        // names the session itself, the codex session-id header among them.
        assert_eq!(request.cache_key, source);
        assert_eq!(request.session, target);
        assert_eq!(codex(request).fixed["prompt_cache_key"], source.as_str());
    }
    // the selection is the only break: its forks list its tool too.
    assert_breaks(&scene.requests(), |_, found| {
        assert!(matches!(found, [(1, _, Break::ToolsAdded)]), "{found:?}");
    });
    scene.end();
}
