//! Catalog admission must reject ambiguous or unbounded remote schemas before effects.
use ev_mcp::{Config, Manager, Server};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

struct Fixture {
    address: SocketAddr,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
    directory: tempfile::TempDir,
}
impl Fixture {
    fn new(mut catalog: impl FnMut(&Value) -> Value + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let worker = thread::spawn(move || {
            while !stopping.load(Ordering::Acquire) {
                let (mut stream, _) = match listener.accept() {
                    Ok(connection) => connection,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(error) => panic!("accept MCP fixture: {error}"),
                };
                let request = request(&mut stream);
                let method = request["method"].as_str().unwrap();
                if method == "notifications/initialized" {
                    write!(
                        stream,
                        "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                    continue;
                }
                let result = match method {
                    "initialize" => json!({"protocolVersion":"2025-03-26","capabilities":{}}),
                    "tools/list" => catalog(&request["params"]),
                    method => panic!("catalog fixture must not execute effects: {method}"),
                };
                let body = json!({"jsonrpc":"2.0","id":request["id"],"result":result}).to_string();
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        Self {
            address,
            stop,
            worker: Some(worker),
            directory: tempfile::tempdir().unwrap(),
        }
    }
    fn manager(&self) -> Manager {
        let config = Config {
            profile_dir: self.directory.path().join("profile"),
            workspace: self.directory.path().into(),
        };
        config
            .save(
                "fixture",
                Server {
                    transport: "http".into(),
                    url: format!("http://{}/mcp", self.address),
                    ..Server::default()
                },
            )
            .unwrap();
        Manager::new(config, BTreeMap::new())
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
    }
}
fn request(stream: &mut TcpStream) -> Value {
    // macOS inherits the listener's nonblocking mode on accepted streams.
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut head = Vec::new();
    let mut byte = [0; 1];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).unwrap();
        head.push(byte[0]);
    }
    let head = String::from_utf8(head).unwrap();
    let length = head
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .and_then(|value| value.trim().parse().ok())
        })
        .unwrap_or(0);
    let mut body = vec![0; length];
    stream.read_exact(&mut body).unwrap();
    serde_json::from_slice(&body).unwrap()
}
fn tool(name: &str) -> Value {
    json!({"name":name,"description":"Safe bounded metadata","inputSchema":{"type":"object"}})
}

#[test]
fn duplicate_or_non_object_schemas_do_not_become_model_tools() {
    for tools in [
        json!([tool("same"), tool("same")]),
        json!([{"name":"bad","description":"private-remote-detail","inputSchema":{"type":"array"}}]),
    ] {
        let fixture = Fixture::new(move |_| json!({"tools":tools}));
        let mut manager = fixture.manager();
        assert!(
            manager
                .search("", &AtomicBool::new(false))
                .unwrap()
                .is_empty()
        );
        let diagnostic = serde_json::to_string(&manager.health()).unwrap();
        assert!(diagnostic.contains("schema") || diagnostic.contains("duplicate"));
        assert!(!diagnostic.contains("private-remote-detail"));
        assert_eq!(manager.definitions(), Vec::new());
    }
}
#[test]
fn a_malformed_tool_leaves_its_siblings_selectable() {
    for bad in [
        json!({"name":"bad","description":"private-remote-detail","inputSchema":{"oneOf":[]}}),
        json!({"name":"bad","description":"x".repeat(17 << 10),"inputSchema":{"type":"object"}}),
    ] {
        let tools = json!([bad, tool("good")]);
        let fixture = Fixture::new(move |_| json!({"tools":tools}));
        let mut manager = fixture.manager();
        let cancel = AtomicBool::new(false);
        let found = manager.search("", &cancel).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].remote_name, "good");
        let health = serde_json::to_value(manager.health()).unwrap();
        assert_eq!(health[0]["status"], "connected");
        assert!(health[0]["skipped"]["bad"].is_string(), "{health}");
        assert!(!health.to_string().contains("private-remote-detail"));
        manager.select("fixture", "good", &cancel).unwrap();
        let refused = manager.select("fixture", "bad", &cancel).unwrap_err();
        assert!(
            refused.to_string().contains("cannot be offered"),
            "{refused}"
        );
    }
}
#[test]
fn a_malformed_tool_still_counts_toward_ambiguity_and_limits() {
    let bad = |name: String| json!({"name":name,"inputSchema":{"type":"array"}});
    for tools in [
        json!([bad("same".into()), tool("same")]),
        json!([tool("same"), bad("same".into())]),
    ] {
        let fixture = Fixture::new(move |_| json!({"tools":tools}));
        let mut manager = fixture.manager();
        let found = manager.search("", &AtomicBool::new(false)).unwrap();
        assert!(found.is_empty());
        assert!(manager.health()[0].error.contains("duplicate"));
    }
    let many = |count: usize| (0..count).map(|i| bad(format!("t{i}"))).collect::<Value>();
    let tools = many(1500);
    let fixture = Fixture::new(move |_| json!({"tools":tools}));
    let mut manager = fixture.manager();
    manager.search("", &AtomicBool::new(false)).unwrap();
    assert!(manager.health()[0].error.contains("limit"));
    let tools = many(100);
    let fixture = Fixture::new(move |_| json!({"tools":tools}));
    let mut manager = fixture.manager();
    manager.search("", &AtomicBool::new(false)).unwrap();
    let health = serde_json::to_value(manager.health()).unwrap();
    assert_eq!(
        health[0]["skipped"].as_object().map(serde_json::Map::len),
        Some(16)
    );
    assert_eq!(health[0]["skipped_total"], 100, "{health}");
}
#[test]
fn repeated_catalog_cursors_fail_without_unbounded_polling() {
    let mut pages = 0;
    let fixture = Fixture::new(move |_| {
        pages += 1;
        assert!(pages <= 2);
        json!({"tools":[],"nextCursor":"repeated"})
    });
    let mut manager = fixture.manager();
    assert!(
        manager
            .search("", &AtomicBool::new(false))
            .unwrap()
            .is_empty()
    );
    assert!(manager.health()[0].error.contains("repeated"));
}
#[test]
fn selected_schema_budget_keeps_the_already_advertised_set_intact() {
    let tools = (0..4).map(|index| json!({"name":format!("tool{index}"),"description":"Bounded","inputSchema":{"type":"object","description":"x".repeat(80<<10)}})).collect::<Vec<_>>();
    let fixture = Fixture::new(move |_| json!({"tools":tools}));
    let mut manager = fixture.manager();
    let cancel = AtomicBool::new(false);
    for index in 0..3 {
        manager
            .select("fixture", &format!("tool{index}"), &cancel)
            .unwrap();
    }
    assert!(
        manager
            .select("fixture", "tool3", &cancel)
            .unwrap_err()
            .to_string()
            .contains("selected schema limit")
    );
    assert_eq!(manager.definitions().len(), 3);
}
