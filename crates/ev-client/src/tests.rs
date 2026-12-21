use super::*;
use std::collections::HashMap;
use std::io::{BufReader, Write};
use std::ops::ControlFlow;
use std::path::PathBuf;

#[test]
fn info_tells_another_api_apart_from_an_unreadable_answer() {
    let api = ev_protocol::API;
    let other = api + 1;
    // another API: told as that, with its build, even when the rest of
    // the answer is not this client's shape
    let body = format!(r#"{{"api":{other},"build":"abd9a26","host":7}}"#);
    let error = decode_info(body.as_bytes()).unwrap_err().to_string();
    assert!(
        error.contains(&format!("(build abd9a26) speaks API {other},")) && error.contains("update"),
        "{error}"
    );
    // the same API with a field this client cannot read: named by its
    // build, and the body is not echoed
    let body = format!(r#"{{"api":{api},"build":"b1","host":7}}"#);
    let error = decode_info(body.as_bytes()).unwrap_err().to_string();
    assert!(
        error.contains(&format!("same API {api} (build b1) does not decode")),
        "{error}"
    );
    // another API whose labels changed shape still gets the version
    // message, and only `api` decides
    for body in [
        format!(r#"{{"api":{other},"build":{{"sha":"abc"}},"host":7}}"#),
        format!(r#"{{"api":{other},"name":null,"host":7}}"#),
    ] {
        let failed = decode_info_named(body.as_bytes()).unwrap_err();
        assert!(
            failed
                .error
                .to_string()
                .contains(&format!("speaks API {other},")),
            "{body}: {}",
            failed.error
        );
        assert_eq!(failed.name, None);
    }
    // the name of an unreadable answer is kept, for the machine it names
    let body = format!(r#"{{"api":{other},"name":"alpha","host":7}}"#);
    assert_eq!(
        decode_info_named(body.as_bytes())
            .unwrap_err()
            .name
            .as_deref(),
        Some("alpha")
    );
    // a readable answer of another API decodes; the caller checks it
    let info = decode_info(format!(r#"{{"api":{other}}}"#).as_bytes()).unwrap();
    assert_eq!(info.api, other);
    let info = decode_info(format!(r#"{{"api":{api},"build":"b1"}}"#).as_bytes()).unwrap();
    assert_eq!(info.build, "b1");
    // not an ev server's answer at all
    assert!(matches!(decode_info(b"<html>"), Err(Error::Decode(_))));
}

#[test]
fn an_api_mismatch_says_which_side_needs_updating() {
    let api = ev_protocol::API;
    // an older server: the server needs updating, named by its build,
    // whether its answer decodes or not
    let older = format!(r#"{{"api":{},"build":"abd9a26","host":7}}"#, api - 1);
    let error = decode_info(older.as_bytes()).unwrap_err().to_string();
    assert!(
        error.contains("(build abd9a26)") && error.ends_with("update the ev server"),
        "{error}"
    );
    let readable: Info =
        serde_json::from_str(&format!(r#"{{"api":{},"build":"abd9a26"}}"#, api - 1)).unwrap();
    let error = discovery::check_api(&readable).unwrap_err().to_string();
    assert!(
        error.contains("(build abd9a26)") && error.ends_with("update the ev server"),
        "{error}"
    );
    // a newer server: this client is the one behind
    let newer = format!(r#"{{"api":{},"host":7}}"#, api + 1);
    let error = decode_info(newer.as_bytes()).unwrap_err().to_string();
    assert!(error.ends_with("update this client"), "{error}");
}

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
fn model_efforts_keep_the_provider_fallback() {
    let models: Models = serde_json::from_value(serde_json::json!({
        "efforts":["minimal","low"],
        "providers":[
            {"name":"codex","models":["known","custom"],"efforts":["minimal","low"],"model_efforts":{"known":["low","max"]}},
            {"name":"claude","efforts":["low","medium","high"]}
        ]
    }))
    .unwrap();
    assert_eq!(models.efforts_for("codex", "known"), ["low", "max"]);
    assert_eq!(models.efforts_for("", ""), ["low", "max"]);
    assert_eq!(models.efforts_for("codex", "custom"), ["minimal", "low"]);
    assert_eq!(
        models.efforts_for("claude", "opus"),
        ["low", "medium", "high"]
    );
}

#[test]
fn blank_model_efforts_follow_the_advertised_default() {
    let mut models: Models = serde_json::from_value(serde_json::json!({
        "providers":[{
            "name":"codex",
            "default_model":"gpt-6.1-terra",
            "models":[],
            "efforts":["minimal","low","medium","high"],
            "model_efforts":{"gpt-6.1-terra":["low","medium","high","xhigh","max"]}
        }]
    }))
    .unwrap();
    let expected = ["low", "medium", "high", "xhigh", "max"];
    assert_eq!(models.efforts_for("codex", ""), expected);
    models.providers[0].models.push("custom".into());
    assert_eq!(models.efforts_for("codex", ""), expected);
    assert_eq!(
        models.efforts_for("codex", "custom"),
        ["minimal", "low", "medium", "high"]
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
fn create_contract_accepts_legacy_and_parent_and_rejects_unknown_fields() {
    let legacy: Create = serde_json::from_str(r#"{"id":"a"}"#).unwrap();
    assert_eq!(legacy.cwd, "");
    assert!(legacy.parent.is_none());
    let with_parent: Create = serde_json::from_str(
        r#"{"id":"a","env":["A=B"],"permissions":"read-only","parent":{"session":"s","call":"c"}}"#,
    )
    .unwrap();
    assert_eq!(with_parent.parent.as_ref().unwrap().session, "s");
    let encoded = serde_json::to_value(&with_parent).unwrap();
    assert_eq!(encoded["parent"]["call"], "c");
    assert_eq!(encoded["env"][0], "A=B");
    assert_eq!(encoded["permissions"], "read-only");
    assert!(serde_json::from_str::<Create>(r#"{"unknown":true}"#).is_err());
}

#[test]
fn session_counters_default_for_old_servers_and_decode_current_values() {
    let legacy: SessionInfo = serde_json::from_str(
        r#"{"id":"a","cwd":"/w","status":"idle","updated":"2026-10-18T10:00:00Z"}"#,
    )
    .unwrap();
    assert_eq!(
        (
            legacy.incarnation,
            legacy.queued,
            legacy.last_seq,
            legacy.watchers
        ),
        (None, 0, 0, 0)
    );
    let current: SessionInfo = serde_json::from_str(r#"{"id":"a","cwd":"/w","status":"idle","updated":"2026-10-18T10:00:00Z","incarnation":"i","queued":2,"last_seq":3,"watchers":4}"#).unwrap();
    assert_eq!(
        (
            current.incarnation.as_deref(),
            current.queued,
            current.last_seq,
            current.watchers
        ),
        (Some("i"), 2, 3, 4)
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
    let change = command::Meta {
        title: Some(String::new()),
        ..command::Meta::default()
    };
    assert_eq!(serde_json::to_string(&change).unwrap(), r#"{"title":""}"#);
}

#[test]
fn decodes_a_plan_waiting_for_review() {
    let listed = |extra: &str| -> SessionInfo {
        serde_json::from_str(&format!(
            r#"{{"id":"a","cwd":"/w","status":"idle","updated":"2026-10-19T10:00:00Z"{extra}}}"#
        ))
        .unwrap()
    };
    assert_eq!(listed("").proposal, None);
    assert_eq!(
        listed(r#","proposal":{"version":"v1"}"#).proposal,
        Some(ev_protocol::PlanProposal {
            version: "v1".into()
        })
    );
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
    assert_eq!(err.reason(), None);
    for (field, expected) in [
        (r#", "reason":"future_reason""#, Some("future_reason")),
        (r#", "reason":7"#, None),
        (r#", "reason":null"#, None),
        (r#", "reason":{}"#, None),
    ] {
        let body = format!(r#"{{"error":"attach again","code":"cursor"{field}}}"#);
        let err = refusal(409, body.as_bytes());
        assert_eq!(err.reason(), expected);
        assert_eq!(err.code(), Some("cursor"));
        assert_eq!(err.to_string(), "attach again (409)");
    }
    assert_eq!(Error::Invalid("bad".into()).reason(), None);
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
            serde_json::from_value::<Info>(json!({"api":9}))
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
                serde_json::from_value::<Info>(json!({"api":9,"owner_domain":domain})).is_err()
            );
        }
        let info = json!({"api":9,"owner_domain":{"server_id":"a".repeat(32),"account_id":"b".repeat(32),"future":true},"future":42});
        assert!(
            serde_json::from_value::<Info>(info.clone())
                .unwrap()
                .owner_domain
                .is_some()
        );
        assert_eq!(serde_json::from_value::<Legacy>(info).unwrap().api, 9);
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

#[test]
fn changes_summary_accepts_legacy_rows_and_rejects_malformed_patches() {
    let (client, requests) = server(vec![
        r#"{"files":[{"net":{}}]}"#.into(),
        r#"{"files":[{"net":{}},{"added":9},{"net_available":true,"added":3}]}"#.into(),
        r#"{"files":[{"net":{"hunks":42}}]}"#.into(),
    ]);
    assert!(client.changes("session").unwrap()[0].net.is_some());
    let files = client.changes_summary("session").unwrap();
    assert!(files[0].net.is_some());
    assert_eq!(files[0].net_available, None);
    assert!(files[1].net.is_none());
    assert_eq!(files[1].net_available, None);
    assert_eq!(files[2].net_available, Some(true));
    assert!(client.changes_summary("session").is_err());
    let requests: Vec<_> = requests
        .join()
        .unwrap()
        .into_iter()
        .map(|(line, _)| line)
        .collect();
    assert_eq!(
        requests,
        [
            "GET /v1/sessions/session/changes HTTP/1.1\r\n",
            "GET /v1/sessions/session/changes?view=summary HTTP/1.1\r\n",
            "GET /v1/sessions/session/changes?view=summary HTTP/1.1\r\n",
        ]
    );
}

fn request() -> Create {
    Create {
        id: "a".repeat(32),
        general: true,
        ..Create::default()
    }
}

#[test]
fn mismatched_session_ids_are_rejected() {
    let reply = r#"{"id":"wrong","cwd":"/w","status":"idle","updated":"2026-10-18T10:00:00Z"}"#;
    let (client, task) = server(vec![reply.into(); 5]);
    let request = Create {
        id: "target".into(),
        cwd: "/w".into(),
        ..Create::default()
    };
    assert!(matches!(client.create(&request), Err(Error::Decode(_))));
    assert!(matches!(client.session("target"), Err(Error::Decode(_))));
    assert!(matches!(
        client.fork("source", "target", 1),
        Err(Error::Decode(_))
    ));
    let transport = client.transport().unwrap();
    assert!(matches!(
        block_on(transport.create(&request)),
        Err(Error::Decode(_))
    ));
    assert!(matches!(
        block_on(transport.session("target")),
        Err(Error::Decode(_))
    ));
    assert_eq!(task.join().unwrap().len(), 5);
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
fn fork_posts_exact_boundary_without_claiming_control() {
    let reply = r#"{"id":"target","cwd":"/w","status":"idle","updated":"2026-10-18T10:00:00Z"}"#;
    let (client, task) = server(vec![reply.into()]);
    let info = client
        .fork("source/1", "target", 9_007_199_254_740_993)
        .unwrap();
    assert_eq!(info.id, "target");
    // one request: nothing claimed control first.
    let requests = task.join().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0]
            .0
            .starts_with("POST /v1/sessions/source%2F1/forks ")
    );
    assert_eq!(
        requests[0].1,
        serde_json::json!({"id": "target", "seq": 9_007_199_254_740_993_u64})
    );
}

#[test]
fn guarded_fork_posts_source_incarnation_once() {
    let reply = r#"{"id":"target","cwd":"/w","status":"idle","updated":"2026-10-18T10:00:00Z"}"#;
    let (client, task) = server(vec![reply.into()]);
    assert_eq!(
        client
            .fork_guarded("source/1", "target", 42, "source-inc")
            .unwrap()
            .id,
        "target"
    );
    let requests = task.join().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0]
            .0
            .starts_with("POST /v1/sessions/source%2F1/forks ")
    );
    assert_eq!(
        requests[0].1,
        serde_json::json!({"id":"target", "seq":42, "expected_incarnation":"source-inc"})
    );
    let offline = Client::new(Endpoint::Socket("/nonexistent".into()), "test");
    assert!(matches!(
        offline.fork_guarded("source", "target", 42, " "),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn delete_session_sends_a_bare_delete_without_claiming_control() {
    let (client, task) = server(vec![String::new()]);
    client.delete_session("session-1").unwrap();
    let requests = task.join().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].0.starts_with("DELETE /v1/sessions/session-1 "));
    assert_eq!(requests[0].1, serde_json::Value::Null);
}

/// A close sends exactly what was chosen, in one request that claims no
/// control: a plain one keeps and forces nothing, a reviewed one neither,
/// and a discard only with its explicit force.
#[test]
fn archive_puts_the_chosen_disposition_without_claiming_control() {
    let review = ArchiveReview {
        summary: "Retained context".into(),
        ..Default::default()
    };
    for (close, body) in [
        (
            Close::default(),
            serde_json::json!({"keep_workspace": false, "force": false}),
        ),
        (
            Close {
                keep_workspace: true,
                ..Close::default()
            },
            serde_json::json!({"keep_workspace": true, "force": false}),
        ),
        (
            Close {
                force: true,
                ..Close::default()
            },
            serde_json::json!({"keep_workspace": false, "force": true}),
        ),
        (
            Close {
                review: Some(review),
                ..Close::default()
            },
            serde_json::json!({"review": {"summary": "Retained context", "labels": []}, "keep_workspace": false, "force": false}),
        ),
    ] {
        let (client, task) = server(vec!["{}".into()]);
        client.close("session-1", &close).unwrap();
        let requests = task.join().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(
            requests[0]
                .0
                .starts_with("PUT /v1/sessions/session-1/archive ")
        );
        assert_eq!(requests[0].1, body);
    }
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
fn session_changes_are_commands() {
    let (client, task) = server(vec!["{}".into(); 9]);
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
            &command::Meta {
                title: Some("t".into()),
                ..command::Meta::default()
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
    client
        .submit(s, &ev_protocol::Input::default(), None)
        .unwrap();
    client.discard(s, "i").unwrap();
    client.set_planning(s, true).unwrap();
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
            "POST /v1/sessions/s/commands",
            "POST /v1/sessions/s/commands",
        ]
    );
    assert_eq!(
        requests[2].1,
        serde_json::json!({"type":"approval.decide","approval":"a/1","approved":true})
    );
    assert_eq!(
        requests[3].1,
        serde_json::json!({"type":"question.answer","question":"q","answers":[{"text":"small"}]})
    );
    assert_eq!(
        requests[4].1,
        serde_json::json!({"state":"failed","action":"retry","key":"k"})
    );
    assert_eq!(requests[5].1, serde_json::json!({"muted":true}));
    assert_eq!(
        requests[7].1,
        serde_json::json!({"type":"input.discard","input":"i"})
    );
    assert_eq!(
        requests[8].1,
        serde_json::json!({"type":"planning.set","enabled":true})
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
    let mut expected = ev_protocol::command::InputCommand::from(&input);
    expected.expected_incarnation = Some("inc".into());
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
                ev_protocol::command::Command::Input(expected.clone())
            );
            bodies.push(body);
            if attempt == 1 {
                let body = r#"{"code":"invalid","error":"unknown field implementation"}"#;
                write!(conn,"HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
        }
        assert_eq!(bodies[0], bodies[1]);
    });
    assert!(client.submit("s", &input, Some("inc")).is_err());
    server.join().unwrap();
}

/// Records each request's line and body, then replies or drops the connection.
fn answer_in_turn(
    listener: std::net::TcpListener,
    statuses: Vec<Option<&'static str>>,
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
                assert_ne!(
                    reader.read_line(&mut line).unwrap(),
                    0,
                    "request headers ended early"
                );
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
            if let Some(status) = status {
                write!(
                    conn,
                    "HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
                )
                .unwrap();
            }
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
            Some("502 Bad Gateway"),
            Some("200 OK"),
            Some("503 Service Unavailable"),
            Some("200 OK"),
        ],
    );
    let input = Input {
        id: "stable".into(),
        ..Default::default()
    };
    client.submit("s", &input, Some("inc")).unwrap();
    client.claim("s").unwrap();
    let seen = server.join().unwrap();
    assert_eq!(seen.len(), 4);
    assert!(seen[0].0.starts_with("POST /v1/sessions/s/commands "));
    assert_eq!(seen[0].1, seen[1].1, "a retry sends the same input id");
    assert!(seen[2].0.starts_with("POST /v1/sessions/s/commands "));
}

#[test]
fn unfenced_submit_stops_after_one_proxy_failure() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let client = Client::new(
        Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "cli",
    );
    let server = answer_in_turn(listener, vec![Some("504 Gateway Timeout")]);
    let error = client.submit("s", &Input::default(), None).unwrap_err();
    assert!(error.uncertain);
    assert!(matches!(error.error, Error::Refused { status: 504, .. }));
    assert_eq!(server.join().unwrap().len(), 1);
}

/// Runs an async transport call to its end on a runtime of its own.
fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

#[test]
fn async_command_retries_send_identical_bodies() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let transport = Client::new(
        Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "cli",
    )
    .transport()
    .unwrap();
    let ok = Some("200 OK");
    let server = answer_in_turn(
        listener,
        vec![
            Some("502 Bad Gateway"),
            ok,
            None,
            None,
            ok,
            None,
            None,
            None,
            Some("503 Service Unavailable"),
            Some("503 Service Unavailable"),
        ],
    );
    let input = Input {
        id: "stable".into(),
        ..Default::default()
    };
    block_on(async {
        transport.submit("s", &input, Some("inc")).await.unwrap();
        transport.claim("s").await.unwrap();
        assert!(matches!(
            transport.discard("s", &input.id).await,
            Err(Error::Io(_))
        ));
        assert!(matches!(
            transport.claim("s").await,
            Err(Error::Refused { status: 503, .. })
        ));
        assert!(matches!(
            transport.discard("s", &input.id).await,
            Err(Error::Refused { status: 503, .. })
        ));
    });
    let seen = server.join().unwrap();
    let mut wire_input = command::InputCommand::from(&input);
    wire_input.expected_incarnation = Some("inc".into());
    let submit = encode(&Command::Input(wire_input)).unwrap();
    let claim = br#"{"type":"control.claim"}"#;
    let discard = br#"{"type":"input.discard","input":"stable"}"#;
    let expected: [&[u8]; 10] = [
        &submit, &submit, claim, claim, claim, discard, discard, discard, claim, discard,
    ];
    assert_eq!(seen.len(), expected.len());
    for ((request, body), expected) in seen.iter().zip(expected) {
        assert_eq!(request, "POST /v1/sessions/s/commands HTTP/1.1");
        assert_eq!(body, expected);
    }
}

#[test]
fn the_async_session_calls_put_on_the_wire_what_the_blocking_ones_do() {
    let label = r#"{"title":"T","summary":"S","state":"working"}"#;
    let replies = vec![r#"{"seq":4}"#.into(), r#"{"seq":5}"#.into(), label.into()];
    let meta = command::Meta {
        title: Some("Mine".into()),
        description: Some(String::new()),
        expect: Some(
            command::ExpectTitle {
                title: Some(ev_protocol::Edited {
                    text: "Old".into(),
                    client: "c".into(),
                    time: None,
                }),
            }
            .into(),
        ),
        ..command::Meta::default()
    };
    let goal = Command::GoalEdit(command::GoalEdit {
        objective: "ship it".into(),
        token_budget: Some(3000),
        expect: Some(command::ExpectGoal::Matching {
            id: "goal".into(),
            objective: "previous wording".into(),
            finished: false,
        }),
        ..Default::default()
    });
    let s = "a/b c";

    let (client, task) = server(replies.clone());
    client.set_meta(s, &meta).unwrap();
    let accepted = client.command(s, &goal).unwrap();
    let refreshed = client.refresh_label(s).unwrap();
    let blocking = task.join().unwrap();

    let (client, task) = server(replies);
    let transport = client.transport().unwrap();
    let (accepted_async, refreshed_async) = block_on(async {
        transport.set_meta(s, &meta).await.unwrap();
        let accepted = transport.command(s, &goal).await.unwrap();
        (accepted, transport.refresh_label(s).await.unwrap())
    });
    let asynchronous = task.join().unwrap();

    assert_eq!(asynchronous, blocking, "the same requests and bodies");
    let paths: Vec<_> = asynchronous
        .iter()
        .map(|(head, _)| head.split(' ').take(2).collect::<Vec<_>>().join(" "))
        .collect();
    assert_eq!(
        paths,
        [
            "POST /v1/sessions/a%2Fb%20c/commands",
            "POST /v1/sessions/a%2Fb%20c/commands",
            "POST /v1/sessions/a%2Fb%20c/label",
        ]
    );
    assert_eq!(
        asynchronous[0].1,
        serde_json::json!({"type":"meta.change","title":"Mine","description":"",
            "expect":{"title":{"text":"Old","client":"c","time":null}}})
    );
    assert_eq!(
        asynchronous[1].1,
        serde_json::json!({"type":"goal.edit","objective":"ship it","token_budget":3000,
            "expect":{"kind":"matching","id":"goal","objective":"previous wording"}})
    );
    assert_eq!(asynchronous[2].1, serde_json::Value::Null, "no body");
    assert_eq!((accepted_async.seq, accepted.seq), (5, 5));
    assert_eq!(refreshed_async, refreshed);
    assert_eq!(refreshed_async.title, "T");
}

/// A server that answers every request with `status` and `body`, twice.
fn once(status: u16, body: String) -> (Client, std::thread::JoinHandle<()>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let client = Client::new(
        Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "test",
    );
    let task = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut conn, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse::<usize>().unwrap();
                }
            }
            std::io::Read::read_exact(&mut reader, &mut vec![0; length]).unwrap();
            write!(
                conn,
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    (client, task)
}
#[test]
fn session_refusals_preserve_reason_in_blocking_and_async_calls() {
    let body = r#"{"code":"conflict","error":"turn changed","reason":"steer_turn_mismatch"}"#;
    let (client, task) = once(409, body.into());
    let meta = command::Meta::default();
    let blocking = client.set_meta("s", &meta).unwrap_err();
    let asynchronous = block_on(client.transport().unwrap().set_meta("s", &meta)).unwrap_err();
    task.join().unwrap();
    for error in [blocking, asynchronous] {
        assert_eq!(error.reason(), Some("steer_turn_mismatch"));
        assert_eq!(error.code(), Some("conflict"));
        assert_eq!(error.to_string(), "turn changed (409)");
    }
}

#[test]
fn the_async_session_calls_fail_with_the_blocking_calls_errors() {
    let refuse = |code: &str, text: &str| format!(r#"{{"code":"{code}","error":"{text}"}}"#);
    let (client, task) = once(409, refuse("not_controller", "another client controls it"));
    let meta = command::Meta::default();
    let blocking = client.set_meta("s", &meta).unwrap_err();
    let transport = client.transport().unwrap();
    let asynchronous = block_on(transport.set_meta("s", &meta)).unwrap_err();
    task.join().unwrap();
    assert_eq!(asynchronous.code(), Some("not_controller"));
    assert_eq!(asynchronous.to_string(), blocking.to_string());

    let (client, task) = once(502, "bad gateway".into());
    let blocking = client.refresh_label("s").unwrap_err();
    let transport = client.transport().unwrap();
    let asynchronous = block_on(transport.refresh_label("s")).unwrap_err();
    task.join().unwrap();
    assert_eq!(asynchronous.to_string(), blocking.to_string());
}

#[test]
fn the_async_file_calls_ask_for_what_the_blocking_ones_ask_for() {
    let listing = r#"{"path":"a b/c","entries":[{"name":"x.rs","directory":false,"git_status":"M"},
        {"name":"d","directory":true}],"truncated":true,"git_deferred":true}"#;
    let status = r#"{"path":"a b/c","entries":{"x.rs":"M","y":"?"}}"#;
    let replies = vec![listing.into(), status.into()];
    let (client, task) = server(replies.clone());
    let dir = client.files("s/1", "a b/c").unwrap();
    let git = client.file_status("s/1", "a b/c").unwrap();
    let blocking = task.join().unwrap();

    let (client, task) = server(replies);
    let transport = client.transport().unwrap();
    let (dir_async, git_async) = block_on(async {
        (
            transport.files("s/1", "a b/c").await.unwrap(),
            transport.file_status("s/1", "a b/c").await.unwrap(),
        )
    });
    let asynchronous = task.join().unwrap();

    assert_eq!(asynchronous, blocking);
    let heads: Vec<_> = asynchronous
        .iter()
        .map(|(head, _)| head.split(' ').take(2).collect::<Vec<_>>().join(" "))
        .collect();
    assert_eq!(
        heads,
        [
            "GET /v1/sessions/s%2F1/files?path=a%20b%2Fc",
            "GET /v1/sessions/s%2F1/files/status?path=a%20b%2Fc",
        ]
    );
    assert_eq!((&dir_async, &git_async), (&dir, &git));
    assert!(dir_async.git_deferred && dir_async.truncated);
    assert_eq!(dir_async.entries[0].git_status, "M");
    assert_eq!(git_async.entries["y"], "?");
}

/// A server that answers `replies` in turn and keeps what it received:
/// the request line, the headers (lowercase names), and the raw body.
#[allow(clippy::type_complexity)]
pub(super) fn raw_server(
    replies: Vec<(u16, String)>,
) -> (
    Client,
    std::thread::JoinHandle<Vec<(String, HashMap<String, String>, Vec<u8>)>>,
) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let client = Client::new(
        Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "test",
    );
    let task = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for (status, reply) in replies {
            let (mut conn, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let mut headers = HashMap::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
                }
            }
            let length = headers
                .get("content-length")
                .map_or(0, |n| n.parse::<usize>().unwrap());
            let mut body = vec![0; length];
            std::io::Read::read_exact(&mut reader, &mut body).unwrap();
            seen.push((first.trim_end().to_owned(), headers, body));
            write!(
                conn,
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
        }
        seen
    });
    (client, task)
}

#[test]
fn the_async_upload_posts_what_the_blocking_upload_posts() {
    let reply =
        r#"{"ref":"abc123","name":"","mime":"image/png","size":200000,"width":8,"height":6}"#;
    let bytes: Vec<u8> = (0..200_000u32)
        .map(|n| u8::try_from(n % 251).unwrap())
        .collect();
    let (client, task) = raw_server(vec![(200, reply.into())]);
    let mut blocking_progress = 0;
    let blocking_answer = client
        .upload("s1", "image/png", &bytes, &mut |n| blocking_progress = n)
        .unwrap();
    let blocking = task.join().unwrap();

    let (client, task) = raw_server(vec![(200, reply.into())]);
    let transport = client.transport().unwrap();
    let progress = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = std::sync::Arc::clone(&progress);
    let async_answer = block_on(transport.upload(
        "s1",
        "image/png",
        std::sync::Arc::from(bytes.clone()),
        move |n| seen.store(n, std::sync::atomic::Ordering::SeqCst),
    ))
    .unwrap();
    let asynchronous = task.join().unwrap();

    assert_eq!(asynchronous[0].0, blocking[0].0);
    assert_eq!(asynchronous[0].0, "POST /v1/sessions/s1/blobs HTTP/1.1");
    for header in ["content-type", "content-length", "x-ev-client"] {
        assert_eq!(asynchronous[0].1[header], blocking[0].1[header], "{header}");
    }
    assert_eq!(asynchronous[0].1["content-type"], "image/png");
    assert_eq!(asynchronous[0].1["content-length"], "200000");
    assert!(!asynchronous[0].1.contains_key("transfer-encoding"));
    assert_eq!(asynchronous[0].2, bytes, "the raw bytes");
    assert_eq!(async_answer, blocking_answer);
    assert_eq!(async_answer.reference, "abc123");
    assert_eq!(blocking_progress, 200_000);
    assert_eq!(progress.load(std::sync::atomic::Ordering::SeqCst), 200_000);
}

#[test]
fn guarded_transcript_uses_only_the_distinct_bounded_route() {
    let limit = ev_protocol::MAX_FILE_BYTES;
    for (status, text, expected_error) in [
        (404, "not found".into(), true),
        (200, "x".repeat(limit), false),
        (200, "x".repeat(limit + 1), true),
        (200, "text\0".into(), true),
    ] {
        let (client, server) = raw_server(vec![(status, text.clone())]);
        let transport = client.transport().unwrap();
        let result = block_on(transport.transcript("s1", "life"));
        let seen = server.join().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(
            seen[0].0,
            "GET /v1/sessions/s1/incarnations/life/transcript HTTP/1.1"
        );
        if expected_error {
            assert!(result.is_err());
        } else {
            assert_eq!(result.unwrap(), text);
        }
        assert!(matches!(
            block_on(transport.transcript("s1", "")),
            Err(Error::Invalid(_))
        ));
    }
}

#[test]
fn records_ask_for_the_lines_after_one_of_the_named_incarnation() {
    let (client, server) = raw_server(vec![(200, "{}\n".into()), (409, "changed".into())]);
    let transport = client.transport().unwrap();
    assert_eq!(
        block_on(transport.records("s1", "life", 7)).unwrap(),
        "{}\n"
    );
    assert!(block_on(transport.records("s1", "life", 8)).is_err());
    let seen = server.join().unwrap();
    assert_eq!(
        seen[0].0,
        "GET /v1/sessions/s1/incarnations/life/records?after=7 HTTP/1.1"
    );
    assert!(matches!(
        block_on(transport.records("s1", "", 0)),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn guarded_uploads_use_the_distinct_route_and_never_fall_back() {
    let reply = r#"{"ref":"abc123","name":"","mime":"image/png","size":1,"width":1,"height":1}"#;
    let (client, task) = raw_server(vec![(200, reply.into())]);
    client
        .upload_guarded("s1", "life", "image/png", b"x", &mut |_| {})
        .unwrap();
    let blocking = task.join().unwrap();
    let (client, task) = raw_server(vec![(200, reply.into())]);
    let transport = client.transport().unwrap();
    block_on(transport.upload_guarded(
        "s1",
        "life",
        "image/png",
        std::sync::Arc::from(&b"x"[..]),
        |_| {},
    ))
    .unwrap();
    let asynchronous = task.join().unwrap();
    assert_eq!(
        blocking[0].0,
        "POST /v1/sessions/s1/incarnations/life/blobs HTTP/1.1"
    );
    assert_eq!(asynchronous[0].0, blocking[0].0);
    assert_eq!(asynchronous[0].2, blocking[0].2);
    for (session, incarnation) in [
        ("s1", ""),
        ("s1", " "),
        ("s1", "."),
        ("s1", ".."),
        (".", "life"),
        ("..", "life"),
    ] {
        assert!(matches!(
            client.upload_guarded(session, incarnation, "image/png", b"x", &mut |_| {}),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            block_on(transport.upload_guarded(
                session,
                incarnation,
                "image/png",
                std::sync::Arc::from(&b"x"[..]),
                |_| {}
            )),
            Err(Error::Invalid(_))
        ));
    }
    for asynchronous in [false, true] {
        let (client, task) = raw_server(vec![(404, "not found".into())]);
        let result = if asynchronous {
            block_on(client.transport().unwrap().upload_guarded(
                "s1",
                "life",
                "image/png",
                std::sync::Arc::from(&b"x"[..]),
                |_| {},
            ))
        } else {
            client.upload_guarded("s1", "life", "image/png", b"x", &mut |_| {})
        };
        assert!(matches!(result, Err(Error::Refused { status: 404, .. })));
        assert_eq!(task.join().unwrap().len(), 1);
    }
}

#[test]
fn a_refused_upload_fails_with_the_blocking_calls_error() {
    let body = r#"{"code":"too_large","error":"image exceeds 8 MiB"}"#;
    let (client, task) = raw_server(vec![(413, body.into())]);
    let blocking = client
        .upload("s1", "image/png", b"x", &mut |_| {})
        .unwrap_err();
    task.join().unwrap();
    let (client, task) = raw_server(vec![(413, body.into())]);
    let transport = client.transport().unwrap();
    let asynchronous =
        block_on(transport.upload("s1", "image/png", std::sync::Arc::from(&b"x"[..]), |_| {}))
            .unwrap_err();
    task.join().unwrap();
    assert_eq!(asynchronous.to_string(), blocking.to_string());
    assert_eq!(asynchronous.code(), Some("too_large"));
    // a server without the route.
    let (client, task) = raw_server(vec![(404, "not found".into())]);
    let transport = client.transport().unwrap();
    let missing =
        block_on(transport.upload("s1", "image/png", std::sync::Arc::from(&b""[..]), |_| {}))
            .unwrap_err();
    task.join().unwrap();
    assert!(
        matches!(missing, Error::Refused { status: 404, .. }),
        "{missing}"
    );
}

#[test]
fn the_async_memory_calls_put_on_the_wire_what_the_blocking_ones_do() {
    let fact = r#"{"id":"m1","level":"project","scope":"k","text":"t","pinned":true}"#;
    let list = r#"{"facts":[{"id":"m1","text":"t"}],"seq":7,"epoch":"e","machine":"alpha"}"#;
    let versions = r#"{"versions":[{"id":"m1","text":"t","change":"add","seq":3}]}"#;
    let proposals = r#"{"proposals":[{"id":"p1","kind":"promote","fact":"m1","level":"machine"}]}"#;
    let replies: Vec<String> = vec![
        list.into(),
        list.into(),
        fact.into(),
        fact.into(),
        fact.into(),
        versions.into(),
        proposals.into(),
        String::new(),
    ];
    let draft = FactDraft {
        level: "project".into(),
        scope: "k".into(),
        text: "t".into(),
        pinned: true,
    };
    let change = FactChange {
        text: Some("new".into()),
        session: "s/1".into(),
        ..FactChange::default()
    };
    let revert = FactChange {
        revert: Some("2026-10-18T10:00:00Z".parse().unwrap()),
        reason: "undo".into(),
        ..FactChange::default()
    };

    let (client, task) = server(replies.clone());
    let answers = (
        client.session_memory("s1").unwrap(),
        client.memory("project", "github.com/a b").unwrap(),
        client.add_fact(&draft).unwrap(),
        client.change_fact("m1", &change).unwrap(),
        client.change_fact("m1", &revert).unwrap(),
        client.fact_history("m1", "s1").unwrap(),
        client.proposals().unwrap(),
    );
    client.decide_proposal("p1", true).unwrap();
    let blocking = task.join().unwrap();

    let (client, task) = server(replies);
    let transport = client.transport().unwrap();
    let async_answers = block_on(async {
        (
            transport.session_memory("s1").await.unwrap(),
            transport.memory("project", "github.com/a b").await.unwrap(),
            transport.add_fact(&draft).await.unwrap(),
            transport.change_fact("m1", &change).await.unwrap(),
            transport.change_fact("m1", &revert).await.unwrap(),
            transport.fact_history("m1", "s1").await.unwrap(),
            transport.proposals().await.unwrap(),
        )
    });
    block_on(transport.decide_proposal("p1", true)).unwrap();
    let asynchronous = task.join().unwrap();

    assert_eq!(asynchronous, blocking, "the same requests and bodies");
    assert_eq!(async_answers, answers);
    let heads: Vec<_> = asynchronous
        .iter()
        .map(|(head, _)| head.split(' ').take(2).collect::<Vec<_>>().join(" "))
        .collect();
    assert_eq!(
        heads,
        [
            "GET /v1/memory/facts?session=s1&all=1",
            "GET /v1/memory/facts?level=project&scope=github.com%2Fa%20b",
            "POST /v1/memory/facts",
            "PATCH /v1/memory/facts/m1",
            "POST /v1/memory/facts/m1/revert",
            "GET /v1/memory/facts/m1/history?session=s1",
            "GET /v1/memory/proposals",
            "PUT /v1/memory/proposals/p1/decision",
        ]
    );
    assert_eq!(
        asynchronous[2].1,
        serde_json::json!({"level":"project","scope":"k","text":"t","pinned":true})
    );
    assert_eq!(
        asynchronous[3].1,
        serde_json::json!({"text":"new","session":"s/1"})
    );
    assert_eq!(
        asynchronous[4].1,
        serde_json::json!({"to":"2026-10-18T10:00:00Z","reason":"undo"})
    );
    assert_eq!(asynchronous[7].1, serde_json::json!({"accept":true}));
    assert_eq!(async_answers.0.seq, 7);
    assert_eq!(async_answers.5[0].change, "add");
}

#[test]
fn the_async_memory_watch_reads_versions_as_the_blocking_watch_does() {
    // blank lines, explicit controls, and a gap in version numbers are valid.
    let lines = concat!(
        r#"{"id":"m1","text":"a","change":"add","seq":4}"#,
        "\n \t\r\n",
        r#"{"seq":0}"#,
        "\n",
        r#"{"type":"ready"}"#,
        "\n",
        r#"{"type":"ping","time":"2026-10-18T10:00:00Z"}"#,
        "\n",
        r#"{"id":"m2","text":"b","change":"add","seq":6}"#,
        "\n"
    );
    let (client, task) = server(vec![lines.into()]);
    let mut blocking = Vec::new();
    let ended = client.watch_memory(3, |v| {
        blocking.push((v.seq, v.fact.id));
        ControlFlow::Continue(())
    });
    assert!(ended.is_err(), "the stream ended");
    let seen = task.join().unwrap();

    let (client, task) = server(vec![lines.into()]);
    let transport = client.transport().unwrap();
    let mut asynchronous = Vec::new();
    let ended = block_on(transport.watch_memory(3, |v| {
        asynchronous.push((v.seq, v.fact.id));
        ControlFlow::Continue(())
    }));
    let async_seen = task.join().unwrap();
    assert_eq!(asynchronous, blocking);
    assert_eq!(
        asynchronous,
        [
            (4, "m1".into()),
            (0, String::new()),
            (0, String::new()),
            (0, String::new()),
            (6, "m2".into())
        ]
    );
    assert_eq!(ended.unwrap_err().to_string(), "the memory watch ended");
    assert_eq!(async_seen[0].0, seen[0].0);
    assert_eq!(async_seen[0].0, "GET /v1/memory/watch?after=3 HTTP/1.1\r\n");

    // the handler can stop it.
    let (client, task) = server(vec![lines.into()]);
    let transport = client.transport().unwrap();
    let mut count = 0;
    block_on(transport.watch_memory(0, |_| {
        count += 1;
        ControlFlow::Break(())
    }))
    .unwrap();
    task.join().unwrap();
    assert_eq!(count, 1);
}

fn assert_memory_watch_reconnect(asynchronous: bool, broken: &str, decode_error: bool) {
    let (client, task) = server(vec![
        format!("{{\"id\":\"m1\",\"seq\":1}}\n{broken}"),
        concat!(
            "{\"id\":\"m2\",\"seq\":2}\n",
            "{\"id\":\"m3\",\"seq\":3}\n",
            "{\"type\":\"ready\"}\n",
        )
        .into(),
    ]);
    let watch = |after, got: &mut Vec<u64>| {
        let handle = |v: ev_protocol::Version| {
            got.push(v.seq);
            ControlFlow::Continue(())
        };
        if asynchronous {
            block_on(client.transport().unwrap().watch_memory(after, handle))
        } else {
            client.watch_memory(after, handle)
        }
    };

    let mut first = Vec::new();
    let loss = watch(0, &mut first).unwrap_err();
    // use the Hub's max-sequence checkpoint, not a hardcoded resume cursor.
    let after = first.iter().copied().max().unwrap_or(0);
    let mut replay = Vec::new();
    let eof = watch(after, &mut replay).unwrap_err();
    let requests = task.join().unwrap();
    let heads: Vec<_> = requests.iter().map(|(head, _)| head.as_str()).collect();
    assert_eq!(
        (first.as_slice(), after),
        ([1].as_slice(), 1),
        "first watch lost with {loss}; requests: {heads:?}"
    );
    if decode_error {
        assert!(matches!(loss, Error::Decode(_)), "{loss}");
    } else {
        assert_eq!(loss.to_string(), "the memory watch ended");
    }
    assert_eq!(
        heads,
        [
            "GET /v1/memory/watch?after=0 HTTP/1.1\r\n",
            "GET /v1/memory/watch?after=1 HTTP/1.1\r\n",
        ]
    );
    assert_eq!(replay, [2, 3, 0]);
    assert_eq!(eof.to_string(), "the memory watch ended");
}

fn assert_memory_watch_rejects(asynchronous: bool, line: &str) {
    assert_memory_watch_reconnect(
        asynchronous,
        &format!("{line}\n{{\"id\":\"m3\",\"seq\":3}}\n{{\"type\":\"ready\"}}\n"),
        true,
    );
}

#[test]
fn blocking_memory_watch_reconnects_behind_unreadable_record() {
    assert_memory_watch_rejects(false, r#"{"id":"m2","seq":2,"text":42}"#);
}

#[test]
fn async_memory_watch_reconnects_behind_unreadable_record() {
    assert_memory_watch_rejects(true, r#"{"id":"m2","seq":2,"text":42}"#);
}

#[test]
fn blocking_memory_watch_rejects_missing_sequence() {
    assert_memory_watch_rejects(false, r#"{"id":"m2","text":"fact"}"#);
}

#[test]
fn async_memory_watch_rejects_missing_sequence() {
    assert_memory_watch_rejects(true, r#"{"id":"m2","text":"fact"}"#);
}

#[test]
fn blocking_memory_watch_rejects_a_version_without_a_fact_id() {
    assert_memory_watch_rejects(false, r#"{"seq":2}"#);
    assert_memory_watch_rejects(false, r#"{"id":"","seq":2}"#);
}

#[test]
fn async_memory_watch_rejects_a_version_without_a_fact_id() {
    assert_memory_watch_rejects(true, r#"{"seq":2}"#);
    assert_memory_watch_rejects(true, r#"{"id":"","seq":2}"#);
}

#[test]
fn memory_watches_reject_invalid_json_sequences_and_controls() {
    for asynchronous in [false, true] {
        for line in [
            "not json",
            r#"{"id":"m2","seq":"2"}"#,
            r#"{"id":"m2","seq":null}"#,
            r#"{"type":"notification"}"#,
            r#"{"id":"m2","seq":0}"#,
            r#"{"type":"ready","seq":2,"text":42}"#,
        ] {
            assert_memory_watch_rejects(asynchronous, line);
        }
    }
}

#[test]
fn memory_watches_reconnect_behind_an_unterminated_line_at_eof() {
    for asynchronous in [false, true] {
        // even valid JSON is not a complete frame without its newline.
        assert_memory_watch_reconnect(asynchronous, r#"{"id":"m2","seq":2}"#, false);
    }
}

#[test]
fn blocking_memory_watch_rejects_a_line_over_the_cap() {
    let line = " ".repeat(MAX_STREAM_LINE + 1);
    let (client, task) = server(vec![line]);
    let error = client
        .watch_memory(0, |_| panic!("unexpected frame"))
        .unwrap_err();
    assert!(
        matches!(&error, Error::Decode(m) if m == "memory line too large"),
        "{error}"
    );
    // the server can finish writing the full body before the client drops it.
    task.join().unwrap();
}

#[test]
fn both_memory_watch_clients_report_the_replay_failure_frame() {
    let lines = "{\"id\":\"good\",\"seq\":128}\n\"memory_replay_failed\"\n{\"type\":\"ready\"}\n";
    for asynchronous in [false, true] {
        let (client, task) = server(vec![lines.into()]);
        let mut seen = Vec::new();
        let handle = |version: ev_protocol::Version| {
            seen.push(version.seq);
            ControlFlow::Continue(())
        };
        let result = if asynchronous {
            block_on(client.transport().unwrap().watch_memory(127, handle))
        } else {
            client.watch_memory(127, handle)
        };
        task.join().unwrap();
        assert_eq!(seen, [128]);
        assert!(
            matches!(result, Err(Error::Decode(why)) if why == "memory replay failed on the server")
        );
    }
}

#[test]
fn split_lines_yields_the_same_lines_however_the_chunks_cut_them() {
    let body: &[u8] = b"one\n\ntwo three\r\n{\"x\":1}\nfour";
    let split = |chunks: &[&[u8]]| {
        let (mut pending, mut lines) = (Vec::new(), Vec::new());
        for chunk in chunks {
            let flow = split_lines::<()>(&mut pending, chunk, "test", |line| {
                lines.push(line.to_vec());
                ControlFlow::Continue(())
            });
            assert!(flow.unwrap().is_continue());
        }
        (lines, pending)
    };
    let want = split(&[body]);
    let lines: [&[u8]; 4] = [b"one\n", b"\n", b"two three\r\n", b"{\"x\":1}\n"];
    assert_eq!(want, (lines.map(<[u8]>::to_vec).to_vec(), b"four".to_vec()));
    for a in 0..=body.len() {
        for b in a..=body.len() {
            assert_eq!(split(&[&body[..a], &body[a..b], &body[b..]]), want);
        }
    }
    let bytes: Vec<&[u8]> = body.chunks(1).collect();
    assert_eq!(split(&bytes), want);

    // a break stops at its line and leaves the unread rest.
    let (mut pending, mut seen) = (b"on".to_vec(), 0);
    let flow = split_lines(&mut pending, b"e\ntwo\n", "test", |line| {
        seen += 1;
        ControlFlow::Break(line.to_vec())
    });
    assert_eq!(flow.unwrap(), ControlFlow::Break(b"one\n".to_vec()));
    assert_eq!((seen, pending), (1, b"two\n".to_vec()));
}

#[test]
fn split_lines_bounds_a_line_whole_or_in_pieces() {
    // `content` bytes and a newline, whole in one chunk or in pieces
    // with the newline last and alone; the cap is on the bytes before
    // the newline however they arrive.
    let deliver = |content: usize, whole: bool| {
        let mut line = vec![b'x'; content];
        line.push(b'\n');
        let chunks: Vec<&[u8]> = if whole {
            vec![&line]
        } else {
            let mut pieces: Vec<&[u8]> = line[..content].chunks(content / 3 + 1).collect();
            pieces.push(b"\n");
            pieces
        };
        let (mut pending, mut seen) = (Vec::new(), 0);
        for chunk in chunks {
            let flow = split_lines::<()>(&mut pending, chunk, "test", |line| {
                seen = line.len();
                ControlFlow::Continue(())
            })?;
            assert!(flow.is_continue());
        }
        Ok::<_, Error>(seen)
    };
    let too_large = |error: Option<Error>| matches!(error, Some(Error::Decode(m)) if m == "test line too large");
    for whole in [true, false] {
        assert_eq!(
            deliver(MAX_STREAM_LINE, whole).unwrap(),
            MAX_STREAM_LINE + 1
        );
        assert!(too_large(deliver(MAX_STREAM_LINE + 1, whole).err()));
    }
    // an unfinished line fails as soon as it is over the cap.
    let mut pending = Vec::new();
    let mut unfinished =
        |len| split_lines::<()>(&mut pending, &vec![b'x'; len], "test", |_| unreachable!());
    assert!(unfinished(MAX_STREAM_LINE).unwrap().is_continue());
    assert!(too_large(unfinished(1).err()));
}

#[test]
fn input_receipts_require_consistent_identity_and_guarded_acceptance() {
    let command = Command::Input(command::InputCommand {
        id: "input".into(),
        text: "hello".into(),
        expected_incarnation: Some("inc".into()),
        ..Default::default()
    });
    let good = br#"{"seq":8,"input":{"id":"input","seq":3},"lineage":"journal"}"#;
    assert!(crate::inputs::accepted(good, &command, false).is_ok());
    let blank = Command::Input(command::InputCommand {
        expected_incarnation: Some("inc".into()),
        ..Default::default()
    });
    assert!(crate::inputs::accepted(b"{}", &blank, false).is_ok());
    let structured = Command::Input(command::InputCommand {
        compact: true,
        expected_incarnation: Some("inc".into()),
        ..Default::default()
    });
    assert!(crate::inputs::accepted(b"{}", &structured, false).is_err());
    for bad in [
        &b"{}"[..],
        br#"{"seq":8,"input":{"id":"other","seq":3},"lineage":"journal"}"#,
        br#"{"seq":8,"input":{"id":"input","seq":0},"lineage":"journal"}"#,
        br#"{"seq":8,"input":{"id":"input","seq":3},"lineage":""}"#,
    ] {
        assert!(
            crate::inputs::accepted(bad, &command, false).is_err(),
            "{bad:?}"
        );
    }
}

#[test]
fn input_status_rejects_inconsistent_records() {
    let input = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let good = format!(
        r#"{{"id":"{input}","seq":5,"lineage":"j","incarnation":"i","status":"delivered","resolved_seq":6,"turn":null}}"#
    );
    assert!(crate::inputs::status(serde_json::from_str(&good).unwrap(), input).is_ok());
    for bad in [
        good.replace("\"seq\":5", "\"seq\":0"),
        good.replace("\"resolved_seq\":6", "\"resolved_seq\":5"),
        good.replace("\"lineage\":\"j\"", "\"lineage\":\"\""),
        good.replace("\"incarnation\":\"i\"", "\"incarnation\":\"\""),
    ] {
        assert!(
            crate::inputs::status(serde_json::from_str(&bad).unwrap(), input).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn input_status_checks_wire_paths_and_status_in_both_transports() {
    let session = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let input = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let response = r#"{"id":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","seq":3,"lineage":"j","incarnation":null,"status":"queued"}"#;
    let (client, server) = server(vec![response.into(), response.into()]);
    assert_eq!(client.input_status(session, input).unwrap().seq, 3);
    assert_eq!(
        block_on(client.transport().unwrap().input_status(session, input))
            .unwrap()
            .seq,
        3
    );
    assert!(client.input_status("../bad", input).is_err());
    let seen = server.join().unwrap();
    assert!(
        seen.iter()
            .all(|(head, _)| head
                .starts_with(&format!("GET /v1/sessions/{session}/inputs/{input} ")))
    );
}

#[test]
fn guarded_input_retries_frozen_body_and_rejects_malformed_success() {
    let input = Input {
        id: "input".into(),
        text: "hello".into(),
        ..Default::default()
    };
    let good = r#"{"seq":9,"input":{"id":"input","seq":3},"lineage":"j"}"#;
    let (client, server) = raw_server(vec![
        (502, String::new()),
        (200, good.into()),
        (502, String::new()),
        (200, good.into()),
        (200, "{}".into()),
        (200, "{}".into()),
    ]);
    assert_eq!(
        client
            .submit("s", &input, Some("inc"))
            .unwrap()
            .input
            .unwrap()
            .seq,
        3
    );
    let transport = client.transport().unwrap();
    assert_eq!(
        block_on(transport.submit("s", &input, Some("inc")))
            .unwrap()
            .input
            .unwrap()
            .seq,
        3
    );
    assert!(
        client
            .submit("s", &input, Some("inc"))
            .unwrap_err()
            .uncertain
    );
    assert!(
        block_on(transport.submit("s", &input, Some("inc")))
            .unwrap_err()
            .uncertain
    );
    let seen = server.join().unwrap();
    assert!(seen.iter().all(|(_, _, body)| body == &seen[0].2));
    let body: serde_json::Value = serde_json::from_slice(&seen[0].2).unwrap();
    assert_eq!(body["expected_incarnation"], "inc");
}

#[test]
fn expected_planning_requires_a_lineage_and_queued_input() {
    let mut input = Input {
        id: "input".into(),
        text: "draft".into(),
        mode: "queue".into(),
        ..Default::default()
    };
    for expected in [Some(true), Some(false), None] {
        let options = SubmitOptions {
            expected_incarnation: Some("inc"),
            plan_lineage: Some("journal"),
            expected_planning: expected,
            take_control: false,
        };
        let command = crate::inputs::submit(&input, options).unwrap();
        let wire = serde_json::to_value(command).unwrap();
        assert_eq!(wire["type"], "input.submit_plan");
        assert_eq!(wire["lineage"], "journal");
        assert_eq!(wire["input"]["expected_incarnation"], "inc");
        assert_eq!(
            wire.get("expected_planning")
                .and_then(serde_json::Value::as_bool),
            expected
        );
    }
    for lineage in [None, Some(""), Some("   ")] {
        let options = SubmitOptions {
            plan_lineage: lineage,
            expected_planning: Some(false),
            ..Default::default()
        };
        assert!(
            !crate::inputs::submit(&input, options)
                .unwrap_err()
                .uncertain
        );
    }
    let options = SubmitOptions {
        plan_lineage: Some("journal"),
        expected_planning: Some(true),
        ..Default::default()
    };
    for mode in ["steer", ""] {
        input.mode = mode.into();
        assert!(
            !crate::inputs::submit(&input, options)
                .unwrap_err()
                .uncertain
        );
    }
    let legacy: SubmitOptions<'_> = Some("inc").into();
    assert_eq!(legacy.expected_planning, None);
}

#[test]
fn plan_submit_freezes_both_fences_and_requires_a_receipt() {
    let input = Input {
        id: "input".into(),
        text: "draft".into(),
        mode: "queue".into(),
        ..Default::default()
    };
    let options = SubmitOptions {
        expected_incarnation: Some("inc"),
        plan_lineage: Some("journal"),
        expected_planning: Some(true),
        take_control: false,
    };
    let receipt = r#"{"seq":3,"input":{"id":"input","seq":3},"lineage":"journal"}"#;
    let (client, server) = raw_server(vec![
        (502, String::new()),
        (200, receipt.into()),
        (200, "{}".into()),
    ]);
    client.submit("s", &input, options).unwrap();
    let transport = client.transport().unwrap();
    let failure = block_on(transport.submit("s", &input, options)).unwrap_err();
    assert!(failure.uncertain);
    let seen = server.join().unwrap();
    assert!(seen.iter().all(|(_, _, body)| body == &seen[0].2));
    let body: serde_json::Value = serde_json::from_slice(&seen[0].2).unwrap();
    assert_eq!(body["type"], "input.submit_plan");
    assert_eq!(body["lineage"], "journal");
    assert_eq!(body["expected_planning"], true);
    assert_eq!(body["input"]["expected_incarnation"], "inc");
    let invalid = SubmitOptions {
        plan_lineage: Some(""),
        ..options
    };
    assert!(!client.submit("s", &input, invalid).unwrap_err().uncertain);
}

#[test]
fn takeover_is_encoded_and_not_retried_after_an_ambiguous_failure() {
    let input = Input {
        id: "input".into(),
        text: "draft".into(),
        mode: "queue".into(),
        ..Default::default()
    };
    let options = SubmitOptions {
        expected_incarnation: Some("inc"),
        take_control: true,
        ..Default::default()
    };
    // One failure per transport: an automatic replay would consume the
    // next response or leave the second call without one.
    let (client, server) = raw_server(vec![(502, String::new()), (502, String::new())]);
    assert!(client.submit("s", &input, options).unwrap_err().uncertain);
    assert!(
        block_on(client.transport().unwrap().submit("s", &input, options))
            .unwrap_err()
            .uncertain
    );
    let seen = server.join().unwrap();
    assert_eq!(seen.len(), 2);
    for (_, _, body) in seen {
        let wire: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(wire["type"], "input.submit");
        assert_eq!(wire["expected_incarnation"], "inc");
        assert_eq!(wire["take_control"], true);
    }
}

#[test]
fn plan_lineage_alone_permits_safe_retry_on_both_transports() {
    let input = Input {
        id: "input".into(),
        text: "draft".into(),
        ..Default::default()
    };
    let options = SubmitOptions {
        expected_incarnation: None,
        plan_lineage: Some("journal"),
        expected_planning: None,
        take_control: false,
    };
    let receipt = r#"{"seq":1,"input":{"id":"input","seq":1},"lineage":"journal"}"#;
    let (client, server) = raw_server(vec![
        (502, String::new()),
        (200, receipt.into()),
        (502, String::new()),
        (200, receipt.into()),
    ]);
    client.submit("s", &input, options).unwrap();
    block_on(client.transport().unwrap().submit("s", &input, options)).unwrap();
    let seen = server.join().unwrap();
    assert_eq!(seen.len(), 4);
    assert!(seen.iter().all(|(_, _, body)| body == &seen[0].2));
}

#[test]
fn command_validates_receipts_for_input_and_plan_input_on_both_transports() {
    let wrong = r#"{"seq":9,"input":{"id":"other","seq":3},"lineage":"journal"}"#;
    let wrong_lineage = r#"{"seq":9,"input":{"id":"input","seq":3},"lineage":"other"}"#;
    let (client, server) = server(vec![
        wrong.into(),
        wrong.into(),
        wrong_lineage.into(),
        wrong_lineage.into(),
    ]);
    let input = command::InputCommand {
        id: "input".into(),
        text: "work".into(),
        ..Default::default()
    };
    let direct = Command::Input(input.clone());
    let plan = Command::PlanInput(command::PlanInputCommand {
        input,
        lineage: "journal".into(),
        expected_planning: None,
    });
    let transport = client.transport().unwrap();
    assert!(matches!(
        client.command("s", &direct),
        Err(Error::Decode(_))
    ));
    assert!(matches!(
        block_on(transport.command("s", &direct)),
        Err(Error::Decode(_))
    ));
    assert!(matches!(client.command("s", &plan), Err(Error::Decode(_))));
    assert!(matches!(
        block_on(transport.command("s", &plan)),
        Err(Error::Decode(_))
    ));
    assert_eq!(server.join().unwrap().len(), 4);
}

#[test]
fn strict_input_rejects_partial_modern_receipts_but_accepts_legacy() {
    let input = command::InputCommand {
        id: "input".into(),
        text: "work".into(),
        ..Default::default()
    };
    let ordinary = Command::Input(input.clone());
    let plan = Command::PlanInput(command::PlanInputCommand {
        input,
        lineage: "journal".into(),
        expected_planning: None,
    });
    assert!(crate::inputs::accepted(br#"{"seq":4}"#, &ordinary, false).is_ok());
    assert!(crate::inputs::accepted(br#"{"seq":4}"#, &plan, false).is_err());
    for command in [&ordinary, &plan] {
        assert!(
            crate::inputs::accepted(br#"{"seq":4,"lineage":"journal"}"#, command, false).is_err()
        );
        assert!(
            crate::inputs::accepted(br#"{"seq":4,"lineage":"other"}"#, command, false).is_err()
        );
    }
}

#[test]
fn strict_input_transports_keep_proxy_timeout_uncertain_after_conflict() {
    let timeout = r#"{"code":"timeout","error":"proxy timeout"}"#;
    let conflict = r#"{"code":"conflict","error":"rejected"}"#;
    let (client, server) = raw_server(vec![
        (408, timeout.into()),
        (409, conflict.into()),
        (408, timeout.into()),
        (409, conflict.into()),
    ]);
    let input = Input {
        id: "input".into(),
        text: "work".into(),
        ..Default::default()
    };
    assert!(
        client
            .submit("s", &input, Some("inc"))
            .unwrap_err()
            .uncertain
    );
    assert!(
        block_on(client.transport().unwrap().submit("s", &input, Some("inc")))
            .unwrap_err()
            .uncertain
    );
    let seen = server.join().unwrap();
    assert!(seen.iter().all(|(_, _, body)| body == &seen[0].2));
}

#[test]
fn unfenced_submit_stops_on_proxy_timeout() {
    let timeout = r#"{"code":"timeout","error":"proxy timeout"}"#;
    let (client, server) = raw_server(vec![(408, timeout.into()), (408, timeout.into())]);
    let input = Input {
        id: "input".into(),
        text: "work".into(),
        ..Default::default()
    };
    assert!(client.submit("s", &input, None).unwrap_err().uncertain);
    assert!(
        block_on(client.transport().unwrap().submit("s", &input, None))
            .unwrap_err()
            .uncertain
    );
    assert_eq!(server.join().unwrap().len(), 2);
}

#[test]
fn unfenced_submit_stops_after_a_lost_response_on_both_transports() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let client = Client::new(
        Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "cli",
    );
    let server = answer_in_turn(listener, vec![None, None]);
    let input = Input {
        id: "stable".into(),
        text: "work".into(),
        ..Default::default()
    };
    assert!(client.submit("s", &input, None).unwrap_err().uncertain);
    assert!(
        block_on(client.transport().unwrap().submit("s", &input, None))
            .unwrap_err()
            .uncertain
    );
    let seen = server.join().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].1, seen[1].1);
}

#[test]
fn guarded_interrupt_validates_and_sends_the_same_body_on_both_transports() {
    let (client, server) = raw_server(vec![(200, "{}".into()); 5]);
    let transport = client.transport().unwrap();
    for (turn, incarnation) in [("", "inc"), ("  ", "inc"), ("turn", ""), ("turn", "  ")] {
        assert!(matches!(
            client.interrupt_guarded("s", turn, incarnation, false),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            block_on(transport.interrupt_guarded("s", turn, incarnation, false)),
            Err(Error::Invalid(_))
        ));
    }
    for take_control in [false, true] {
        client
            .interrupt_guarded("s", "turn", "inc", take_control)
            .unwrap();
        block_on(transport.interrupt_guarded("s", "turn", "inc", take_control)).unwrap();
    }
    assert!(matches!(
        client.interrupt_input("s", "turn", "inc", "  "),
        Err(Error::Invalid(_))
    ));
    client.interrupt_input("s", "turn", "inc", "input").unwrap();
    let requests = server.join().unwrap();
    let body: serde_json::Value = serde_json::from_slice(&requests[4].2).unwrap();
    assert_eq!(
        body,
        serde_json::json!({"type":"turn.interrupt", "expect":{"turn":"turn", "last_input":"input"}, "expected_incarnation":"inc"})
    );
    for (index, take_control) in [false, true].into_iter().enumerate() {
        let blocking = &requests[index * 2];
        let asynchronous = &requests[index * 2 + 1];
        assert_eq!(blocking.0, "POST /v1/sessions/s/commands HTTP/1.1");
        assert_eq!(blocking.2, asynchronous.2);
        let body: serde_json::Value = serde_json::from_slice(&blocking.2).unwrap();
        let mut expected = serde_json::json!({"type":"turn.interrupt", "expect":{"turn":"turn"}, "expected_incarnation":"inc"});
        if take_control {
            expected["take_control"] = true.into();
        }
        assert_eq!(body, expected);
    }
}
