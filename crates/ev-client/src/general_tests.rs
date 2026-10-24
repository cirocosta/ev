use super::*;
use std::io::{BufReader, Write};

pub(super) fn server(
    replies: Vec<String>,
) -> (
    Client,
    std::thread::JoinHandle<Vec<(String, serde_json::Value)>>,
) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let client = Client::new(
        Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "test",
    );
    let task = std::thread::spawn(move || {
        let mut requests = Vec::new();
        for reply in replies {
            let until = std::time::Instant::now() + Duration::from_secs(5);
            let mut conn = loop {
                match listener.accept() {
                    Ok((conn, _)) => break conn,
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < until =>
                    {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(e) => panic!("accept: {e}"),
                }
            };
            conn.set_nonblocking(false).unwrap();
            conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse::<usize>().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            requests.push((first, serde_json::from_slice(&body).unwrap_or_default()));
            write!(
                conn,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
        }
        requests
    });
    (client, task)
}

const INFO: &str = r#"{"api":7,"capabilities":["general-sessions"]}"#;

fn request() -> Create {
    Create {
        id: "a".repeat(32),
        general: true,
        ..Create::default()
    }
}

#[test]
fn general_creation_does_not_fall_back_on_an_older_server() {
    let (client, task) = server(vec![r#"{"api":7,"capabilities":[]}"#.into()]);
    let error = client.create(&request()).unwrap_err().to_string();
    assert!(error.contains("Upgrade the executing server"), "{error}");
    let requests = task.join().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].0.starts_with("GET /v1/info "));
}

#[test]
fn general_creation_keeps_its_id_settings_and_empty_cwd() {
    let reply = serde_json::json!({
        "id": "a".repeat(32), "general": true, "cwd": "/server/general/a",
        "status": "idle", "updated": "2026-10-21T00:00:00Z",
    });
    let (client, task) = server(vec![INFO.into(), reply.to_string()]);
    let mut request = request();
    request.provider = "claude".into();
    request.model = "picked".into();
    let info = client.create(&request).unwrap();
    assert!(info.general);
    let requests = task.join().unwrap();
    assert!(requests[1].0.starts_with("POST /v1/sessions "));
    assert_eq!(requests[1].1["general"], true);
    assert_eq!(requests[1].1["cwd"], "");
    assert_eq!(requests[1].1["id"], request.id);
    assert_eq!(requests[1].1["provider"], "claude");
    assert_eq!(requests[1].1["model"], "picked");
}

#[test]
fn general_creation_rejects_ambiguous_results_before_the_viewer_sends_input() {
    for (general, id, cwd) in [
        (false, "a".repeat(32), "/server"),
        (true, "b".repeat(32), "/server"),
        (true, "a".repeat(32), "relative"),
    ] {
        let reply = serde_json::json!({"general": general, "id": id, "cwd": cwd, "status": "idle", "updated": "2026-10-21T00:00:00Z"});
        let (client, task) = server(vec![INFO.into(), reply.to_string()]);
        assert!(matches!(client.create(&request()), Err(Error::Decode(_))));
        assert_eq!(task.join().unwrap().len(), 2);
    }
}

#[test]
fn general_creation_rejects_explicit_paths_without_network_work() {
    let client = Client::new(Endpoint::Socket("/nonexistent".into()), "test");
    let mut request = request();
    request.cwd = "/directory".into();
    assert!(matches!(client.create(&request), Err(Error::Invalid(_))));
}

#[test]
fn workspace_choices_require_server_capability_without_posting() {
    for keep in [true, false] {
        let (client, task) = server(vec![r#"{"api":7,"capabilities":[]}"#.into()]);
        let result = client.archive("owner", keep, !keep);
        let error = result.unwrap_err().to_string();
        assert!(error.contains("Upgrade the executing server"), "{error}");
        let requests = task.join().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].0.starts_with("GET /v1/info "));
    }
}

#[test]
fn plain_close_posts_without_a_capability_check() {
    let (client, task) = server(vec!["{}".into()]);
    client.close("owner").unwrap();
    let requests = task.join().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].0.starts_with("POST /v1/sessions/owner/close "));
}

#[test]
fn blank_creation_negotiates_without_fallback_and_checks_binding() {
    let request = Create {
        id: "a".repeat(32),
        blank: true,
        ..Create::default()
    };
    let (client, task) = server(vec![INFO.into()]);
    assert!(matches!(client.create(&request), Err(Error::Invalid(_))));
    assert_eq!(task.join().unwrap().len(), 1);
    let info = r#"{"api":7,"capabilities":["owned-blank-workspaces-v1"]}"#;
    let reply = serde_json::json!({"id":request.id,"general":true,"cwd":"/server/root","status":"idle","updated":"2026-10-24T00:00:00Z","owned_workspace":{"id":"b".repeat(32),"owner":request.id,"root":"/server/root","device":1,"inode":2}});
    let (client, task) = server(vec![info.into(), reply.to_string()]);
    assert!(client.create(&request).unwrap().owned_workspace.is_some());
    let requests = task.join().unwrap();
    assert_eq!(requests[1].1["blank"], true);
    assert_eq!(requests[1].1["cwd"], "");
    let mut invalid = reply.clone();
    invalid["owned_workspace"] = serde_json::Value::Null;
    let (client, task) = server(vec![info.into(), invalid.to_string()]);
    assert!(matches!(client.create(&request), Err(Error::Decode(_))));
    task.join().unwrap();
}
