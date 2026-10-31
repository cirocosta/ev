use ev_protocol::model::ToolCall;
use ev_tools::integrations::{BlobStore, BrowserTools, ComputerTools, McpTools};
use ev_tools::{ToolError, ToolSet};
use serde_json::{Value, json};
use std::sync::{Arc, atomic::AtomicBool};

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
    tools.close();
    assert!(tools.effect(&call(name, json!({}))).is_err());
}
