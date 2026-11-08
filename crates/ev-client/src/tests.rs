use super::*;
use std::io::{BufReader, Write};
use std::path::PathBuf;

#[test]
fn host_disk_is_optional_for_older_servers_and_decodes_byte_capacity() {
    for body in [r#"{"api":9}"#, r#"{"api":9,"host":{}}"#] {
        let info: Info = serde_json::from_str(body).unwrap();
        assert!(info.host.and_then(|host| host.disk).is_none());
    }
    let info: Info = serde_json::from_str(
        r#"{"api":9,"host":{"disk":{"path":"/server/state","total":1000,"available":250}}}"#,
    )
    .unwrap();
    assert_eq!(
        info.host.unwrap().disk.unwrap(),
        Disk {
            path: "/server/state".into(),
            total: 1000,
            available: 250
        }
    );
}

#[test]
fn tailnet_urls_use_the_default_http_port() {
    for (url, address) in [
        ("http://127.0.0.1", "127.0.0.1:80"),
        ("http://127.0.0.1:8080/", "127.0.0.1:8080"),
        ("http://[::1]", "[::1]:80"),
        ("http://box.tail.ts.net:9000", "box.tail.ts.net:9000"),
    ] {
        let client = Client::from_url(url, "test").unwrap();
        assert!(
            matches!(&client.endpoint, Endpoint::Tcp(a) if a == address),
            "{url}"
        );
    }
}

fn serve_discovery(
    replies: Vec<(&'static str, u16, &'static str)>,
) -> (Client, std::thread::JoinHandle<()>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let client = Client::new(
        Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "viewer",
    );
    let server = std::thread::spawn(move || {
        for (path, status, body) in replies {
            let (mut conn, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line, format!("GET {path} HTTP/1.1\r\n"));
            loop {
                line.clear();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
            }
            write!(
                conn,
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    (client, server)
}

#[test]
fn refresh_machines_requests_fresh_discovery() {
    let (client, server) = serve_discovery(vec![
        ("/v1/machines", 200, "[]"),
        (
            "/v1/machines?refresh=true",
            200,
            r#"[{"name":"xps","dns":"","os":"linux","online":true,"url":"http://127.0.0.1:7448"}]"#,
        ),
    ]);
    assert_eq!(client.machines().unwrap().len(), 0);
    assert_eq!(client.refresh_machines().unwrap()[0].name, "xps");
    server.join().unwrap();
}

#[test]
fn discover_fresh_reports_failure_and_allows_retry() {
    let (client, server) = serve_discovery(vec![
        ("/v1/info", 200, r#"{"api":9,"name":"fixture"}"#),
        (
            "/v1/machines?refresh=true",
            503,
            r#"{"error":"tailnet unavailable","code":"unavailable"}"#,
        ),
        ("/v1/info", 200, r#"{"api":9,"name":"fixture"}"#),
        (
            "/v1/machines?refresh=true",
            200,
            r#"[{"name":"xps","dns":"","os":"linux","online":true,"url":"http://127.0.0.1:7448"}]"#,
        ),
    ]);
    assert!(
        discover_fresh(&client)
            .unwrap_err()
            .to_string()
            .contains("tailnet unavailable")
    );
    let servers = discover_fresh(&client).unwrap();
    assert_eq!(servers.len(), 2);
    assert!(servers[0].local);
    assert_eq!(servers[1].machine, "xps");
    server.join().unwrap();
}

#[test]
fn discovery_preserves_local_without_a_tailnet() {
    let (client, server) = serve_discovery(vec![
        ("/v1/info", 200, r#"{"api":9,"name":"fixture"}"#),
        (
            "/v1/machines",
            503,
            r#"{"error":"unavailable","code":"unavailable"}"#,
        ),
        ("/v1/info", 200, r#"{"api":9,"name":"fixture"}"#),
        (
            "/v1/machines?refresh=true",
            404,
            r#"{"error":"no tailnet","code":"not_found"}"#,
        ),
    ]);
    assert!(discover(&client).unwrap()[0].local);
    assert!(discover_fresh(&client).unwrap()[0].local);
    server.join().unwrap();
}

#[test]
fn ssh_discovery_is_remote_despite_unix_transport() {
    let answer = |body: &str| {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    };
    let (endpoint, server) = serve(vec![
        answer(r#"{"api":9,"name":"local"}"#),
        answer(r#"[{"name":"ssh:mini","unix":"/tmp/private/s","online":true}]"#),
    ]);
    let servers = discover(&Client::new(endpoint, "viewer")).unwrap();
    assert_eq!(servers.len(), 2);
    assert!(servers[0].local);
    assert!(!servers[1].local);
    assert_eq!(servers[1].machine, "ssh:mini");
    assert_eq!(
        servers[1].client.endpoint(),
        &Endpoint::Socket(PathBuf::from("/tmp/private/s"))
    );
    server.join().unwrap();
    assert!(Client::from_url("unix:///tmp/private/s", "viewer").is_err());
}
#[test]
fn ssh_endpoint_contract_rejects_ambiguous_or_relative_paths() {
    for body in [
        r#"{"name":"mini","unix":"/tmp/s"}"#,
        r#"{"name":"ssh:mini","unix":"relative"}"#,
        r#"{"name":"ssh:mini","unix":"/tmp/s","url":"http://host:1"}"#,
    ] {
        let machine: Machine = serde_json::from_str(body).unwrap();
        assert!(machine_client(&machine, "viewer").is_err());
    }
}

#[test]
fn discover_accepts_the_compaction_attempt_api() {
    let answer = |body: &str| {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    };
    let (endpoint, server) = serve(vec![answer(r#"{"api":9,"name":"fixture"}"#), answer("[]")]);
    let servers = discover(&Client::new(endpoint, "viewer")).unwrap();
    assert_eq!(servers.len(), 1);
    assert!(servers[0].local);
    assert_eq!(servers[0].machine, "fixture");
    server.join().unwrap();
}

#[test]
fn label_refresh_keeps_the_unknown_session_code() {
    let answer = |body: &str| {
        format!(
            "HTTP/1.1 404 X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    };
    let summary = r#"{"summary":"New"}"#;
    let (endpoint, server) = serve(vec![
        answer(r#"{"error":"no such session","code":"not_found"}"#),
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{summary}",
            summary.len()
        ),
    ]);
    let client = Client::new(endpoint, "viewer");
    let unknown = client.refresh_label("s").unwrap_err();
    assert_eq!(unknown.code(), Some("not_found"), "{unknown}");
    assert_eq!(client.refresh_label("s").unwrap().summary, "New");
    server.join().unwrap();
}

#[test]
fn effort_choices_follow_connection_with_legacy_fallback() {
    let models: Models = serde_json::from_value(serde_json::json!({
        "efforts": ["minimal", "low", "medium", "high"],
        "providers": [
            {"name":"codex"},
            {"name":"my-claude", "efforts":["low", "medium", "high"]},
            {"name":"no-effort", "efforts":[]}
        ]
    }))
    .unwrap();
    assert_eq!(models.efforts_of("my-claude"), ["low", "medium", "high"]);
    assert_eq!(models.efforts_of(""), ["minimal", "low", "medium", "high"]);
    assert_eq!(models.efforts_of("unknown"), models.efforts);
    assert_eq!(models.efforts_of("no-effort"), [] as [String; 0]);
}

#[test]
fn models_follow_the_sessions_provider() {
    let provider = |name: &str, models: &[&str]| Provider {
        name: name.into(),
        models: models.iter().map(ToString::to_string).collect(),
        ..Default::default()
    };
    let mut models = Models {
        models: vec!["a".into()],
        ..Models::default()
    };
    assert_eq!(models.of("claude"), ["a"], "a server without providers");
    models.providers = vec![provider("codex", &["a"]), provider("claude", &["default"])];
    assert_eq!(models.of(""), ["a"]);
    assert_eq!(models.of("claude"), ["default"]);
    assert_eq!(models.of("other"), [] as [String; 0]);
    models.providers.remove(0);
    assert_eq!(
        models.of(""),
        [] as [String; 0],
        "empty historical provider remains Codex after removal"
    );
}

#[test]
fn discard_deletes_the_input_without_claiming_control() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut reader = BufReader::new(conn.try_clone().unwrap());
        let mut head = String::new();
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse::<usize>().unwrap();
            }
            head.push_str(&line);
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        write!(
            conn,
            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        (head, body)
    });
    let client = Client::new(Endpoint::Tcp(addr.to_string()), "viewer");
    client.discard("session-1", "input-1").unwrap();
    let (head, body) = server.join().unwrap();
    assert!(head.starts_with("POST /v1/sessions/session-1/commands HTTP/1.1\r\n"));
    assert!(
        head.to_ascii_lowercase()
            .contains("x-ev-client: viewer\r\n")
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
        serde_json::json!({"type":"discard","input":"input-1"})
    );
}

#[test]
fn planning_puts_only_mode_with_client_identity() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut reader = BufReader::new(conn.try_clone().unwrap());
        let mut head = String::new();
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse::<usize>().unwrap();
            }
            head.push_str(&line);
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        write!(
            conn,
            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        (head, body)
    });
    let client = Client::new(Endpoint::Tcp(addr.to_string()), "viewer");
    client.set_planning("session-1", true).unwrap();
    let (head, body) = server.join().unwrap();
    assert!(head.starts_with("POST /v1/sessions/session-1/commands HTTP/1.1\r\n"));
    assert!(
        head.to_ascii_lowercase()
            .contains("x-ev-client: viewer\r\n")
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
        serde_json::json!({"type":"planning","enabled":true})
    );
}

#[test]
fn fork_posts_exact_boundary_without_claiming_control() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut reader = BufReader::new(conn.try_clone().unwrap());
        let mut head = String::new();
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse::<usize>().unwrap();
            }
            head.push_str(&line);
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let response =
            r#"{"id":"target","cwd":"/w","status":"idle","updated":"2026-10-18T10:00:00Z"}"#;
        write!(
            conn,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{response}",
            response.len()
        )
        .unwrap();
        (head, body)
    });
    let client = Client::new(Endpoint::Tcp(addr.to_string()), "viewer");
    let info = client
        .fork("source/1", "target", 9_007_199_254_740_993)
        .unwrap();
    assert_eq!(info.id, "target");
    let (head, body) = server.join().unwrap();
    assert!(head.starts_with("POST /v1/sessions/source%2F1/fork HTTP/1.1\r\n"));
    assert!(
        head.to_ascii_lowercase()
            .contains("x-ev-client: viewer\r\n")
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
        serde_json::json!({"id": "target", "seq": 9_007_199_254_740_993_u64})
    );
}

/// Serves one canned answer per request on a local port and returns
/// the If-None-Match of each request.
fn serve(answers: Vec<String>) -> (Endpoint, std::thread::JoinHandle<Vec<Option<String>>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = Endpoint::Tcp(listener.local_addr().unwrap().to_string());
    let server = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for answer in answers {
            let (mut conn, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut tag = None;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.strip_prefix("If-None-Match:") {
                    tag = Some(value.trim().to_string());
                }
            }
            seen.push(tag);
            conn.write_all(answer.as_bytes()).unwrap();
        }
        seen
    });
    (endpoint, server)
}

#[test]
fn listing_decodes_creation_time_and_accepts_older_servers() {
    let raw = r#"{"id":"a","cwd":"/w","status":"idle","updated":"2026-10-21T12:00:00Z"}"#;
    let mut value: serde_json::Value = serde_json::from_str(raw).unwrap();
    let older: SessionInfo = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(older.created, None);
    assert_eq!(older.provider, "");
    value["created"] = "2026-10-20T12:00:00Z".into();
    value["provider"] = "ai-model-router".into();
    let current: SessionInfo = serde_json::from_value(value).unwrap();
    assert_eq!(current.provider, "ai-model-router");
    assert_eq!(
        current.created.unwrap().to_rfc3339(),
        "2026-10-20T12:00:00+00:00"
    );
}

#[test]
fn listing_again_reuses_an_unchanged_answer() {
    let body = r#"[{"id":"a","cwd":"/","status":"idle","created":"2026-01-02T03:04:05Z","updated":"2026-01-02T03:04:05Z"}]"#;
    let ok = |tag: &str| {
        format!(
            "HTTP/1.1 200 OK\r\n{tag}Content-Length: {}\r\n\r\n{body}",
            body.len()
        )
    };
    let (endpoint, server) = serve(vec![
        ok("ETag: \"1\"\r\n"),
        "HTTP/1.1 304 Not Modified\r\nETag: \"1\"\r\n\r\n".into(),
        ok(""),
        ok(""),
    ]);
    let client = Client::new(endpoint, "viewer");
    let mut last = Listed::default();
    let first = client.list_again(&mut last).unwrap();
    assert_eq!(first.len(), 1);
    let again = client.list_again(&mut last).unwrap();
    assert!(
        std::sync::Arc::ptr_eq(&again, &first),
        "304 shares the answer"
    );
    assert_eq!(client.list_again(&mut last).unwrap(), first, "untagged");
    assert_eq!(client.list_again(&mut last).unwrap(), first);
    let seen = server.join().unwrap();
    let tag = Some("\"1\"".to_string());
    assert_eq!(
        seen,
        [None, tag.clone(), tag, None],
        "an untagged answer drops the tag"
    );
}

#[test]
fn delete_session_sends_a_bare_delete_without_claiming_control() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut reader = BufReader::new(conn.try_clone().unwrap());
        let mut head = String::new();
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse::<usize>().unwrap();
            }
            head.push_str(&line);
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        write!(
            conn,
            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        (head, body)
    });
    let client = Client::new(Endpoint::Tcp(addr.to_string()), "viewer");
    client.delete_session("session-1").unwrap();
    let (head, body) = server.join().unwrap();
    assert!(head.starts_with("DELETE /v1/sessions/session-1 HTTP/1.1\r\n"));
    assert!(
        head.to_ascii_lowercase()
            .contains("x-ev-client: viewer\r\n")
    );
    assert_eq!(body, b"");
}

#[test]
fn archive_review_allows_blank_summary_but_preserves_size_limit() {
    for summary in ["", " \n\t"] {
        let review = ArchiveReview {
            summary: summary.into(),
            ..Default::default()
        };
        assert_eq!(review.validate(), Ok(()));
    }
    let review = ArchiveReview {
        summary: "x".repeat(16385),
        ..Default::default()
    };
    assert!(review.validate().is_err());
}

#[test]
fn archive_posts_explicit_keep_and_force_without_claiming_control() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut reader = BufReader::new(conn.try_clone().unwrap());
        let mut head = String::new();
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse::<usize>().unwrap();
            }
            head.push_str(&line);
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        write!(
            conn,
            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        (head, body)
    });
    let client = Client::new(Endpoint::Tcp(addr.to_string()), "viewer");
    client
        .close(
            "session-1",
            &Close {
                keep_workspace: true,
                ..Close::default()
            },
        )
        .unwrap();
    let (head, body) = server.join().unwrap();
    assert!(head.starts_with("POST /v1/sessions/session-1/close HTTP/1.1\r\n"));
    assert!(
        head.to_ascii_lowercase()
            .contains("x-ev-client: viewer\r\n")
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
        serde_json::json!({"keep_workspace": true, "force": false})
    );
}

#[test]
fn reviewed_archive_initial_request_never_keeps_or_forces_workspace() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut reader = BufReader::new(conn.try_clone().unwrap());
        let mut head = String::new();
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse::<usize>().unwrap();
            }
            head.push_str(&line);
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        write!(
            conn,
            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        (head, body)
    });
    let client = Client::new(Endpoint::Tcp(addr.to_string()), "viewer");
    client
        .close(
            "session-1",
            &Close {
                review: Some(ArchiveReview {
                    summary: "Retained context".into(),
                    ..Default::default()
                }),
                ..Close::default()
            },
        )
        .unwrap();
    let (head, body) = server.join().unwrap();
    assert!(head.starts_with("POST /v1/sessions/session-1/close HTTP/1.1\r\n"));
    assert!(
        head.to_ascii_lowercase()
            .contains("x-ev-client: viewer\r\n")
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
        serde_json::json!({"review": {"summary": "Retained context", "labels": []}, "keep_workspace": false, "force": false})
    );
}

#[test]
fn archive_discard_requires_explicit_force() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut reader = BufReader::new(conn.try_clone().unwrap());
        let mut head = String::new();
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse::<usize>().unwrap();
            }
            head.push_str(&line);
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        write!(
            conn,
            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        (head, body)
    });
    let client = Client::new(Endpoint::Tcp(addr.to_string()), "viewer");
    client
        .close(
            "session-1",
            &Close {
                force: true,
                ..Close::default()
            },
        )
        .unwrap();
    let (head, body) = server.join().unwrap();
    assert!(head.starts_with("POST /v1/sessions/session-1/close HTTP/1.1\r\n"));
    assert!(
        head.to_ascii_lowercase()
            .contains("x-ev-client: viewer\r\n")
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
        serde_json::json!({"keep_workspace": false, "force": true})
    );
}

#[test]
fn parses_tailnet_urls() {
    let c = Client::from_url("http://100.70.24.49:7448/", "x").unwrap();
    assert_eq!(c.endpoint(), &Endpoint::Tcp("100.70.24.49:7448".into()));
    assert!(Client::from_url("https://host:1", "x").is_err());
    assert!(Client::from_url("http://host:1/v1", "x").is_err());
}

/// An upload sends the image as it is, with its type, reports its
/// progress, and reads the server's description.
#[test]
fn uploads_report_progress_and_decode_the_reply() {
    use std::io::{BufRead, BufReader, Write};
    let dir = std::env::temp_dir().join(format!("ev-up-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let socket = dir.join("s");
    let _ = std::fs::remove_file(&socket);
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let server = std::thread::spawn(move || {
        let (conn, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(conn.try_clone().unwrap());
        let mut head = String::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            head.push_str(&line);
        }
        let mut body = vec![0; 200_000];
        reader.read_exact(&mut body).unwrap();
        let reply =
            r#"{"ref":"ab","name":"","mime":"image/png","size":200000,"width":4,"height":3}"#;
        write!(
            &conn,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{reply}",
            reply.len()
        )
        .unwrap();
        (head, body)
    });
    let client = Client::new(Endpoint::Socket(socket), "v");
    let image = vec![7u8; 200_000];
    let mut reports = Vec::new();
    let got = client
        .upload("s1", "image/png", &image, &mut |n| reports.push(n))
        .unwrap();
    let (head, body) = server.join().unwrap();
    assert!(head.starts_with("POST /v1/sessions/s1/blobs HTTP/1.1"));
    assert!(head.contains("Content-Type: image/png\r\n"));
    assert_eq!(body, image);
    assert_eq!(reports.last(), Some(&200_000));
    assert!(reports.len() > 1);
    assert_eq!(
        (got.reference.as_str(), got.width, got.height),
        ("ab", 4, 3)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn input_names_attachments_by_ref() {
    let mut input = Input {
        id: "i".into(),
        text: "t".into(),
        mode: "steer".into(),
        ..Input::default()
    };
    assert!(
        !String::from_utf8(encode(&input).unwrap())
            .unwrap()
            .contains("attachments")
    );
    input.attachments.push(ev_protocol::Attachment {
        reference: "ab".into(),
        name: "Screenshot 1".into(),
        ..Default::default()
    });
    let json = String::from_utf8(encode(&input).unwrap()).unwrap();
    assert!(
        json.contains(r#""attachments":[{"ref":"ab","name":"Screenshot 1""#),
        "{json}"
    );
}

#[test]
fn input_ids_are_32_hex() {
    let (a, b) = (new_input_id(), new_input_id());
    assert_eq!(a.len(), 32);
    assert!(
        a.chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    );
    assert_ne!(a, b);
}

#[test]
fn create_leaves_out_empty_settings() {
    let request = Create {
        id: "a".into(),
        cwd: "/w".into(),
        effort: "high".into(),
        ..Create::default()
    };
    assert_eq!(
        serde_json::to_string(&request).unwrap(),
        r#"{"id":"a","cwd":"/w","effort":"high"}"#
    );
}

#[test]
fn a_person_s_title_wins_over_the_label() {
    let listed = |meta: &str| -> SessionInfo {
        serde_json::from_str(&format!(
            r#"{{"id":"a","cwd":"/w","title":"fix it\nnow","status":"idle",
                "updated":"2026-10-19T10:00:00Z",
                "label":{{"title":"Auto","description":"For tabs.","summary":"s","state":"done"}}
                {meta}}}"#
        ))
        .unwrap()
    };
    let named =
        listed(r#","meta":{"title":{"text":"Mine","client":"v","time":"2026-10-19T10:00:00Z"}}"#);
    assert_eq!(named.display_title(), "Mine");
    let labelled = listed("");
    assert_eq!(labelled.display_title(), "Auto");
    assert_eq!(labelled.label.as_ref().unwrap().description, "For tabs.");
    let plain = SessionInfo {
        label: None,
        ..labelled
    };
    assert_eq!(plain.display_title(), "fix it");
    // a cleared field is sent empty; a kept one is left out.
    let change = MetaChange {
        title: Some(String::new()),
        ..MetaChange::default()
    };
    assert_eq!(serde_json::to_string(&change).unwrap(), r#"{"title":""}"#);
}

#[test]
fn decodes_archive_with_missing_fields() {
    for (archive, keep_workspace, complete) in [
        (serde_json::json!({"complete": true}), false, true),
        (serde_json::json!({"keep_workspace": true}), true, false),
    ] {
        let session: SessionInfo = serde_json::from_value(serde_json::json!({
            "id": "a", "cwd": "/w", "status": "closed",
            "updated": "2026-10-19T10:00:00Z",
            "archive": archive
        }))
        .unwrap();
        assert_eq!(
            session.archive,
            Some(Archive {
                keep_workspace,
                complete
            })
        );
    }
}

#[test]
fn decodes_refusals() {
    let err = refusal(409, br#"{"error":"attach again","code":"cursor"}"#);
    assert_eq!(err.code(), Some("cursor"));
    assert_eq!(
        refusal(502, b"bad gateway\n").to_string(),
        "bad gateway (502)"
    );
}

#[test]
fn decodes_plan_steps_in_listings() {
    let info: SessionInfo = serde_json::from_value(serde_json::json!({
        "id": "a", "cwd": "/w", "status": "idle", "updated": "2026-10-18T10:00:00Z",
        "plan": {"title": "Ship",
            "steps": [
                {"text": "build", "status": "done"},
                {"text": "test", "status": "in_progress"},
                {"text": "tag 世界", "status": "pending"}
            ]}
    }))
    .unwrap();
    let plan = info.plan.unwrap();
    assert_eq!(plan.title, "Ship");
    assert_eq!(
        plan.steps,
        vec![
            ev_protocol::Step {
                text: "build".into(),
                status: "done".into()
            },
            ev_protocol::Step {
                text: "test".into(),
                status: "in_progress".into()
            },
            ev_protocol::Step {
                text: "tag 世界".into(),
                status: "pending".into()
            },
        ]
    );
}

#[test]
fn decodes_what_waits_in_listings() {
    let raw = r#"[{"id":"a","cwd":"/w","status":"approval","updated":"2026-10-18T10:00:00Z","model":"m","started":"2026-10-18T09:58:00Z","activity":"running shell","approval":{"id":"p","call_id":"c","tool":"shell","effect":"run make in /w","hint":"make"},"ended":{"time":"2026-10-18T09:00:00Z","status":"error","error":"boom"}},{"id":"b","cwd":"/w","status":"question","updated":"2026-10-18T10:00:00Z","question":{"id":"q","call_id":"c","questions":[{"question":"Which?","options":[{"title":"x"}]}]}},{"id":"c","cwd":"/w","status":"idle","updated":"2026-10-18T10:00:00Z"}]"#;
    let infos: Vec<SessionInfo> = serde_json::from_str(raw).unwrap();
    let approval = infos[0].approval.as_ref().unwrap();
    assert_eq!(
        (approval.id.as_str(), approval.hint.as_str()),
        ("p", "make")
    );
    assert!(infos[0].failed() && infos[0].started.is_some());
    let question = infos[1].question.as_ref().unwrap();
    assert_eq!(question.questions[0].options[0].title, "x");
    assert!(infos[2].approval.is_none() && infos[2].ended.is_none() && !infos[2].failed());
}

#[test]
fn decodes_activity() {
    let raw = r#"{"now":"2026-01-02T04:00:00Z","since":"2026-01-02T03:00:00Z","sessions":[{"id":"a","cwd":"/w","title":"t","status":"running","updated":"2026-01-02T03:59:00Z","parent":{"session":"p","call":"c"},"spans":[{"kind":"turn","start":"2026-01-02T03:10:00Z","end":"2026-01-02T03:20:00Z"},{"kind":"tool","start":"2026-01-02T03:50:00Z","name":"shell"}]}]}"#;
    let activity: Activity = serde_json::from_str(raw).unwrap();
    let s = &activity.sessions[0];
    assert_eq!(s.info.status, "running");
    assert_eq!(
        s.info.parent.as_ref().map(|p| p.session.as_str()),
        Some("p")
    );
    assert!(s.spans[0].end.is_some());
    assert_eq!((s.spans[1].end, s.spans[1].name.as_str()), (None, "shell"));
}

#[test]
fn decodes_machine_reports() {
    let raw = r#"{"time":"2026-10-18T10:00:00Z","sessions":[{"id":"a","cwd":"/w","status":"idle","shells":[{"id":"sh1","command":"sleep 600","pid":42,"running":true,"started":"2026-10-18T09:59:00Z","processes":1,"cpu_ms":12,"rss":1048576}]}],"projects":[{"dir":"/w","sessions":2,"git":{"branch":"main","dirty":3}},{"dir":"/gone","sessions":1,"error":"not a git repository"}]}"#;
    let report: MachineReport = serde_json::from_str(raw).unwrap();
    let shells = report.sessions.unwrap()[0].shells.clone().unwrap();
    assert_eq!((shells[0].pid, shells[0].rss), (42, 1 << 20));
    let projects = report.projects.unwrap();
    assert_eq!(projects[0].git.as_ref().map(|g| g.dirty), Some(3));
    assert!(projects[1].git.is_none());
    let empty: MachineReport = serde_json::from_str(r#"{"sessions":null}"#).unwrap();
    assert!(empty.sessions.is_none());
}

#[test]
fn decodes_machines_with_self() {
    let raw = r#"[{"name":"air","online":true,"self":true},{"name":"xps","url":"http://1.2.3.4:7448","host":{"cpus":16},"build":"v1-2-g3"}]"#;
    let machines: Vec<Machine> = serde_json::from_str(raw).unwrap();
    assert!(machines[0].this);
    assert_eq!(
        (machines[0].build.as_str(), machines[1].build.as_str()),
        ("", "v1-2-g3")
    );
    assert_eq!(machines[1].host.as_ref().map(|h| h.cpus), Some(16));
}

#[test]
fn decodes_host_health() {
    let raw = r#"{"os":"linux","cpus":2,"load1":0.5,"mem_total":2048,"mem_available":512,"uptime":90,"sessions":{"running":1,"approval":0,"idle":3},"shells":2}"#;
    let host: Host = serde_json::from_str(raw).unwrap();
    assert_eq!(
        (host.mem_total, host.mem_available, host.uptime),
        (2048, 512, 90)
    );
    assert_eq!(host.sessions.running + host.sessions.idle, 4);
    let old: Host = serde_json::from_str(r#"{"os":"darwin","cpus":8}"#).unwrap();
    assert_eq!((old.mem_available, old.uptime), (0, 0));
    assert!(old.checkouts.is_none());
    let raw = r#"{"cpus":1,"checkouts":[{"dir":"/w/ev","repo":"github.com/c/ev"},{"dir":"/w/x"}]}"#;
    let new: Host = serde_json::from_str(raw).unwrap();
    let checkouts = new.checkouts.unwrap();
    assert_eq!(checkouts[0].repo, "github.com/c/ev");
    assert_eq!(checkouts[1].repo, "");
    let null: Host = serde_json::from_str(r#"{"checkouts":null}"#).unwrap();
    assert!(null.checkouts.is_none());
}

mod identity_tests {
    #[derive(serde::Deserialize)]
    struct Legacy {
        api: u32,
    }

    #[test]
    fn info_identity_compatibility() {
        use super::Info;
        use serde_json::json;
        assert!(
            serde_json::from_value::<Info>(json!({"api":8}))
                .unwrap()
                .owner_domain
                .is_none()
        );
        for domain in [
            json!(null),
            json!({}),
            json!({"server_id":"a".repeat(32)}),
            json!({"server_id":"A".repeat(32),"account_id":"b".repeat(32)}),
        ] {
            assert!(
                serde_json::from_value::<Info>(json!({"api":8,"owner_domain":domain})).is_err()
            );
        }
        let info = json!({"api":8,"owner_domain":{"server_id":"a".repeat(32),"account_id":"b".repeat(32),"future":true},"future":42});
        assert!(
            serde_json::from_value::<Info>(info.clone())
                .unwrap()
                .owner_domain
                .is_some()
        );
        assert_eq!(serde_json::from_value::<Legacy>(info).unwrap().api, 8);
    }
}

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
    let ack = serde_json::json!({"seq":2,"project":{"request":change,"revision":1,"current_revision":1,"current_project_id":change.project_id}});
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

#[test]
fn session_commands_use_their_resource_routes() {
    let (client, task) = server(vec!["{}".into(); 7]);
    let s = "s";
    client
        .configure(
            s,
            &Change {
                effort: "high".into(),
                ..Change::default()
            },
        )
        .unwrap();
    client
        .set_meta(
            s,
            &MetaChange {
                title: Some("t".into()),
                ..MetaChange::default()
            },
        )
        .unwrap();
    let decision = Decision {
        approval: "a/1".into(),
        approved: true,
        reason: String::new(),
    };
    client.decide(s, &decision).unwrap();
    let answer = Answer {
        question: "q".into(),
        answers: vec![ev_protocol::Reply {
            text: "small".into(),
            ..ev_protocol::Reply::default()
        }],
        reason: String::new(),
    };
    client.answer(s, &answer).unwrap();
    client
        .act(&crate::Act {
            id: "session/s".into(),
            state: "failed".into(),
            action: "retry".into(),
            key: "k".into(),
            claim: false,
        })
        .unwrap();
    client.voice_action(&crate::VoiceAction::Mute).unwrap();
    client.submit(s, &ev_protocol::Input::default()).unwrap();
    let requests = task.join().unwrap();
    let heads: Vec<_> = requests
        .iter()
        .map(|(head, _)| head.split(' ').take(2).collect::<Vec<_>>().join(" "))
        .collect();
    assert_eq!(
        heads,
        [
            "POST /v1/sessions/s/commands",
            "POST /v1/sessions/s/commands",
            "POST /v1/sessions/s/commands",
            "POST /v1/sessions/s/commands",
            "POST /v1/notifications/session%2Fs/act",
            "PATCH /v1/voice",
            "POST /v1/sessions/s/commands",
        ]
    );
    assert_eq!(
        requests[2].1,
        serde_json::json!({"type":"decide","approval":"a/1","approved":true})
    );
    assert_eq!(
        requests[3].1,
        serde_json::json!({"type":"answer","question":"q","answers":[{"text":"small"}]})
    );
    assert_eq!(
        requests[4].1,
        serde_json::json!({"state":"failed","action":"retry","key":"k"})
    );
    assert_eq!(requests[5].1, serde_json::json!({"muted":true}));
}

#[test]
fn a_goal_set_without_an_id_sends_one() {
    let (client, task) = server(vec!["{}".into()]);
    let set = ev_protocol::GoalChange {
        action: "set".into(),
        objective: "o".into(),
        ..ev_protocol::GoalChange::default()
    };
    client.goal("s", &set).unwrap();
    let requests = task.join().unwrap();
    let id = requests[0].1["id"].as_str().unwrap();
    assert!(ev_protocol::is_lower_hex(id, 32), "{id}");
}

#[test]
fn goal_changes_map_onto_goal_commands() {
    let (client, task) = server(vec!["{}".into(); 5]);
    let goal = |action: &str| ev_protocol::GoalChange {
        id: if action == "set" {
            "g".repeat(32)
        } else {
            String::new()
        },
        action: action.into(),
        objective: if action == "set" {
            "o".into()
        } else {
            String::new()
        },
        ..ev_protocol::GoalChange::default()
    };
    for action in ["set", "edit", "pause", "resume", "clear"] {
        client.goal("s", &goal(action)).unwrap();
    }
    let requests = task.join().unwrap();
    let heads: Vec<_> = requests
        .iter()
        .map(|(head, _)| head.split(' ').take(2).collect::<Vec<_>>().join(" "))
        .collect();
    assert!(
        heads
            .iter()
            .all(|head| head == "POST /v1/sessions/s/commands")
    );
    // the caller's id goes as it is, so a resent set starts no second goal.
    assert_eq!(
        requests[0].1,
        serde_json::json!({"type":"goal.set","id":"g".repeat(32),"objective":"o"})
    );
    let kinds: Vec<_> = requests
        .iter()
        .map(|(_, body)| body["type"].clone())
        .collect();
    assert_eq!(
        kinds,
        [
            "goal.set",
            "goal.edit",
            "goal.pause",
            "goal.resume",
            "goal.clear"
        ]
    );
}

#[test]
fn planning_implementation_transport_retries_exact_snapshot_without_mode_fallback() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let client = Client::new(
        Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "viewer",
    );
    let input = Input {
        id: "stable".into(),
        text: ev_protocol::IMPLEMENT_PLAN_TEXT.into(),
        mode: "steer".into(),
        implementation: Some(ev_protocol::PlanImplementation {
            goal: true,
            version: "v1".into(),
            content: "# Accepted\nplan".into(),
        }),
        ..Default::default()
    };
    let expected = input.clone();
    let server = std::thread::spawn(move || {
        let mut bodies = Vec::new();
        for attempt in 0..2 {
            let (mut conn, _) = listener.accept().unwrap();
            conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut head = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse::<usize>().unwrap();
                }
                head.push_str(&line);
            }
            assert!(head.starts_with("POST /v1/sessions/s/commands HTTP/1.1\r\n"));
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            assert_eq!(
                serde_json::from_slice::<ev_protocol::command::Command>(&body).unwrap(),
                ev_protocol::command::Command::Input((&expected).into())
            );
            bodies.push(body);
            if attempt == 1 {
                let body = r#"{"code":"invalid","error":"unknown field implementation"}"#;
                write!(conn,"HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
        }
        assert_eq!(bodies[0], bodies[1]);
    });
    assert!(client.submit("s", &input).is_err());
    server.join().unwrap();
}

/// Answers each request on `listener` in turn, returning the request line
/// and body of each.
fn answer_in_turn(
    listener: std::net::TcpListener,
    statuses: Vec<&'static str>,
) -> std::thread::JoinHandle<Vec<(String, Vec<u8>)>> {
    listener.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        let mut seen = Vec::new();
        for status in statuses {
            // a client that stops retrying leaves the rest unanswered.
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            let mut conn = loop {
                match listener.accept() {
                    Ok((conn, _)) => break conn,
                    Err(_) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => return seen,
                }
            };
            conn.set_nonblocking(false).unwrap();
            conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse::<usize>().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            seen.push((request.trim_end().to_owned(), body));
            write!(
                conn,
                "HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            )
            .unwrap();
        }
        seen
    })
}

#[test]
fn submit_and_claim_retry_a_proxy_status_with_the_same_input() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let client = Client::new(
        Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "cli",
    );
    let server = answer_in_turn(
        listener,
        vec![
            "502 Bad Gateway",
            "200 OK",
            "503 Service Unavailable",
            "200 OK",
        ],
    );
    let input = Input {
        id: "stable".into(),
        text: "hi".into(),
        ..Default::default()
    };
    client.submit("s", &input).unwrap();
    client.claim("s").unwrap();
    let seen = server.join().unwrap();
    assert_eq!(seen.len(), 4);
    assert!(seen[0].0.starts_with("POST /v1/sessions/s/commands "));
    assert_eq!(seen[0].1, seen[1].1, "a retry sends the same input id");
    assert!(seen[2].0.starts_with("POST /v1/sessions/s/commands "));
}

#[test]
fn submit_gives_up_on_a_proxy_status_after_its_attempts() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let client = Client::new(
        Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "cli",
    );
    let server = answer_in_turn(listener, vec!["504 Gateway Timeout"; 3]);
    let error = client.submit("s", &Input::default()).unwrap_err();
    assert!(
        matches!(error, Error::Refused { status: 504, .. }),
        "{error}"
    );
    assert_eq!(server.join().unwrap().len(), 3);
}
