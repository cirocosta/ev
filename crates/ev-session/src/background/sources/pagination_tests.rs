use super::*;
use std::os::unix::fs::PermissionsExt as _;
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{Arc, Mutex},
    thread::JoinHandle,
};

type Handler = Arc<dyn Fn(&Value) -> (u16, String, Value) + Send + Sync>;
struct Server {
    url: String,
    requests: Arc<Mutex<Vec<Value>>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}
impl Server {
    fn new(handler: Handler) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stopped = stop.clone();
        let calls = requests.clone();
        let worker = thread::spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                let (mut socket, _) = match listener.accept() {
                    Ok(value) => value,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(error) => panic!("fixture accept: {error}"),
                };
                socket
                    .set_read_timeout(Some(Duration::from_secs(1)))
                    .unwrap();
                let mut bytes = Vec::new();
                let mut buffer = [0; 2048];
                let header_end = loop {
                    let n = socket.read(&mut buffer).unwrap();
                    assert!(n > 0);
                    bytes.extend_from_slice(&buffer[..n]);
                    if let Some(index) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
                        break index + 4;
                    }
                    assert!(bytes.len() < 32 << 10);
                };
                let headers = String::from_utf8(bytes[..header_end].to_vec()).unwrap();
                assert!(headers.starts_with("POST /rest/api/3/search/jql "));
                let length = headers
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|n| n.trim().parse::<usize>().ok())
                    })
                    .unwrap();
                while bytes.len() < header_end + length {
                    let n = socket.read(&mut buffer).unwrap();
                    assert!(n > 0);
                    bytes.extend_from_slice(&buffer[..n]);
                }
                let payload: Value =
                    serde_json::from_slice(&bytes[header_end..header_end + length]).unwrap();
                calls.lock().unwrap().push(payload.clone());
                let (status, extra, body) = handler(&payload);
                let body = body.to_string();
                let response = format!(
                    "HTTP/1.1 {status} fixture\r\nConnection: close\r\nContent-Length: {}\r\nContent-Type: application/json\r\n{extra}\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes());
            }
        });
        Self {
            url,
            requests,
            stop,
            worker: Some(worker),
        }
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.worker.take().unwrap().join().unwrap();
    }
}
fn jira(server: &Server) -> Result<Vec<Value>> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let client = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap();
            poll_jira(
                &client,
                &JiraCredentials {
                    host: &server.url,
                    email: "fixture@example.test",
                    token: "fixture-token",
                },
                "project = TEST",
                &AtomicBool::new(false),
            )
            .await
        })
}
fn issue(id: &str) -> Value {
    json!({"id":id,"key":format!("TEST-{id}"),"fields":{"summary":"Read-only source","updated":"2026-10-23T12:00:00.000+0000","description":{"type":"doc","content":[]}}})
}
#[test]
fn jira_pages_are_read_only_and_include_only_requested_fields() {
    let server = Server::new(Arc::new(|payload| {
        if payload.get("nextPageToken").is_none() {
            (
                200,
                String::new(),
                json!({"issues":[issue("1")],"nextPageToken":"next","isLast":false}),
            )
        } else {
            assert_eq!(payload["nextPageToken"], "next");
            (
                200,
                String::new(),
                json!({"issues":[issue("2")],"isLast":true}),
            )
        }
    }));
    let sources = jira(&server).unwrap();
    assert_eq!(sources.len(), 2);
    assert!(
        sources[0]["url"]
            .as_str()
            .unwrap()
            .ends_with("/browse/TEST-1")
    );
    let requests = server.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    for request in requests.iter() {
        assert_eq!(request["jql"], "project = TEST");
        assert_eq!(
            request["fields"],
            json!(["summary", "description", "updated"])
        );
        assert_eq!(request["maxResults"], 100);
    }
}
#[test]
fn repeated_jira_tokens_and_redirects_refuse_an_incomplete_poll() {
    let repeated = Server::new(Arc::new(|_| {
        (
            200,
            String::new(),
            json!({"issues":[],"nextPageToken":"same","isLast":false}),
        )
    }));
    assert!(jira(&repeated).unwrap_err().message.contains("repeated"));
    assert_eq!(repeated.requests.lock().unwrap().len(), 2);
    let target = Server::new(Arc::new(|_| panic!("redirect must never be followed")));
    let destination = target.url.clone();
    let redirect = Server::new(Arc::new(move |_| {
        (
            302,
            format!("Location: {destination}/rest/api/3/search/jql\r\n"),
            json!({}),
        )
    }));
    assert!(jira(&redirect).unwrap_err().message.contains("302"));
    assert_eq!(target.requests.lock().unwrap().len(), 0);
}
#[test]
fn github_pagination_requires_all_pages_and_rejects_duplicate_ids() {
    let root = std::env::temp_dir().join(format!("ev-github-pages-{}", crate::new_id()));
    std::fs::create_dir(&root).unwrap();
    let first = (1..=100)
        .map(|number| json!({"number":number,"title":"PR","updated_at":"2026-10-23T12:00:00Z"}))
        .collect::<Vec<_>>();
    std::fs::write(root.join("one.json"), serde_json::to_vec(&first).unwrap()).unwrap();
    std::fs::write(
        root.join("two.json"),
        json!([{"number":101,"title":"last","updated_at":"2026-10-23T12:00:00Z"}]).to_string(),
    )
    .unwrap();
    let script = root.join("gh");
    std::fs::write(&script,b"#!/bin/sh\ncase \"$6\" in *page=1) cat \"$FIXTURE_ONE\" ;; *page=2) cat \"$FIXTURE_TWO\" ;; *) exit 2 ;; esac\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let environment = BTreeMap::from([
        ("PATH".into(), format!("{}:/usr/bin:/bin", root.display())),
        (
            "FIXTURE_ONE".into(),
            root.join("one.json").to_string_lossy().into(),
        ),
        (
            "FIXTURE_TWO".into(),
            root.join("two.json").to_string_lossy().into(),
        ),
    ]);
    let source = NativeSources { environment };
    assert_eq!(
        source.github("o/r", &AtomicBool::new(false)).unwrap().len(),
        101
    );
    std::fs::write(
        root.join("two.json"),
        json!([{"number":100,"title":"duplicate","updated_at":"2026-10-23T12:00:00Z"}]).to_string(),
    )
    .unwrap();
    assert!(
        source
            .github("o/r", &AtomicBool::new(false))
            .unwrap_err()
            .message
            .contains("repeated")
    );
    std::fs::remove_dir_all(root).unwrap();
}
