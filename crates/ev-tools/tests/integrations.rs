use ev_protocol::model::{Message, ToolCall};
use ev_tools::integrations::{BlobStore, BrowserTools, ComputerTools, McpTools};
use ev_tools::{ToolError, ToolExtension, ToolSet};
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall {
        id: "fixture".into(),
        name: name.into(),
        arguments: args,
    }
}
fn blobs() -> BlobStore {
    Arc::new(|_| Err(ToolError("unexpected screenshot".into())))
}
#[test]
fn browser_and_computer_validate_effects_before_execution() {
    let dir = tempfile::tempdir().unwrap();
    let tools = ToolSet::new(dir.path().into(), std::env::vars().collect())
        .with_extension(Arc::new(BrowserTools::new(
            ev_browser::Config {
                directory: dir.path().into(),
                environment: std::env::vars().collect(),
            },
            blobs(),
        )))
        .with_extension(Arc::new(ComputerTools::new("fixture", blobs())));
    assert!(tools.specs().iter().any(|spec| spec.name == "browser"));
    assert!(tools.specs().iter().any(|spec| spec.name == "computer"));
    assert!(
        tools
            .effect(&call(
                "browser",
                json!({"action":"open","url":"https://example.com","unknown":1})
            ))
            .is_err()
    );
    let invalid = call(
        "computer",
        json!({"action":"type","ref":"@invalid:0","text":"ok","unknown":1}),
    );
    assert!(tools.effect(&invalid).unwrap().is_none());
    let rejected = tools.execute(&invalid, &AtomicBool::new(false));
    assert!(rejected.failed);
    let envelope: Value = serde_json::from_str(&rejected.text).unwrap();
    assert_eq!(envelope["error"]["code"], "INVALID_ARGS");
    assert_eq!(envelope["error"]["delivery"], "not_delivered");
    assert_eq!(envelope["error"]["retry_safe"], true);
    assert!(!tools.in_use());
    assert!(
        tools
            .effect(&call(
                "computer",
                json!({"action":"type","ref":"@invalid:0","text":"ok"})
            ))
            .unwrap()
            .is_some()
    );
    assert!(
        tools
            .effect(&call(
                "browser",
                json!({"action":"open","url":"https://example.com"})
            ))
            .unwrap()
            .is_some()
    );
    let result = tools.execute(
        &call(
            "browser",
            json!({"action":"open","url":"https://example.com"}),
        ),
        &AtomicBool::new(true),
    );
    assert!(result.failed);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}
#[test]
fn browser_accepts_only_the_execution_host_backend() {
    let dir = tempfile::tempdir().unwrap();
    let browser = BrowserTools::new(
        ev_browser::Config {
            directory: dir.path().into(),
            environment: std::collections::BTreeMap::new(),
        },
        blobs(),
    );
    let implicit = call("browser", json!({"action":"close"}));
    let explicit = call(
        "browser",
        json!({"backend":"execution_host","action":"close"}),
    );
    let retired = call("browser", json!({"backend":"viewer","action":"close"}));
    assert_eq!(
        browser.effect(&explicit).unwrap().unwrap(),
        browser.effect(&implicit).unwrap().unwrap(),
    );
    assert!(browser.effect(&retired).unwrap().is_err());

    let cancelled = AtomicBool::new(false);
    for request in [implicit, explicit] {
        assert!(!browser.execute(&request, &cancelled).unwrap().failed);
    }
    let result = browser.execute(&retired, &cancelled).unwrap();
    assert!(result.failed);
    assert!(result.text.contains("viewer backend has been removed"));
}

#[test]
fn mcp_selection_becomes_callable_after_next_catalog_and_lasts_for_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("server.sh");
    std::fs::write(&script,r#"
while IFS= read -r line; do
    id=${line#*\"id\":}; id=${id%%,*}
    case "$line" in
        *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-03-26","capabilities":{},"serverInfo":{"name":"fixture","version":"1"}}}\n' "$id" ;;
        *'"method":"tools/list"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"echo","description":"Echo text","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
        *'"method":"tools/call"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"observed"}],"isError":false}}\n' "$id" ;;
    esac
done
"#).unwrap();
    let config = ev_mcp::Config {
        workspace: dir.path().into(),
        profile_dir: dir.path().join("profile"),
    };
    config
        .save(
            "local",
            ev_mcp::Server {
                transport: "stdio".into(),
                command: "/bin/sh".into(),
                args: vec![script.to_string_lossy().into()],
                operation_timeout_ms: Some(1000),
                ..ev_mcp::Server::default()
            },
        )
        .unwrap();
    let tools = ToolSet::new(dir.path().into(), std::env::vars().collect())
        .with_extension(Arc::new(McpTools::new(config, std::env::vars().collect())));
    let cancelled = AtomicBool::new(false);
    tools.begin_turn();
    assert!(tools.specs().iter().any(|spec| spec.name == "mcp_search"));
    let result = tools.execute(
        &call("mcp_select_tool", json!({"server":"local","tool":"echo"})),
        &cancelled,
    );
    assert!(!result.failed, "{}", result.text);
    let selection: Value = serde_json::from_str(&result.text).unwrap();
    let name = selection["name"].as_str().unwrap();
    assert!(tools.effect(&call(name, json!({}))).is_err());
    assert!(tools.execute(&call(name, json!({})), &cancelled).failed);
    assert!(tools.specs().iter().any(|spec| spec.name == name));
    assert!(tools.effect(&call(name, json!({}))).unwrap().is_some());
    assert_eq!(
        tools.execute(&call(name, json!({})), &cancelled).text,
        "observed"
    );
    tools.end_turn();
    assert!(tools.effect(&call(name, json!({}))).is_err());
    // the selection lasts for the session, so requests keep their tools.
    tools.begin_turn();
    assert_eq!(tools.specs().last().unwrap().name, name);
    assert_eq!(
        tools.execute(&call(name, json!({})), &cancelled).text,
        "observed"
    );
    let batch = tools.execute(
        &call(
            "mcp_select_tool",
            json!({"server":"local","tools":["echo","missing"]}),
        ),
        &cancelled,
    );
    assert!(!batch.failed, "{}", batch.text);
    let batch: Value = serde_json::from_str(&batch.text).unwrap();
    assert_eq!(batch["selected"]["echo"]["name"], name);
    let error = batch["errors"]["missing"].as_str().unwrap();
    for phrase in ["missing", "local", "was not selected", "mcp_search"] {
        assert!(error.contains(phrase), "{error}");
    }
    let failed = tools.execute(
        &call(
            "mcp_select_tool",
            json!({"server":"local","tools":["ech","missing"]}),
        ),
        &cancelled,
    );
    assert!(failed.failed, "{}", failed.text);
    let failed: Value = serde_json::from_str(&failed.text).unwrap();
    assert_eq!(failed["selected"], json!({}));
    assert!(
        failed["errors"]["ech"]
            .as_str()
            .unwrap()
            .contains("nearest tool is \"echo\"")
    );
    for tool in ["ech", "missing"] {
        let error = failed["errors"][tool].as_str().unwrap();
        for phrase in [tool, "local", "was not selected", "mcp_search"] {
            assert!(error.contains(phrase), "{error}");
        }
    }
    tools.close();
    assert!(tools.effect(&call(name, json!({}))).is_err());
}

#[test]
fn mcp_search_reports_the_matches_its_reply_leaves_out() {
    let dir = tempfile::tempdir().unwrap();
    let schema = json!({"type":"object"});
    let mut listed: Vec<_> = (0..300).map(|i| {
        json!({"name":format!("tool{i:03}"),"description":"x".repeat(200),"inputSchema":schema})
    }).collect();
    listed.push(json!({"name":"huge","description":"x".repeat(16 << 10),"inputSchema":schema}));
    let script = dir.path().join("server.sh");
    std::fs::write(&script, format!(r#"
while IFS= read -r line; do
    id=${{line#*\"id\":}}; id=${{id%%,*}}
    case "$line" in
        *'"method":"initialize"'*) printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":"2025-03-26","capabilities":{{}}}}}}\n' "$id" ;;
        *'"method":"tools/list"'*) printf '{{"jsonrpc":"2.0","id":%s,"result":{{"tools":%s}}}}\n' "$id" '{}' ;;
    esac
done
"#, Value::Array(listed))).unwrap();
    let config = ev_mcp::Config {
        workspace: dir.path().into(),
        profile_dir: dir.path().join("profile"),
    };
    config
        .save(
            "local",
            ev_mcp::Server {
                transport: "stdio".into(),
                command: "/bin/sh".into(),
                args: vec![script.to_string_lossy().into()],
                ..ev_mcp::Server::default()
            },
        )
        .unwrap();
    let tools = ToolSet::new(dir.path().into(), std::env::vars().collect())
        .with_extension(Arc::new(McpTools::new(config, std::env::vars().collect())));
    tools.begin_turn();
    let search = |query: &str| {
        let reply = tools.execute(
            &call("mcp_search", json!({"query":query})),
            &AtomicBool::new(false),
        );
        let reply: Value = serde_json::from_str(&reply.text).unwrap();
        (
            reply["items"].as_array().unwrap().len(),
            reply["omitted_matches"].as_u64(),
        )
    };
    let (items, omitted) = search("");
    assert_eq!(items as u64 + omitted.unwrap(), 301);
    assert!(items < 301);
    // too large for any reply, so an exact name must not read as no such tool.
    assert_eq!(search("huge"), (0, Some(1)));
    assert_eq!(search("tool299"), (1, Some(0)));
    tools.close();
}

#[test]
fn mcp_restore_reads_successful_selections_in_log_order() {
    let dir = tempfile::tempdir().unwrap();
    let config = ev_mcp::Config {
        workspace: dir.path().into(),
        profile_dir: dir.path().join("profile"),
    };
    let server = ev_mcp::Server {
        transport: "stdio".into(),
        command: "/nonexistent/never-started".into(),
        ..ev_mcp::Server::default()
    };
    config.save("local", server).unwrap();
    let select = |id: &str, tool: &str| Message {
        role: "assistant".into(),
        tool_calls: vec![ToolCall {
            id: id.into(),
            name: "mcp_select_tool".into(),
            arguments: json!({"server":"local","tool":tool}),
        }],
        ..Message::default()
    };
    let reply = |id: &str, text: String| Message {
        role: "tool".into(),
        tool_call_id: id.into(),
        text,
        ..Message::default()
    };
    let schema = |tool: &str| {
        let name = format!("mcp__local__{tool}");
        json!({"name":name,"description":"","parameters":{"type":"object"}}).to_string()
    };
    let messages = vec![
        select("1", "zulu"),
        reply("1", schema("zulu")),
        select("2", "alpha"),
        reply("2", schema("alpha")),
        select("3", "refused"),
        reply("3", "error: MCP tool not found".into()),
        // selecting a listed tool again keeps its place, as it does live, and
        // a reply without its call selects nothing.
        select("4", "zulu"),
        reply("4", schema("zulu")),
        reply("5", schema("orphan")),
    ];
    let mcp = McpTools::new(config, std::env::vars().collect());
    let mut state = ev_protocol::authority::AuthoritativeState::default();
    for (kind, payload) in [
        (
            "session",
            json!({"id":"a".repeat(32),"cwd":"/work","settings":{"provider":"codex","model":"m"}}),
        ),
        ("turn.start", json!({"id":"turn"})),
    ] {
        let key = if kind == "session" {
            "session"
        } else {
            "turn_start"
        };
        let mut event = json!({"seq":state.last_seq+1,"time":"2026-10-23T12:00:00Z","type":kind});
        event[key] = payload;
        state.apply(&event).unwrap();
    }
    for message in &messages[..messages.len() - 1] {
        state.apply(&json!({"seq":state.last_seq+1,"time":"2026-10-23T12:00:00Z","type":"message","message":message})).unwrap();
    }
    let before = state.mcp_selections.clone();
    state.apply(&json!({"seq":state.last_seq+1,"time":"2026-10-23T12:00:00Z","type":"message","message":messages.last().unwrap()})).unwrap();
    assert_eq!(state.mcp_selections, before);
    mcp.restore(|| state.mcp_selections);
    let tools =
        ToolSet::new(dir.path().into(), std::env::vars().collect()).with_extension(Arc::new(mcp));
    let added: Vec<_> = tools
        .specs()
        .into_iter()
        .map(|spec| spec.name)
        .filter(|name| name.starts_with("mcp__"))
        .collect();
    assert_eq!(added, ["mcp__local__zulu", "mcp__local__alpha"]);
    assert!(tools.effect(&call("mcp__local__zulu", json!({}))).is_ok());
}

/// What a program returns after calling one tool with this reply.
fn program_reading(reply: ev_tools::ToolResult, source: &str) -> Result<String, String> {
    use ev_tools::codemode::{self, Host, Limits, Program};
    struct Stub(ev_tools::ToolResult);
    impl ToolExtension for Stub {
        fn specs(&self) -> Vec<ev_protocol::model::ToolSpec> {
            Vec::new()
        }
        fn effect(&self, _: &ToolCall) -> Option<ev_tools::Result<Option<String>>> {
            None
        }
        fn execute(&self, call: &ToolCall, _: &AtomicBool) -> Option<ev_tools::ToolResult> {
            (call.name == "stub").then(|| self.0.clone())
        }
    }
    struct Direct(ToolSet);
    impl Host for Direct {
        fn call(&mut self, name: &str, arguments: &str) -> Result<codemode::Reply, String> {
            let arguments = serde_json::from_str(arguments).unwrap();
            let (result, data) = self
                .0
                .execute_structured(&call(name, arguments), &AtomicBool::new(false));
            if result.failed {
                return Err(result.text);
            }
            // what the log records, and a failure quotes, stays capped.
            assert!(result.text.len() <= ev_tools::MAX_OUTPUT);
            Ok(codemode::Reply {
                text: result.text,
                data,
            })
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let tools = ToolSet::new(dir.path().into(), std::env::vars().collect())
        .with_extension(Arc::new(Stub(reply)));
    Program::compile(source, &Limits::default())
        .unwrap()
        .run(&mut Direct(tools), &AtomicBool::new(false))
        .map_err(|error| error.to_string())
}

#[test]
fn a_program_reads_long_json_text_whole_or_fails_with_the_reason() {
    use ev_tools::ToolResult;
    let long = |size: usize| json!({"n":7,"pad":"x".repeat(size)}).to_string();
    let read = r#"(let r (call "stub" {}) [(get r "data" "n") (<= (len (get r "text")) 65536)])"#;
    assert_eq!(
        program_reading(ToolResult::text(long(100_000)), read).unwrap(),
        "[7,true]"
    );
    let over =
        program_reading(ToolResult::text(long(ev_tools::codemode::MAX_DATA)), read).unwrap_err();
    assert!(over.contains("structured data is"), "{over}");
}

#[test]
fn a_program_reads_long_text_whole_or_fails_with_the_reason() {
    use ev_tools::ToolResult;
    let rows = (0..20_000).map(|n| format!("{n},open"));
    let csv = rows.collect::<Vec<_>>().join("\n");
    // long text that only looks like JSON is still text.
    let bracketed = format!("[info]\n{csv}");
    let blocks = format!("{}\n{}", json!({"rows":csv}), json!({"n":7}));
    let read = r#"(let r (call "stub" {}) lines (split (get r "text") "\n") [(len lines) (get r "data")])"#;
    for (text, lines) in [(csv.clone(), 20_000), (bracketed, 20_001), (blocks, 2)] {
        assert_eq!(
            program_reading(ToolResult::text(text), read).unwrap(),
            format!("[{lines},null]")
        );
    }
    let over = "x".repeat(ev_tools::codemode::MAX_DATA + 1);
    let over = program_reading(ToolResult::text(over), read).unwrap_err();
    assert!(over.contains("structured data is"), "{over}");
}

#[test]
fn only_a_shell_observation_passes_the_data_limit() {
    use ev_tools::ToolResult;
    // this shaped like an observation, but its tool made no such promise.
    let reply = json!({"exit_code":0,"output":"x".repeat(ev_tools::codemode::MAX_DATA)});
    let over =
        program_reading(ToolResult::text(reply.to_string()), r#"(call "stub" {})"#).unwrap_err();
    assert!(over.contains("structured data is"), "{over}");
    // the call may have acted, so its failure must not suggest repeating it.
    assert!(!over.contains("narrow"), "{over}");
}

#[test]
fn data_a_program_cannot_represent_reads_as_null_on_every_path() {
    use ev_tools::ToolResult;
    let short = r#"{"n":1e999}"#.to_string();
    let long = format!(r#"{{"n":1e999,"pad":"{}"}}"#, "x".repeat(100_000));
    let structured = ToolResult {
        data: Some(serde_json::from_str(&short).unwrap()),
        ..ToolResult::text(short.clone())
    };
    let read = r#"(get (call "stub" {}) "data")"#;
    for reply in [ToolResult::text(short), ToolResult::text(long), structured] {
        assert_eq!(program_reading(reply, read).unwrap(), "null");
    }
}

#[test]
fn computer_tools_close_waits_for_the_in_flight_execute_and_drops_the_backend() {
    // the tool wrapper, not just the computer, must serialize close()
    // against an in-flight chord: close() blocks on the same mutex the
    // execute holds and returns only after the execute returned, dropping
    // the backend exactly once, after the held-key release ran. pinned at
    // this layer with ev-computer's test-support fake because `Backend`
    // and the computer's backend field are private to it. the ordering is
    // asserted through state only the in-flight execute can write (the
    // release counter), not timestamps: the wrapper releases its mutex
    // before the worker can record its return.
    let world = Arc::new(Mutex::new(
        ev_computer::desktop::test_support::World::default(),
    ));
    world.lock().unwrap().chord_block = true;
    let tools = Arc::new(ComputerTools::for_tests(
        ev_computer::desktop::test_support::computer(Arc::clone(&world)),
        blobs(),
    ));
    let cancelled = Arc::new(AtomicBool::new(false));
    let worker = {
        let tools = Arc::clone(&tools);
        let cancelled = Arc::clone(&cancelled);
        std::thread::spawn(move || {
            tools
                .execute(
                    &call("computer", json!({"action":"press","key":"Cmd+Shift+A"})),
                    &cancelled,
                )
                .unwrap()
                .text
        })
    };
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let state = world.lock().unwrap();
        if state.blocked && state.posts == 2 {
            break;
        }
        drop(state);
        assert!(
            Instant::now() < until,
            "the chord's second post never parked"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    // the in-flight execute holds the tool mutex and the backend is alive.
    assert!(tools.in_use());
    assert_eq!(world.lock().unwrap().dropped, 0);
    // close() starts while the chord is parked and must still be waiting
    // a moment later: the parked execute cannot finish before the cancel
    // below, and a close() that stops waiting instead of blocking on the
    // mutex would have completed here.
    let close_done = Arc::new(AtomicBool::new(false));
    let closer = {
        let tools = Arc::clone(&tools);
        let close_done = Arc::clone(&close_done);
        std::thread::spawn(move || {
            tools.close();
            close_done.store(true, Ordering::Release);
        })
    };
    std::thread::sleep(Duration::from_millis(50));
    {
        let state = world.lock().unwrap();
        assert!(
            !close_done.load(Ordering::Acquire),
            "close() completed while the chord was in flight"
        );
        assert_eq!(state.posts, 2, "the chord stopped being parked");
        assert!(
            state.released.is_empty(),
            "the release ran before close() was waiting"
        );
        assert_eq!(state.dropped, 0, "the backend dropped mid-execute");
    }
    cancelled.store(true, Ordering::Release);
    let text = worker.join().unwrap();
    closer.join().unwrap();
    assert!(
        close_done.load(Ordering::Acquire),
        "close() never completed"
    );
    let envelope: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(envelope["error"]["code"], "CANCELLED");
    assert_eq!(envelope["error"]["delivery"], "uncertain");
    assert_eq!(envelope["error"]["posts_delivered"], 1);
    let state = world.lock().unwrap();
    assert_eq!(state.posts, 2, "one post landed, one was interrupted");
    assert_eq!(
        state.released,
        vec![55],
        "the held cmd key-up release ran inside the execute, before close returned"
    );
    assert_eq!(state.dropped, 1, "close() dropped the backend exactly once");
    drop(state);
    assert!(!tools.in_use());
}
