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

fn request() -> Create {
    Create {
        id: "a".repeat(32),
        general: true,
        ..Create::default()
    }
}

#[test]
fn general_creation_keeps_its_id_settings_and_empty_cwd() {
    let reply = serde_json::json!({
        "id": "a".repeat(32), "general": true, "cwd": "/server/general/a",
        "status": "idle", "updated": "2026-10-21T00:00:00Z",
    });
    let (client, task) = server(vec![reply.to_string()]);
    let mut request = request();
    request.provider = "claude".into();
    request.model = "picked".into();
    let info = client.create(&request).unwrap();
    assert!(info.general);
    let requests = task.join().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].0.starts_with("POST /v1/sessions "));
    assert_eq!(requests[0].1["general"], true);
    assert_eq!(requests[0].1["cwd"], "");
    assert_eq!(requests[0].1["id"], request.id);
    assert_eq!(requests[0].1["provider"], "claude");
    assert_eq!(requests[0].1["model"], "picked");
}

#[test]
fn general_creation_rejects_ambiguous_results_before_the_viewer_sends_input() {
    for (general, id, cwd) in [
        (false, "a".repeat(32), "/server"),
        (true, "b".repeat(32), "/server"),
        (true, "a".repeat(32), "relative"),
    ] {
        let reply = serde_json::json!({"general": general, "id": id, "cwd": cwd, "status": "idle", "updated": "2026-10-21T00:00:00Z"});
        let (client, task) = server(vec![reply.to_string()]);
        assert!(matches!(client.create(&request()), Err(Error::Decode(_))));
        assert_eq!(task.join().unwrap().len(), 1);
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
fn plain_close_posts_the_default_disposition() {
    let (client, task) = server(vec!["{}".into()]);
    client.close("owner", &crate::Close::default()).unwrap();
    let requests = task.join().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].0.starts_with("POST /v1/sessions/owner/close "));
    assert_eq!(
        requests[0].1,
        serde_json::json!({"keep_workspace": false, "force": false})
    );
}

#[test]
fn general_creation_retry_accepts_effective_project_after_move() {
    let mut request = request();
    request.project_id = Some("b".repeat(32));
    let original = serde_json::json!({"id":request.id,"general":true,"cwd":"/server/general/a",
        "status":"idle","updated":"2026-10-25T00:00:00Z","project_id":request.project_id});
    let change = ev_protocol::ProjectAssociation {
        request_id: "d".repeat(32),
        expected_revision: 0,
        project_id: "c".repeat(32),
    };
    let ack = serde_json::json!({"request":change,"revision":1,"current_revision":1,"current_project_id":change.project_id});
    let mut moved = original.clone();
    moved["project_id"] = change.project_id.clone().into();
    moved["project_revision"] = 1.into();
    let (client, task) = server(vec![
        original.to_string(),
        ack.to_string(),
        moved.to_string(),
    ]);
    client.create(&request).unwrap();
    client.associate_project(&request.id, &change).unwrap();
    let retried = client.create(&request);
    let requests = task.join().unwrap();
    assert_eq!(requests[0].1, requests[2].1);
    assert_eq!(retried.unwrap().project_id, Some(change.project_id));
}
